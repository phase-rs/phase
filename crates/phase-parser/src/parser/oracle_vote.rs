//! CR 701.38 + CR 207.2c: Council's-dilemma / Will-of-the-Council voting parser.
//!
//! This module owns recognition of the full vote effect block:
//!
//! ```text
//! starting with you, each player votes for <choice-a> or <choice-b>.
//! For each <choice-a> vote, <effect-a>.
//! For each <choice-b> vote, <effect-b>.
//! ```
//!
//! Output: a synthesized `Effect::Vote` whose `per_choice_effect` slots carry
//! the parsed sub-effects in `choices` declaration order.
//!
//! Architectural rules:
//! * Nom combinators for ALL dispatch — never `find` / `contains` / `split_once`.
//! * Builds for the *class* of cards (every Will-of-the-Council / Council's-
//!   dilemma vote with two-or-more named choices), not just Tivit.
//! * The detector is pure: given vote text, it returns the synthesized
//!   `AbilityDefinition`. Failure to match returns `None`, leaving the caller
//!   free to fall back to the standard chain parser.

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use crate::parser::oracle_nom::primitives::{
    parse_number, parse_period_sentence, parse_verb, scan_preceded, scan_split_at_phrase,
};
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_while1};
use nom::combinator::{all_consuming, map, opt, success, value};
use nom::Parser;

use crate::types::ability::{
    effect_bound_filter_matches, AbilityDefinition, AbilityKind, CardTypeSetSource, ChoiceType,
    ContinuousModification, ControllerRef, Duration, Effect, PlayerFilter, QuantityExpr,
    QuantityRef, StaticDefinition, SubAbilityLink, TargetFilter, TieResolution,
    TrackedAnaphorSource, VoteSubject, VoteTally, VoteVisibility, VoterScope,
};
use crate::types::keywords::Keyword;
use crate::types::zones::{EtbTapState, Zone};

// CR 701.38a: vote results are effects of the enclosing spell/ability, not
// independent ability bodies. All result-body entries retain the nested default,
// including when a helper strips a tally or distributes a shared player subject.
#[cfg(test)]
use super::oracle_effect::parse_effect_chain_with_context;
use super::oracle_effect::{
    parse_effect_chain_with_context_and_provenance, strip_trailing_duration,
};
use super::oracle_ir::context::ParseContext;
use super::oracle_ir::history_provenance::{InstructionStep, Lowered, PendingHistory};
use super::oracle_ir::trigger::VoteIr;
use super::oracle_keyword::parse_granted_keyword_fragment;
use super::oracle_target::parse_target;
use super::oracle_util::SELF_REF_TYPE_PHRASES;

/// Detect and parse the entire Council's-dilemma vote block into typed trigger
/// IR. The vote's per-choice sub-effects remain independently lowered payloads;
/// the root ballot and optional pre-ballot random choice stay typed until
/// trigger lowering.
///
/// The input is the trigger/effect *body* text — i.e., what comes after
/// "Whenever ~ enters or deals combat damage to a player, ". The "starting
/// with you, " prefix is consumed here (kept inside this module so chain-level
/// stripping in `parse_effect_chain_ir` doesn't interfere).
pub(crate) fn parse_vote_block_ir(
    text: &str,
    kind: AbilityKind,
    ctx: &ParseContext,
) -> Option<VoteIr> {
    // Case-insensitive nom tags (`tag_no_case`) match directly against the
    // original-case input, so the entire vote-detection pipeline operates on
    // `text` without an upfront `to_lowercase()` allocation. On the failure
    // path (every non-vote spell line that reaches this probe) the first
    // `tag_no_case` in `parse_each_player_votes_clause` short-circuits on the
    // first byte mismatch and no allocation is ever performed.
    let (i, starting_with) = parse_starting_with(text).unwrap_or((text, ControllerRef::You));
    // Phase 2: opener clause. Shapes covered (see `parse_each_player_votes_clause`):
    //   * "each player votes for <a> or <b>."           → AllPlayers / Open
    //   * "each player secretly votes for <a> or <b>."  → AllPlayers / Secret
    //   * "each player may vote for <a> or <b>."        → AllPlayers / Open
    //   * "each player chooses <a> or <b>."             → AllPlayers / Open
    //   * "each opponent chooses <a> or <b>."           → EachOpponent / Open
    //   * "each opponent may choose <a> or <b>."        → EachOpponent / Open
    // CR 701.38c: "chooses" patterns aren't strict votes per the rules but
    // are mechanically identical for the engine's purposes — the resolver
    // tallies and fans out per-choice effects the same way.
    let ParsedVoteOpener {
        rest: i,
        choice_text,
        voter_scope,
        voting,
    } = parse_each_player_votes_clause(i)?;
    let visibility = voting.unwrap_or(VoteVisibility::Open);
    // CR 701.38b: a single noun phrase names a player or object pool.
    let (subject, choices) = match split_choices(choice_text) {
        Some(choices) if choices.len() >= 2 => (VoteSubject::Named, choices),
        // Card-name / choice-name collision: a card named after its own vote
        // choices (Truth or Consequences → choices "truth or consequences")
        // has its choice list normalized to the self-reference `~`. Recover the
        // named choices from the body's vote-count references
        // ("the number of <x> votes" / "for each <y> vote").
        _ if choice_text.trim() == "~" => {
            let recovered = recover_choices_from_body(i);
            if recovered.len() >= 2 {
                (VoteSubject::Named, recovered)
            } else {
                return None;
            }
        }
        // CR 701.38b + CR 701.38c: player ballots have no named outcomes.
        // The entire remaining instruction is the post-vote continuation.
        _ if all_consuming((
            tag_no_case::<_, _, OracleError<'_>>("a "),
            tag_no_case("player"),
        ))
        .parse(choice_text)
        .is_ok() =>
        {
            if voting.is_none() || !voter_scope.is_vote() || i.is_empty() {
                return None;
            }
            (
                VoteSubject::Players {
                    candidates: PlayerFilter::All,
                },
                Vec::new(),
            )
        }
        _ => {
            return parse_object_vote_block(
                i,
                choice_text,
                kind,
                starting_with,
                voter_scope,
                visibility,
            )
            .map(|vote| vote.with_source(text).with_context(ctx))
        }
    };
    // CR 701.38a: Will-of-the-council threshold votes. Shape:
    //   "If <a> gets more votes, <effect-a>. If <b> gets more votes or the
    //    vote is tied, <effect-b>."
    // The strict-majority/tie outcome is card-defined, not a CR subrule.
    // Exactly ONE outcome resolves (the winner), with the tie clause naming
    // the default. This is structurally distinct from the per-vote fan-out
    // loop below — try it first; on `None` fall through to the classic
    // Council's-dilemma per-choice parser. Covers Plea for Power, Split
    // Decision, Coercive Portal, Magister of Worth, Tyrant's Choice, and the
    // Trial of a Time Lord IV chapter clause.
    if let Some(def) = parse_threshold_vote_clauses(
        i,
        &choices,
        kind,
        starting_with.clone(),
        voter_scope,
        visibility,
    ) {
        return Some(def.with_source(text).with_context(ctx));
    }
    // CR 701.38a: "...or tied for most votes" all-tied outcome over named
    // choices (Council Guardian: "This creature gains protection from each
    // color with the most votes or tied for most votes"). Tried after the
    // single-winner threshold shape and before the per-vote fan-out loop.
    if let Some(def) = parse_all_tied_vote_clause(
        i,
        &choices,
        kind,
        starting_with.clone(),
        voter_scope,
        visibility,
    ) {
        return Some(def.with_source(text).with_context(ctx));
    }
    // Phase 3: per-choice clauses. Three shapes covered, dispatched by scope:
    //   * "For each <choice> vote, <effect>."                     (Tivit / classic)
    //   * "For each player who chose <choice>, <effect>."          (Master of Ceremonies)
    //   * "Each <choice> <effect>."                                (Battlebond friend-or-foe)
    // For `ControllerLabels`, every per-class effect implicitly distributes
    // across labeled players and the body refers to "they" / "their" — these
    // are the labeled players, not the spell controller. Wire each parsed
    // sub-effect with `PlayerFilter::VotedFor { choice_index }` so the runtime
    // re-binds the sub-effect controller to each labeled player.
    let is_controller_labels = matches!(voter_scope, VoterScope::ControllerLabels);
    let mut slots: Vec<Option<Lowered<AbilityDefinition>>> =
        (0..choices.len()).map(|_| None).collect();
    // CR 608.2d + CR 102.2: a "[then ]choose a(n) opponent/player at random."
    // setup sentence that precedes a "for each <choice> vote" damage clause is
    // hoisted to a wrapping `Effect::Choose` (see below). The suffix-clause
    // parser surfaces it here so the loop can record it once.
    let mut pre_vote_choose: Option<ChoiceType> = None;
    let mut walk = i.trim_start();
    while !walk.is_empty() {
        // Once every choice has its body, the remaining text is parsed as the post-vote continuation.
        if slots.iter().all(Option::is_some) {
            break;
        }
        let after_then = skip_sequence_word(walk);
        if after_then.len() != walk.len()
            && starts_vote_outcome(read_sentence(after_then).0, &choices)
        {
            walk = after_then;
        }
        // CR 701.38 (Council's dilemma) + CR 608.2c: conjoined dual-suffix
        // clause — "Each [subject] [verb-A] for each <a> vote and [verb-B] for
        // each <b> vote" (Capital Punishment). Tried before the single-suffix
        // branch; only fires when ≥2 "for each <choice> vote" suffixes are
        // joined by "and", so the single-suffix + random-setup path (Truth or
        // Consequences) stays untouched. Fills every conjunct's slot at once.
        if let Some((rest, pairs)) = parse_conjoined_suffix_clauses(walk, &choices, kind) {
            for (idx, parsed) in pairs {
                if slots[idx].is_some() {
                    // Same choice referenced twice — shape we don't model.
                    return None;
                }
                slots[idx] = Some(parsed);
            }
            walk = rest.trim_start();
            continue;
        }
        // Each iteration consumes exactly one per-choice clause. Shapes are
        // tried in priority order (ControllerLabels is mutually exclusive with
        // the other two):
        //   1. ControllerLabels  → "Each <choice> <effect>."         (Battlebond)
        //   2. "For each <choice> vote, <effect>." / "...who chose..." (classic)
        //   3. Aggregate tally   → "<effect ...a number of...> equal to
        //      [<multiplier>] the number of <choice> votes."          (Emissary Green)
        // `voted_for` records whether the parsed sub-effect must fan out across
        // the players who chose this option (CR 701.38 + CR 101.4); the
        // aggregate-tally shape is controller-performed, so it stays `false`.
        let (rest, idx, mut parsed, voted_for) = if is_controller_labels {
            let (rest, (choice, effect_text, who_chose)) = parse_each_class_clause(walk, &choices)?;
            let idx = choices.iter().position(|c| c == &choice)?;
            let parsed = parse_per_choice_body(
                effect_text,
                kind,
                who_chose.then_some(ControllerRef::ScopedPlayer),
            );
            (rest, idx, parsed, who_chose)
        } else if let Some((rest, (choice, effect_text, who_chose))) =
            parse_for_each_vote_clause(walk, &choices)
        {
            let idx = choices.iter().position(|c| c == &choice)?;
            let parsed = parse_per_choice_body(
                effect_text,
                kind,
                who_chose.then_some(ControllerRef::ScopedPlayer),
            );
            (rest, idx, parsed, who_chose)
        } else if let Some((rest, idx, parsed_def, setup)) =
            parse_vote_for_each_suffix_clause(walk, &choices, kind)
        {
            // CR 120.1 + CR 701.38: trailing-suffix aggregate ("<effect> for each
            // <choice> vote"), the sibling of the prefix aggregate handled in the
            // final `else`. The count slot is already bound to the scaled
            // `QuantityRef::VoteCount` inside the helper. A preceding random
            // "choose an opponent/player" setup is hoisted to wrap the Vote.
            if setup.is_some() {
                pre_vote_choose = setup;
            }
            (rest, idx, parsed_def, false)
        } else {
            // CR 701.38 + CR 122.1 + CR 608.2c: aggregate-tally shape (Emissary
            // Green). The effect body carries a placeholder count slot (the
            // "a number of <X>" form); we parse it, then bind that slot to a
            // typed `QuantityRef::VoteCount { choice_index }` scaled by the
            // per-vote multiplier. The Vote resolver runs an aggregate-count
            // body exactly ONCE and `resolve_ref` sums the full tally, so the
            // bound count yields `multiplier × votes` total without re-running
            // the body per vote.
            let (rest, choice, head, multiplier) = parse_aggregate_tally_clause(walk, &choices)?;
            let idx = choices.iter().position(|c| c == &choice)?;
            let tally = QuantityExpr::Ref {
                qty: QuantityRef::VoteCount {
                    choice_index: idx as u32,
                },
            }
            .scaled_by(multiplier);
            // CR 701.38a + CR 608.2c: the head lost its "equal to … votes"
            // binder to the strip above, so stage the tally as the caller-bound
            // count the head's count position reads ("You create a number of
            // Treasure tokens").
            let mut parsed = parse_effect_chain_with_context_and_provenance(
                head,
                kind,
                &mut ParseContext {
                    caller_bound_count: Some(tally.clone()),
                    ..Default::default()
                },
            );
            // CR 608.2c: bind the tally count into the parsed effect's count
            // slot (the put-counter count position does not read the staged
            // count). A tally body whose effect exposes no bindable count slot
            // (GAP 2 strict-failure) must NOT silently mis-parse with a wrong
            // count — `?` falls through by returning None so dispatch can try
            // another shape or emit a diagnostic, rather than producing an
            // effect with the wrong (placeholder) count.
            *parsed.value.effect.count_expr_mut()? = tally;
            (rest, idx, parsed, false)
        };
        if slots[idx].is_some() {
            // Same choice referenced twice — shape we don't yet model.
            return None;
        }
        if voted_for {
            // CR 701.38 + CR 101.4: Wire the per-vote sub-effect to fan out
            // across the players who received this choice index.
            // - "for each player who chose <choice>, <effect>" (Master of
            //   Ceremonies-style) routes to controller + voters who picked
            //   the option.
            // - "Each <choice> <effect>" under ControllerLabels (Battlebond
            //   friend-or-foe; no explicit CR section) routes to every
            //   labeled player, re-binding the sub-effect controller to
            //   each labeled player so "they" / "their" refers correctly.
            parsed.value.player_scope = Some(PlayerFilter::VotedFor {
                choice_index: idx as u32,
            });
        }
        slots[idx] = Some(parsed);
        walk = rest.trim_start();
    }
    let mut history = Vec::new();
    let per_choice_effect: Vec<Box<AbilityDefinition>> =
        slots
            .into_iter()
            .enumerate()
            .map(|(index, slot)| {
                let lowered = slot?;
                history.extend(lowered.history.into_iter().map(|record| {
                    PendingHistory::nested(record, InstructionStep::VoteChoice(index))
                }));
                Some(Box::new(lowered.value))
            })
            .collect::<Option<Vec<_>>>()?;
    let post_vote = (!walk.is_empty()).then(|| {
        let mut tail = parse_effect_chain_with_context_and_provenance(walk, kind, &mut ctx.clone());
        tail.value.sub_link = SubAbilityLink::SequentialSibling;
        history.extend(
            tail.history
                .into_iter()
                .map(|record| PendingHistory::nested(record, InstructionStep::SubAbility)),
        );
        tail.value
    });

    let vote = Effect::Vote {
        choices,
        per_choice_effect,
        starting_with,
        voter_scope,
        tally_mode: VoteTally::PerVote,
        subject,
        visibility,
    };
    // CR 701.38 + CR 608.2d: retain the ballot and its optional random setup
    // as typed trigger IR. The setup becomes the root only during lowering;
    // the trigger body itself never needs a pre-lowered AbilityDefinition.
    match pre_vote_choose {
        // CR 608.2d + CR 102.2: the card chooses the opponent unconditionally
        // ("Then choose an opponent at random"), even with a zero tally, so the
        // choose is hoisted to wrap the Vote rather than nested under one
        // per-choice slot. `persist: true` records the pick as
        // `ChosenAttribute::Player` so the damage clause's
        // `TargetFilter::SourceChosenPlayer` resolves it during the tally
        // (CR 608.2c). The random pick is independent of the tally, so choosing
        // before vs. after the ballot is outcome-equivalent.
        Some(choice_type) => Some(
            VoteIr::new(vote, Some(choice_type))
                .with_post_vote(post_vote)
                .with_history(history)
                .with_source(text)
                .with_context(ctx),
        ),
        None => Some(
            VoteIr::new(vote, None)
                .with_post_vote(post_vote)
                .with_history(history)
                .with_source(text)
                .with_context(ctx),
        ),
    }
}

/// Compatibility entry point for non-trigger callers that still consume a
/// lowered definition. Trigger parsing uses [`parse_vote_block_ir`] so its root
/// goes through the ordinary trigger effect-chain arm.
pub fn parse_vote_block(text: &str, kind: AbilityKind) -> Option<AbilityDefinition> {
    parse_vote_block_with_provenance(text, kind).map(|lowered| lowered.value)
}

pub(crate) fn parse_vote_block_with_provenance(
    text: &str,
    kind: AbilityKind,
) -> Option<Lowered<AbilityDefinition>> {
    parse_vote_block_ir(text, kind, &ParseContext::default())
        .map(|vote| vote.into_ability_with_provenance(kind))
}

/// CR 701.38a: Parse the Will-of-the-council threshold-clause body that
/// follows the "each player votes for <a> or <b>." opener. The strict-majority
/// / tie outcome is card-defined, not a CR subrule. Two sub-shapes:
///
/// ```text
/// // Binary outcome (Plea for Power, Split Decision, Coercive Portal, ...):
/// If <choice-x> gets more votes, <effect-x>.
/// If <choice-y> gets more votes or the vote is tied, <effect-y>.
///
/// // Single conditional (Trial of a Time Lord IV):
/// If <choice-x> gets more votes, <effect-x>.
/// ```
///
/// Each `If` clause names one of the vote `choices` and a single outcome
/// effect. A choice with no clause resolves to `Effect::NoOp` (CR 101.3 — no
/// effect). The `tie_breaker_index` is the choice whose clause carries the
/// "...or the vote is tied" qualifier; in the single-conditional shape (no tie
/// clause) the tie/loss outcome does nothing, so the tie-breaker points at the
/// unlisted no-op choice. Clauses may appear in either order; each effect binds
/// to its named choice's slot.
///
/// Returns a synthesized `Effect::Vote` with `tally_mode =
/// VoteTally::TopVotes { tie: TieResolution::Breaker(tie_breaker_index) }`, or
/// `None` when the body is not in this shape (so the caller falls through to the
/// classic per-vote fan-out parser).
fn parse_threshold_vote_clauses(
    input: &str,
    choices: &[String],
    kind: AbilityKind,
    starting_with: ControllerRef,
    voter_scope: VoterScope,
    visibility: VoteVisibility,
) -> Option<VoteIr> {
    // Per-choice effect slots, parallel to `choices`, plus the discovered
    // tie-breaker index. Each named clause binds to its choice's slot; unlisted
    // choices stay `None` and are filled with `Effect::NoOp` below.
    let mut slots: Vec<Option<Lowered<AbilityDefinition>>> =
        (0..choices.len()).map(|_| None).collect();
    let mut tie_breaker_index: Option<u8> = None;
    let mut walk = input.trim_start();
    let mut clause_count = 0usize;

    while !walk.is_empty() {
        let (rest, choice_lower, has_tie, effect_text) = parse_one_threshold_clause(walk, choices)?;
        let idx = choices.iter().position(|c| c == &choice_lower)?;
        if slots[idx].is_some() {
            // Same choice named twice — not a shape we model.
            return None;
        }
        let parsed = parse_effect_chain_with_context_and_provenance(
            effect_text,
            kind,
            &mut ParseContext::default(),
        );
        slots[idx] = Some(parsed);
        if has_tie {
            if tie_breaker_index.is_some() {
                // Two "...or the vote is tied" qualifiers — malformed.
                return None;
            }
            tie_breaker_index = Some(idx as u8);
        }
        clause_count += 1;
        walk = rest.trim_start();
    }

    // At least one well-formed "If <choice> gets more votes, ..." clause is
    // required — otherwise the body is not a threshold vote and the caller
    // should fall through to the per-vote parser.
    if clause_count == 0 {
        return None;
    }

    // Resolve the tie-breaker. If a clause carried the explicit "...or the vote
    // is tied" qualifier, use it. Otherwise (single-conditional shape: "If X
    // gets more votes, Y" with no alternative) the tie/loss does nothing, so
    // the tie-breaker is the first choice with no clause — its NoOp slot. If
    // every choice has a clause but none carried the tie qualifier, the body is
    // ambiguous about ties; reject so it isn't silently mis-modeled.
    let tie_breaker_index = match tie_breaker_index {
        Some(idx) => idx,
        None => slots.iter().position(|s| s.is_none()).map(|i| i as u8)?,
    };

    // CR 101.3: Fill any unlisted choice with a no-op outcome so the
    // `per_choice_effect.len() == choices.len()` Vote invariant holds.
    let mut history = Vec::new();
    let per_choice_effect: Vec<Box<AbilityDefinition>> = slots
        .into_iter()
        .enumerate()
        .map(|(index, slot)| match slot {
            Some(lowered) => {
                history.extend(lowered.history.into_iter().map(|record| {
                    PendingHistory::nested(record, InstructionStep::VoteChoice(index))
                }));
                Box::new(lowered.value)
            }
            None => Box::new(AbilityDefinition::new(kind, Effect::NoOp)),
        })
        .collect();

    Some(
        VoteIr::new(
            Effect::Vote {
                choices: choices.to_vec(),
                per_choice_effect,
                starting_with,
                voter_scope,
                tally_mode: VoteTally::TopVotes {
                    tie: TieResolution::Breaker(tie_breaker_index),
                },
                subject: VoteSubject::Named,
                visibility,
            },
            None,
        )
        .with_history(history),
    )
}

/// CR 701.38a: Parse the "...or tied for most votes" all-tied outcome over named
/// choices. Shape (Council Guardian):
///
/// ```text
/// This creature gains protection from each color with the most votes or tied
/// for most votes.
/// ```
///
/// The outcome sentence carries a self-reference grant template
/// (`[self-ref] gains <keyword> from each <characteristic>`) followed by the
/// "with the most votes [or tied for most votes]" suffix. For each named choice
/// the `each <characteristic>` distributor is substituted with that choice and
/// the per-choice effect is built via the standard keyword building block
/// (`parse_granted_keyword_fragment`), wrapped in a continuous self-grant.
///
/// CR 611.2a: the grant has no stated duration, so it lasts until the end of the
/// game (`Duration::Permanent`) — NOT the `UntilEndOfTurn` keyword-grant default.
/// CR 611.2b ("for as long as …") is a different case and is not used here.
///
/// Returns `None` (so dispatch falls through) when the outcome is not in this
/// self-reference keyword-grant shape.
fn parse_all_tied_vote_clause(
    input: &str,
    choices: &[String],
    kind: AbilityKind,
    starting_with: ControllerRef,
    voter_scope: VoterScope,
    visibility: VoteVisibility,
) -> Option<VoteIr> {
    let (sentence, _rest) = read_sentence(input);
    // Locate the "with the most votes [or tied for most votes]" suffix; `head`
    // is the grant template preceding it.
    let (head, (), tail) = scan_preceded(sentence, parse_most_votes_suffix)?;
    if !tail.trim().is_empty() {
        // Reject trailing text we are not modeling (keeps the detector tight).
        return None;
    }
    let head = head.trim_end();

    // CR 611.2a: detect any explicit trailing duration; absent → end of game.
    let (head_no_duration, explicit_duration) = strip_trailing_duration(head);

    // Split "[self-ref] gains <keyword-template>" → (subject, keyword template).
    let (subject, keyword_template) = split_self_grant(head_no_duration)?;
    if !is_self_reference(subject.trim()) {
        // Only a self-reference grant (this creature gains …) is modeled here.
        return None;
    }

    // For each named choice, substitute the `each <characteristic>` distributor
    // with the choice word and parse the resulting keyword phrase.
    let mut per_choice_effect: Vec<Box<AbilityDefinition>> = Vec::with_capacity(choices.len());
    for choice in choices {
        let phrase = substitute_each_noun(keyword_template, choice)?;
        let keyword = parse_granted_keyword_fragment(&phrase.to_lowercase())?;
        per_choice_effect.push(Box::new(build_self_keyword_grant(
            kind,
            keyword,
            explicit_duration.clone(),
            &phrase,
        )));
    }

    Some(VoteIr::new(
        Effect::Vote {
            choices: choices.to_vec(),
            per_choice_effect,
            starting_with,
            voter_scope,
            tally_mode: VoteTally::TopVotes {
                tie: TieResolution::AllTied,
            },
            subject: VoteSubject::Named,
            visibility,
        },
        None,
    ))
}

/// CR 701.38b: Parse an object-pool vote (Council's Judgment, Prime Minister's
/// Cabinet Room). The "choice list" was a target phrase (so `split_choices`
/// failed); parse it into a `candidate_filter`, then parse the
/// "Exile each <noun> with the most votes [or tied for most votes]" outcome
/// sentence into a single-target exile `outcome_template`.
///
/// `choice_text` is the raw target phrase ("a nonland permanent you don't
/// control"); `input` is the remainder after the opener sentence.
///
/// Returns `None` (strict failure → falls through) when the candidate phrase
/// does not fully parse, or the outcome is not a top-tally exile.
fn parse_object_vote_block(
    input: &str,
    choice_text: &str,
    kind: AbilityKind,
    starting_with: ControllerRef,
    voter_scope: VoterScope,
    visibility: VoteVisibility,
) -> Option<VoteIr> {
    // Strip a leading article so `parse_target` sees the bare descriptor.
    let candidate_phrase = strip_leading_article(choice_text.trim());
    let (candidate_filter, rest) = parse_target(candidate_phrase);
    if !rest.trim().is_empty() {
        // The candidate phrase was not fully classified — do not mis-parse.
        return None;
    }

    // Outcome sentence: "Exile each <noun> with the most votes [or tied…]".
    let (sentence, _rest) = read_sentence(input);
    let (head, (), tail) = scan_preceded(sentence, parse_most_votes_suffix)?;
    if !tail.trim().is_empty() {
        return None;
    }
    // Today every object council vote in this class exiles the winner(s). The
    // parser is the detector: require the "exile " verb via a combinator. A
    // non-exile outcome is a strict failure rather than a silent mis-parse.
    let exile_verb: nom::IResult<&str, &str, OracleError<'_>> =
        tag_no_case("exile ").parse(head.trim());
    if exile_verb.is_err() {
        return None;
    }

    // CR 701.38b + CR 608.2c: single-target exile. The specific winning object
    // is injected as `chain.targets[0]` by `resolve_top_votes_tally`, so the
    // template target is `Any` ("exile it") — the enumeration already applied
    // `candidate_filter`, and a top tie exiles exactly the tied winners.
    let exile = Effect::ChangeZone {
        actor: crate::types::ability::LibraryInstructionActor::Controller,
        library_shuffle: Default::default(),
        origin: Some(Zone::Battlefield),
        destination: Zone::Exile,
        target: TargetFilter::Any,
        owner_library: false,
        enter_transformed: false,
        enters_under: None,
        enter_tapped: EtbTapState::Unspecified,
        enters_attacking: false,
        up_to: false,
        enter_with_counters: vec![],
        conditional_enter_with_counters: vec![],
        face_down_profile: None,
        enters_modified_if: None,
    };
    let outcome_template = Box::new(AbilityDefinition::new(kind, exile));

    Some(VoteIr::new(
        Effect::Vote {
            choices: Vec::new(),
            per_choice_effect: Vec::new(),
            starting_with,
            voter_scope,
            tally_mode: VoteTally::TopVotes {
                tie: TieResolution::AllTied,
            },
            subject: VoteSubject::Objects {
                candidate_filter,
                outcome_template,
            },
            visibility,
        },
        None,
    ))
}

/// One filled per-choice slot produced by a conjoined-suffix clause:
/// `(choice_index, parsed_effect)`.
type VoteChoiceSlot = (usize, Lowered<AbilityDefinition>);

/// CR 701.38 + CR 608.2c: Parse a conjoined dual-suffix Council's-dilemma clause
/// (Capital Punishment): "Each [subject] [verb-A] for each <a> vote and [verb-B]
/// for each <b> vote." Succeeds only when ≥2 `for each <choice> vote` suffixes
/// are joined by `and`, so the single-suffix / random-setup path (Truth or
/// Consequences) is left to `parse_vote_for_each_suffix_clause`.
///
/// With no shared subject, require controller imperatives of unit magnitude.
/// Otherwise the shared subject ("Each opponent ") is prepended to every conjunct so
/// `parse_effect_chain_with_context` derives a uniform `player_scope` (mirroring
/// the single-clause path). Each conjunct's count slot is bound to
/// `QuantityRef::VoteCount { choice_index }` scaled by its per-unit magnitude.
///
/// Returns `(remainder, [(choice_index, parsed_def)])`, or `None` when the
/// clause is not in this conjoined shape.
fn parse_conjoined_suffix_clauses<'a>(
    input: &'a str,
    choices: &[String],
    kind: AbilityKind,
) -> Option<(&'a str, Vec<VoteChoiceSlot>)> {
    let (sentence, mut rest) = read_sentence(input);
    // Peel the shared subject prefix.
    let subj_res: OracleResult<'_, Option<&str>> = opt(alt((
        tag_no_case("each opponent "),
        tag_no_case("each other player "),
        tag_no_case("each player "),
    )))
    .parse(sentence);
    let (after_subject, subject) = subj_res.ok()?;

    let mut pairs: Vec<VoteChoiceSlot> = Vec::new();
    let mut remaining = after_subject;
    loop {
        // Locate the next "for each <choice> vote[s]" suffix; `head` is the
        // effect fragment before it.
        let (head, idx, tail) =
            scan_preceded(remaining, |i| parse_for_each_vote_suffix(i, choices))?;
        let head = head.trim();
        if head.is_empty() {
            return None;
        }
        let tail = tail.trim_start();
        let next = if tail.is_empty() {
            if pairs.is_empty() {
                return None;
            }
            None
        } else {
            Some(
                tag_no_case::<_, _, OracleError<'_>>("and ")
                    .parse(tail)
                    .ok()?
                    .0
                    .trim_start(),
            )
        };
        if subject.is_none() {
            let lower = head.to_lowercase();
            let (_, verb) = parse_verb(&lower).ok()?;
            if super::oracle_effect::normalize_verb_token(verb) != verb {
                return None;
            }
        }
        let conjunct_text = format!("{}{head}", subject.unwrap_or_default());
        let mut parsed = if tail.is_empty() && subject.is_none() {
            let (after, parsed) = parse_suffix_body(&conjunct_text, "", rest, choices, kind)?;
            rest = after;
            parsed
        } else {
            parse_effect_chain_with_context_and_provenance(
                &conjunct_text,
                kind,
                &mut ParseContext::default(),
            )
        };
        if subject.is_none()
            && (parsed.value.player_scope.is_some()
                || super::oracle::has_unimplemented(&parsed.value)
                || !matches!(
                    parsed.value.effect.count_expr(),
                    Some(QuantityExpr::Fixed { value: 1 })
                ))
        {
            return None;
        }
        bind_vote_count_aggregate(&mut parsed.value, idx)?;
        pairs.push((idx, parsed));
        let Some(after_and) = next else { break };
        remaining = after_and;
    }
    Some((rest, pairs))
}

/// CR 608.2c + CR 701.17c: a suffix owns instructions that read its
/// affected objects. A source-linked exile read additionally needs an exile
/// producer. An event amount alone cannot identify a set of cards.
fn reads_suffix_result(producer: &Effect, reader: &Effect) -> bool {
    let exile = super::oracle_effect::chain_clause_is_exile_producer(producer);
    let tracked = super::oracle_effect::publishes_tracked_set_from_resolution(producer)
        || matches!(producer, Effect::Mill { .. });
    if (tracked && effect_bound_filter_matches(reader, TargetFilter::references_tracked_set))
        || (exile && effect_bound_filter_matches(reader, TargetFilter::references_exiled_by_source))
    {
        return true;
    }
    let mut reads = false;
    reader.for_each_quantity_expr(&mut |expr| {
        reads |= expr.any_ref(&mut |qty| match qty {
            QuantityRef::TrackedSetSize | QuantityRef::FilteredTrackedSetSize { .. } => tracked,
            QuantityRef::CardsExiledBySource { .. } => exile,
            QuantityRef::ObjectCount { filter } => {
                (tracked && filter.references_tracked_set())
                    || (exile && filter.references_exiled_by_source())
            }
            QuantityRef::PropertyAggregate(aggregate) => match aggregate.source() {
                CardTypeSetSource::TrackedSet {
                    set: TrackedAnaphorSource::ChainSet,
                    ..
                } => tracked,
                CardTypeSetSource::ExiledBySource => exile,
                CardTypeSetSource::TrackedSet {
                    set: TrackedAnaphorSource::TriggeringBatch,
                    ..
                }
                | CardTypeSetSource::Zone { .. }
                | CardTypeSetSource::Objects { .. }
                | CardTypeSetSource::TurnJournal { .. }
                | CardTypeSetSource::TargetedObjects { .. }
                | CardTypeSetSource::AnyOf { .. } => false,
            },
            QuantityRef::InstructionResultAmount { .. }
            | QuantityRef::HandSize { .. }
            | QuantityRef::LifeTotal { .. }
            | QuantityRef::GraveyardSize { .. }
            | QuantityRef::LifeAboveStarting
            | QuantityRef::StartingLifeTotal { .. }
            | QuantityRef::StartingDeckSize { .. }
            | QuantityRef::TriggeringDiscoverValue
            | QuantityRef::TriggeringScryLookCount
            | QuantityRef::TriggeringScryBottomCount
            | QuantityRef::ObjectCountDistinct { .. }
            | QuantityRef::ObjectCountBySharedQuality { .. }
            | QuantityRef::PlayerCount { .. }
            | QuantityRef::CountersOn { .. }
            | QuantityRef::CountersOnObjects { .. }
            | QuantityRef::PlayerCounter { .. }
            | QuantityRef::TargetControllerCounter { .. }
            | QuantityRef::Variable { .. }
            | QuantityRef::Power { .. }
            | QuantityRef::BasePower { .. }
            | QuantityRef::Intensity { .. }
            | QuantityRef::Toughness { .. }
            | QuantityRef::ObjectManaValue { .. }
            | QuantityRef::TargetObjectManaValue { .. }
            | QuantityRef::ObjectColorCount { .. }
            | QuantityRef::ObjectNameWordCount { .. }
            | QuantityRef::NameStickerLetterCount { .. }
            | QuantityRef::ObjectTypelineComponentCount { .. }
            | QuantityRef::ManaSymbolsInManaCost { .. }
            | QuantityRef::SelfManaValue
            | QuantityRef::ControlledByEachPlayer { .. }
            | QuantityRef::TargetZoneCardCount { .. }
            | QuantityRef::Devotion { .. }
            | QuantityRef::DistinctCardTypes { .. }
            | QuantityRef::SharedCardTypes { .. }
            | QuantityRef::DistinctSubtypes { .. }
            | QuantityRef::DeployedBossCount
            | QuantityRef::ExiledCardPower { .. }
            | QuantityRef::ZoneCardCount { .. }
            | QuantityRef::BasicLandTypeCount { .. }
            | QuantityRef::ExiledFromHandThisResolution
            | QuantityRef::PreviousEffectAmount { .. }
            | QuantityRef::PreviousEffectCount
            | QuantityRef::LifeLost { .. }
            | QuantityRef::PartySize { .. }
            | QuantityRef::UnspentMana { .. }
            | QuantityRef::Speed { .. }
            | QuantityRef::EventContextAmount
            | QuantityRef::PreventionDamageAmount { .. }
            | QuantityRef::EventContextPlayerCount { .. }
            | QuantityRef::AttachmentsOnLeavingObject { .. }
            | QuantityRef::EventContextSourceCostX
            | QuantityRef::EventContextSourceModesChosen
            | QuantityRef::SpellsCast { .. }
            | QuantityRef::SpellsCastBeforeTriggeringSpell { .. }
            | QuantityRef::EnteredThisTurn { .. }
            | QuantityRef::SacrificedThisTurn { .. }
            | QuantityRef::CrimesCommittedThisTurn
            | QuantityRef::RingTemptCount
            | QuantityRef::EnergyPaidOrLostThisTurn
            | QuantityRef::BendTypesThisTurn
            | QuantityRef::LifeGained { .. }
            | QuantityRef::VotesReceived { .. }
            | QuantityRef::CardsDrawnThisTurn { .. }
            | QuantityRef::CardsDrawnLastTurn { .. }
            | QuantityRef::OpponentSpellsCastSinceLastTurn { .. }
            | QuantityRef::BattlefieldEntriesThisTurn { .. }
            | QuantityRef::LandsPlayedThisTurn { .. }
            | QuantityRef::TurnsTaken
            | QuantityRef::ZoneChangeCountThisTurn { .. }
            | QuantityRef::ZoneChangeAggregateThisTurn { .. }
            | QuantityRef::DamageDealtThisTurn { .. }
            | QuantityRef::NotedNumber
            | QuantityRef::ChosenNumber
            | QuantityRef::PlayerChosenNumber { .. }
            | QuantityRef::AttackedThisTurn { .. }
            | QuantityRef::DescendedThisTurn
            | QuantityRef::LoyaltyAbilitiesActivatedThisTurn { .. }
            | QuantityRef::SpellsCastThisGame { .. }
            | QuantityRef::CardsCycled { .. }
            | QuantityRef::CounterAddedThisTurn { .. }
            | QuantityRef::CardsDiscardedThisTurn { .. }
            | QuantityRef::TokensCreatedThisTurn { .. }
            | QuantityRef::PlayerActionsThisTurn { .. }
            | QuantityRef::DungeonsCompleted
            | QuantityRef::CostXPaid
            | QuantityRef::KickerCount
            | QuantityRef::AdditionalCostPaymentCount
            | QuantityRef::AdditionalCostPaymentCountFor { .. }
            | QuantityRef::CrewHistoryCount { .. }
            | QuantityRef::ConvokedCreatureCount
            | QuantityRef::TimesCostPaidThisResolution
            | QuantityRef::ManaSpentToCast { .. }
            | QuantityRef::ColorsInCommandersColorIdentity
            | QuantityRef::CommanderCastFromCommandZoneCount
            | QuantityRef::CommanderManaValue { .. }
            | QuantityRef::DistinctColorsAmong { .. }
            | QuantityRef::DistinctCounterKindsAmong { .. }
            | QuantityRef::VoteCount { .. }
            | QuantityRef::DieResultCount { .. }
            | QuantityRef::CoinFlipCount { .. } => false,
        });
    });
    reads
}

fn starts_vote_outcome(sentence: &str, choices: &[String]) -> bool {
    let sentence = skip_sequence_word(sentence);
    parse_for_each_vote_clause(sentence, choices).is_some()
        || parse_each_class_clause(sentence, choices).is_some()
        || parse_aggregate_tally_clause(sentence, choices).is_some()
        || scan_preceded(sentence, |i| parse_for_each_vote_suffix(i, choices)).is_some()
}

fn skip_sequence_word(input: &str) -> &str {
    tag_no_case::<_, _, OracleError<'_>>("then ")
        .parse(input)
        .map_or(input, |(rest, _)| rest)
}

/// CR 701.38b + CR 608.2c: remove just the tally binder. Reparse the
/// complete candidate so anaphors and history are lowered with their producer.
/// Never swallow an independent sibling just because an earlier link reads
/// the result.
fn parse_suffix_body<'a>(
    head: &str,
    tail: &str,
    mut rest: &'a str,
    choices: &[String],
    kind: AbilityKind,
) -> Option<(&'a str, Lowered<AbilityDefinition>)> {
    let mut body = head.to_owned();
    if !tail.is_empty() {
        let (following, _) = alt((
            tag_no_case::<_, _, OracleError<'_>>(", then "),
            tag_no_case(" then "),
            tag_no_case(", and then "),
        ))
        .parse(tail)
        .ok()?;
        if following.trim().is_empty() || starts_vote_outcome(following, choices) {
            return None;
        }
        body.push_str(", then ");
        body.push_str(following);
    }
    let parse = |text: &str| {
        parse_effect_chain_with_context_and_provenance(text, kind, &mut ParseContext::default())
    };
    let mut parsed = parse(&body);
    if !tail.is_empty() && !owns_suffix_chain(&parsed.value) {
        return None;
    }
    while !rest.is_empty() {
        let (sentence, after) = read_sentence(rest);
        if starts_vote_outcome(sentence, choices) {
            break;
        }
        body.push_str(". ");
        body.push_str(sentence);
        let candidate = parse(&body);
        let previous = suffix_followers(&parsed.value).count();
        // A per-result loop (e.g. "For each card drawn this way") cannot
        // become an unconditional post-vote instruction. Nor may a failed
        // count binding push a dependent instruction outside the ballot.
        let dependent = suffix_followers(&candidate.value)
            .skip(previous)
            .any(|node| {
                node.repeat_for.is_some()
                    || reads_suffix_result(&candidate.value.effect, &node.effect)
            });
        if !dependent {
            if tag_no_case::<_, _, OracleError<'_>>("for each ")
                .parse(skip_sequence_word(sentence))
                .is_ok()
            {
                return None;
            }
            break;
        }
        if !owns_suffix_chain(&candidate.value) {
            return None;
        }
        parsed = candidate;
        rest = after;
    }
    Some((rest, parsed))
}

fn suffix_followers(root: &AbilityDefinition) -> impl Iterator<Item = &AbilityDefinition> {
    std::iter::successors(root.sub_ability.as_deref(), |node| {
        node.sub_ability.as_deref()
    })
}

fn owns_suffix_chain(root: &AbilityDefinition) -> bool {
    matches!(
        root.effect.count_expr(),
        Some(QuantityExpr::Fixed { value: 1 })
    ) && root.player_scope.is_none()
        && root.sub_ability.is_some()
        && !super::oracle::has_unimplemented(root)
        && suffix_followers(root).all(|node| {
            node.repeat_for.is_none() && reads_suffix_result(&root.effect, &node.effect)
        })
}

/// CR 120.1 + CR 701.38: Match a trailing "for each <choice> vote[s]" suffix,
/// returning the matched choice index. Shared by the single-suffix and
/// conjoined-suffix clause parsers.
fn parse_for_each_vote_suffix<'a>(
    i: &'a str,
    choices: &[String],
) -> nom::IResult<&'a str, usize, OracleError<'a>> {
    let (i, _) = tag_no_case("for each ").parse(i)?;
    let (i, choice) =
        take_while1(|c: char| c.is_alphanumeric() || c == '\'' || c == '-').parse(i)?;
    let idx = match choices.iter().position(|c| c.eq_ignore_ascii_case(choice)) {
        Some(idx) => idx,
        None => {
            return Err(nom::Err::Error(nom::error::Error::new(
                i,
                nom::error::ErrorKind::Verify,
            )))
        }
    };
    let (i, _) = tag_no_case(" vote").parse(i)?;
    let (i, _) = opt(tag_no_case("s")).parse(i)?;
    Ok((i, idx))
}

/// CR 608.2c: Bind a parsed effect's count slot to
/// `QuantityRef::VoteCount { choice_index }` scaled by its existing per-unit
/// `Fixed` magnitude ("deals 3 damage" → 3; "sacrifices a creature" → 1). The
/// aggregate body resolves once and `resolve_ref` sums the full tally. Returns
/// `None` (strict failure) when the effect exposes no bindable count slot.
fn bind_vote_count_aggregate(parsed: &mut AbilityDefinition, idx: usize) -> Option<()> {
    let per_unit = match parsed.effect.count_expr() {
        Some(QuantityExpr::Fixed { value }) if *value >= 0 => *value as u32,
        _ => 1,
    };
    *parsed.effect.count_expr_mut()? = QuantityExpr::Ref {
        qty: QuantityRef::VoteCount {
            choice_index: idx as u32,
        },
    }
    .scaled_by(per_unit);
    Some(())
}

/// CR 701.38a: Match a "with the most votes[ or tied for most votes]" outcome
/// suffix. The optional "or tied for most votes" qualifier is the all-tied
/// signal; the bare form ("each X with the most votes") is likewise all-that-
/// tie, so both map to `TieResolution::AllTied` (the single-winner "or the vote
/// is tied" form is recognized by the distinct "If X gets more votes" threshold
/// shape, not this suffix). Returns `()` — the caller already knows it is
/// resolving an all-tied vote.
fn parse_most_votes_suffix(i: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    let (i, _) = tag_no_case("with the most votes").parse(i)?;
    let (i, _) = opt(tag_no_case(" or tied for most votes")).parse(i)?;
    Ok((i, ()))
}

/// Split a "[subject] gains <keyword-template>" grant head into its subject and
/// keyword-template halves. Accepts "gains"/"gain"/"has" as the grant verb. The
/// verb is matched as a standalone word at a word boundary (via `scan_preceded`),
/// so the returned template excludes the verb.
fn split_self_grant(head: &str) -> Option<(&str, &str)> {
    for verb in ["gains ", "gain ", "has "] {
        if let Some((subject, (), template)) = scan_preceded(head, |i| {
            value((), tag_no_case::<_, _, OracleError<'_>>(verb)).parse(i)
        }) {
            let template = template.trim();
            if !template.is_empty() {
                return Some((subject.trim(), template));
            }
        }
    }
    None
}

/// True when `subject` is a self-reference (`~`, or any
/// `SELF_REF_TYPE_PHRASES` entry such as "this creature").
fn is_self_reference(subject: &str) -> bool {
    let lower = subject.to_lowercase();
    lower == "~"
        || SELF_REF_TYPE_PHRASES
            .iter()
            .any(|p| lower == *p || lower == format!("{p}s"))
}

/// Substitute the `each <characteristic>` distributor in a keyword template with
/// a concrete choice word: "protection from each color" + "blue" → "protection
/// from blue". Returns `None` when no `each <noun>` distributor is present.
fn substitute_each_noun(template: &str, choice: &str) -> Option<String> {
    let (before, _, after_each) = scan_preceded(template, |i| {
        tag_no_case::<_, _, OracleError<'_>>("each ").parse(i)
    })?;
    // Drop the `<noun>` word following "each ".
    let (_noun, after_noun) = read_word(after_each)?;
    Some(format!("{before}{choice}{after_noun}"))
}

/// CR 611.2a + CR 702.16: Build a continuous self-grant of `keyword`. With no
/// stated duration the grant lasts until the end of the game
/// (`Duration::Permanent`) — for a `SelfRef` grant this naturally ends when the
/// host leaves play. An explicit trailing duration (e.g. "until end of turn")
/// is honored when present.
fn build_self_keyword_grant(
    kind: AbilityKind,
    keyword: Keyword,
    explicit_duration: Option<Duration>,
    description: &str,
) -> AbilityDefinition {
    AbilityDefinition::new(
        kind,
        Effect::GenericEffect {
            static_abilities: vec![StaticDefinition::continuous()
                .affected(TargetFilter::SelfRef)
                .modifications(vec![ContinuousModification::AddKeyword { keyword }])
                .description(description.to_string())],
            // CR 611.2a: resolution-set continuous effect, no stated duration →
            // until end of the game (NOT the EOT keyword-grant default, and NOT
            // CR 611.2b's "for as long as …" case).
            duration: Some(explicit_duration.unwrap_or(Duration::Permanent)),
            target: None,
            end_cost: None,
        },
    )
}

/// Strip a leading "a "/"an " article so a bare descriptor reaches `parse_target`
/// (which only strips articles before "target").
fn strip_leading_article(text: &str) -> &str {
    let res: nom::IResult<&str, (), OracleError<'_>> =
        value((), alt((tag_no_case("a "), tag_no_case("an ")))).parse(text);
    match res {
        Ok((rest, ())) => rest,
        Err(_) => text,
    }
}

/// Parse a single `"If <choice> gets more votes[ or the vote is tied], <effect>."`
/// clause. Returns the unconsumed remainder, the matched choice (lowercase),
/// whether the "...or the vote is tied" qualifier was present, and the inner
/// effect text (trailing period stripped).
pub(super) fn parse_one_threshold_clause<'a>(
    input: &'a str,
    choices: &[String],
) -> Option<(&'a str, String, bool, &'a str)> {
    // "if " opener (case-insensitive); operate on original-case input so the
    // extracted effect text keeps its casing.
    let res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), tag_no_case("if ")).parse(input);
    let (after_if, ()) = res.ok()?;

    let (choice, after_choice) = read_word(after_if)?;
    let choice_lower = choice.to_lowercase();
    if !choices.iter().any(|c| c == &choice_lower) {
        return None;
    }

    // " gets more votes" then an optional " or the vote is tied" before the
    // comma that introduces the effect body.
    let res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), tag_no_case(" gets more votes")).parse(after_choice);
    let (after_votes, ()) = res.ok()?;

    let tie_res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), tag_no_case(" or the vote is tied")).parse(after_votes);
    let (after_tie, has_tie) = match tie_res {
        Ok((rest, ())) => (rest, true),
        Err(_) => (after_votes, false),
    };

    let res: nom::IResult<&'a str, (), OracleError<'a>> = value((), tag(", ")).parse(after_tie);
    let (after_comma, ()) = res.ok()?;

    // The effect body extends until the next "If " clause or end of input.
    let (effect_text, rest) = read_effect_until_next_if(after_comma);
    Some((rest, choice_lower, has_tie, effect_text))
}

/// Read maximally up to the next `"If "` clause or end of input, stripping a
/// trailing period. Mirrors `read_effect_until_next_clause` but splits on the
/// threshold-vote `"If "` boundary.
fn read_effect_until_next_if(input: &str) -> (&str, &str) {
    let (head, tail) = scan_split_at_phrase(input, |i| {
        tag_no_case::<_, _, OracleError<'_>>("if ").parse(i)
    })
    .unwrap_or((input, ""));
    let head_trimmed = head.trim_end();
    // allow-noncombinator: structural period strip on pre-extracted sentence clause
    let head_no_period = head_trimmed.strip_suffix('.').unwrap_or(head_trimmed);
    (head_no_period.trim(), tail.trim_start())
}

/// Parse the optional "starting with you, " prefix. Returns the unconsumed
/// remainder plus the resolved `ControllerRef`. Other phrasings ("starting
/// with the player to your left") map to `ControllerRef::You` until we model
/// player-position refs.
fn parse_starting_with(input: &str) -> Option<(&str, ControllerRef)> {
    let res: nom::IResult<&str, (), OracleError<'_>> = value(
        (),
        alt((
            tag_no_case("starting with you, "),
            tag_no_case("starting with you "),
        )),
    )
    .parse(input);
    match res {
        Ok((rest, ())) => Some((rest, ControllerRef::You)),
        Err(_) => None,
    }
}

/// The parsed result of a vote opener clause: the remainder after the choice
/// sentence, the raw choice-list text (split into named choices or routed to the
/// object path by the caller), the voter scope, and the ballot visibility.
struct ParsedVoteOpener<'a> {
    /// None for a choice without vote wording (CR 701.38c).
    voting: Option<VoteVisibility>,
    rest: &'a str,
    choice_text: &'a str,
    voter_scope: VoterScope,
}

/// Parse the opener that precedes the vote choice list. Shapes:
///
/// | Pattern                                      | `VoterScope` / visibility    |
/// |----------------------------------------------|------------------------------|
/// | `"each player votes for "`                   | `AllPlayers` / `Open`        |
/// | `"each player secretly votes for "`          | `AllPlayers` / `Secret`      |
/// | `"each player may vote for "`                | `AllPlayers` / `Open`        |
/// | `"each player chooses "`                     | `AllPlayers` / `Open`        |
/// | `"each opponent chooses "`                   | `EachOpponent` / `Open`      |
/// | `"each opponent may choose "`                | `EachOpponent` / `Open`      |
/// | `"for each player, choose "`                 | `ControllerLabels` / `Open`  |
///
/// Returns a [`ParsedVoteOpener`] carrying the unconsumed remainder, the raw
/// choice-list text, the resolved voter scope, and the ballot visibility.
///
/// The secret opener (Truth or Consequences) is now a first-class branch: the
/// engine withholds per-ballot `VoteCast` events and scrubs running tallies
/// until the simultaneous reveal (`VoteVisibility::Secret`).
///
/// The `ControllerLabels` opener is Battlebond's friend-or-foe pattern
/// (no explicit CR section; resolution follows CR 101.4 APNAP + CR 608.2
/// general spell resolution). The leading `"for each player, "` is
/// consumed here (mirroring the `"starting with you, "` handling) so the
/// chain splitter does not bisect the opener.
fn parse_each_player_votes_clause(input: &str) -> Option<ParsedVoteOpener<'_>> {
    let res: nom::IResult<&str, (VoterScope, Option<VoteVisibility>), OracleError<'_>> = alt((
        value(
            (VoterScope::AllPlayers, Some(VoteVisibility::Secret)),
            tag_no_case("each player secretly votes for "),
        ),
        value(
            (VoterScope::AllPlayers, Some(VoteVisibility::Open)),
            tag_no_case("each player votes for "),
        ),
        value(
            (VoterScope::AllPlayers, Some(VoteVisibility::Open)),
            tag_no_case("each player may vote for "),
        ),
        value(
            (VoterScope::EachOpponent, None),
            tag_no_case("each opponent chooses "),
        ),
        value(
            (VoterScope::EachOpponent, None),
            tag_no_case("each opponent may choose "),
        ),
        value(
            (VoterScope::AllPlayers, None),
            tag_no_case("each player chooses "),
        ),
        value(
            (VoterScope::ControllerLabels, None),
            tag_no_case("for each player, choose "),
        ),
    ))
    .parse(input);
    let (rest, (voter_scope, voting)) = res.ok()?;

    let visibility = voting.unwrap_or(VoteVisibility::Open);
    // Read the choice-list, then the caller splits it into named choices or
    // routes a target phrase to the object-pool vote path.
    //
    // The secret opener ends the choice list with ", then those votes are
    // revealed" (Truth or Consequences: "...votes for truth or consequences,
    // then those votes are revealed.") — there is no period before the reveal
    // marker. Open openers end the choice list at the sentence period.
    let (after, choice_text) = match visibility {
        VoteVisibility::Secret => {
            let (before, _, after_reveal) = scan_preceded(rest, |i| {
                tag_no_case::<_, _, OracleError<'_>>("then those votes are revealed").parse(i)
            })?;
            // allow-noncombinator: structural list-tail trim on a pre-extracted clause
            let choice_text = before.trim().trim_end_matches(',').trim();
            // allow-noncombinator: structural sentence-boundary trim after the reveal marker
            let after = after_reveal
                .trim_start()
                .trim_start_matches('.')
                .trim_start();
            (after, choice_text)
        }
        VoteVisibility::Open => read_until_period(rest)?,
    };
    Some(ParsedVoteOpener {
        rest: after,
        voting,
        choice_text,
        voter_scope,
    })
}

/// Parse a single "For each ..." clause. Two shapes are accepted:
///
/// 1. `"for each <choice> vote, <effect>."`            (Tivit / classic council's-dilemma)
/// 2. `"for each <player-noun> who chose <choice>, <effect>."` (Master of Ceremonies)
///
/// Returns the unconsumed remainder, the matched choice (lowercase), the
/// inner effect text, and a flag indicating whether the clause was the
/// "who chose" shape (which triggers `PlayerFilter::VotedFor` wiring on
/// the parsed sub-effect).
///
/// Whitespace handling:
/// * Accepts both upper- and lowercase "For"/"for".
/// * Consumes a trailing period if present.
fn parse_for_each_vote_clause<'a>(
    input: &'a str,
    choices: &[String],
) -> Option<(&'a str, (String, &'a str, bool))> {
    // Case-insensitive opener; operates directly on original-case input so
    // downstream slices preserve casing without offset arithmetic.
    let res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), tag_no_case("for each ")).parse(input);
    let (rest_after_for, ()) = res.ok()?;

    // Try the "<player-noun> who chose <choice>, " shape first — its prefix
    // is alphabetic-leading just like the simple "<choice> vote, " shape, so
    // a successful match here unambiguously routes to the VotedFor wiring.
    if let Some((after_clause, choice_lower)) =
        parse_who_chose_player_clause(rest_after_for, choices)
    {
        let (effect_text, rest) = read_effect_until_next_clause(after_clause);
        return Some((rest, (choice_lower, effect_text, true)));
    }

    // Fallback: classic "<choice> vote, <effect>" shape.
    // Read the choice token (case-insensitive); choices are whitespace-free
    // single words in canonical Council's-dilemma cards.
    let (choice, after_choice) = read_word(rest_after_for)?;
    let choice_lower = choice.to_lowercase();
    if !choices.iter().any(|c| c == &choice_lower) {
        return None;
    }
    // Consume " vote, " (singular) — plural "votes" would imply the resolver
    // re-tally pattern that Council's dilemma never uses; reject to keep the
    // detector tight.
    let (after_vote, _): (&str, &str) = tag::<_, _, OracleError<'_>>(" vote, ")
        .parse(after_choice)
        .ok()?;
    let (effect_text, rest) = read_effect_until_next_clause(after_vote);
    Some((rest, (choice_lower, effect_text, false)))
}

/// Parse a single "Each <choice> <effect>." clause used by Battlebond's
/// friend-or-foe cards (no explicit CR section): Pir's Whim, Khorvath's
/// Fury, Regna's Sanction, Virtus's Maneuver, Zndrsplt's Judgment. The
/// `<choice>` token must be a member of the parent vote's `choices` list
/// (canonically `["friend", "foe"]`).
///
/// Shape: `"Each <choice> <effect>."` — case-insensitive on `"Each"`.
///
/// Returns the unconsumed remainder, the matched choice (lowercase), the
/// inner effect text, and `who_chose=true` (the per-class fan-out always
/// routes via `PlayerFilter::VotedFor`).
///
/// Distinct from `parse_for_each_vote_clause`: that helper recognizes
/// `"For each <choice> vote, <effect>"` and `"For each player who chose
/// <choice>, <effect>"`. The bare-`"Each <choice>"` shape only fires
/// under `VoterScope::ControllerLabels`; otherwise it would false-match
/// general "Each creature..." imperatives.
fn parse_each_class_clause<'a>(
    input: &'a str,
    choices: &[String],
) -> Option<(&'a str, (String, &'a str, bool))> {
    // Case-insensitive opener; operates directly on original-case input.
    let res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), tag_no_case("each ")).parse(input);
    let (after_each, ()) = res.ok()?;
    // Read the choice token and confirm it's a valid class.
    let (choice, after_choice) = read_word(after_each)?;
    let choice_lower = choice.to_lowercase();
    if !choices.iter().any(|c| c == &choice_lower) {
        return None;
    }
    // Consume the single space between the class label and the verb. The
    // body extends until the next `"Each "` (start of the sibling class
    // clause) or end of input. Strip the trailing period.
    let (after_space, _): (&str, &str) =
        tag::<_, _, OracleError<'_>>(" ").parse(after_choice).ok()?;
    let (effect_text, rest) = read_effect_until_each_class(after_space, choices);
    Some((rest, (choice_lower, effect_text, true)))
}

/// Read maximally up to the next `"Each <choice>"` clause or end of input,
/// where `<choice>` is a member of the parent vote's `choices` list. Strips
/// trailing period.
///
/// Implementation: a single nom combinator (`tag_no_case("each ")` →
/// `take_while1` for the class word → verify membership and trailing space)
/// is tried at every word boundary in `input` via `scan_split_at_phrase`.
/// The dynamic `choices` vocabulary is handled by `take_while1` + an inline
/// membership check rather than `alt()`, because `alt()` requires a static
/// tuple of branches.
///
/// This prevents false positives on intra-body phrases like
/// `"on each creature they control"` (Regna's Sanction friend body) where
/// `"each"` is the distributive quantifier inside an imperative, not the
/// start of a sibling class clause: `take_while1` reads "creature", which
/// fails the class-label membership check.
fn read_effect_until_each_class<'a>(input: &'a str, choices: &[String]) -> (&'a str, &'a str) {
    let is_word_char = |c: char| c.is_alphanumeric() || c == '\'' || c == '-';
    let try_each_class_marker = |i: &'a str| -> nom::IResult<&'a str, (), OracleError<'a>> {
        let (after_each, _) = tag_no_case::<_, _, OracleError<'a>>("each ").parse(i)?;
        let (after_word, word) =
            take_while1::<_, _, OracleError<'a>>(is_word_char).parse(after_each)?;
        let (_, _) = tag::<_, _, OracleError<'a>>(" ").parse(after_word)?;
        if !choices.iter().any(|c| c.eq_ignore_ascii_case(word)) {
            return Err(nom::Err::Error(nom::error::Error::new(
                i,
                nom::error::ErrorKind::Verify,
            )));
        }
        Ok((after_word, ()))
    };
    let (head, tail) = scan_split_at_phrase(input, try_each_class_marker).unwrap_or((input, ""));
    let head_trimmed = head.trim_end();
    // allow-noncombinator: structural period strip on pre-extracted sentence clause
    let head_no_period = head_trimmed.strip_suffix('.').unwrap_or(head_trimmed);
    (head_no_period.trim(), tail.trim_start())
}

/// CR 608.2c: a per-choice body that fans out over the players who chose its
/// option (`PlayerFilter::VotedFor`, run once per such player by the
/// `player_scope` driver) is parsed with the iterated player as its
/// third-person antecedent, so "that player", "they control" and a "they" that
/// acts as a player name that player; a "they" that a continuous modification
/// affects right after a clause acting on an object set ("Untap those creatures
/// and they gain haste") names that set (`subject.rs` · `resolve_they_pronoun`).
/// A body that does not fan out (`None`) parses on a default context.
fn parse_per_choice_body(
    text: &str,
    kind: AbilityKind,
    scope: Option<ControllerRef>,
) -> Lowered<AbilityDefinition> {
    let mut ctx = ParseContext::default();
    match scope {
        Some(scope) => ctx.with_player_scope(scope, |ctx| {
            parse_effect_chain_with_context_and_provenance(text, kind, ctx)
        }),
        None => parse_effect_chain_with_context_and_provenance(text, kind, &mut ctx),
    }
}

/// Parse the "who chose" sub-shape of a `for each ...` clause:
///
///   `"<player-noun> who chose <choice>, "`
///
/// where `<player-noun>` is `"player"` or `"opponent"` and `<choice>` must
/// be a member of the parent vote's `choices` list. Returns the remainder
/// after the trailing `", "` and the matched choice (lowercase).
fn parse_who_chose_player_clause<'a>(
    input: &'a str,
    choices: &[String],
) -> Option<(&'a str, String)> {
    let res: nom::IResult<&'a str, (), OracleError<'a>> =
        value((), alt((tag_no_case("player"), tag_no_case("opponent")))).parse(input);
    let (after_noun, ()) = res.ok()?;
    let (after_who, _): (&str, &str) = tag_no_case::<_, _, OracleError<'_>>(" who chose ")
        .parse(after_noun)
        .ok()?;
    let (choice_word, after_choice) = read_word(after_who)?;
    let choice_lower = choice_word.to_lowercase();
    if !choices.iter().any(|c| c == &choice_lower) {
        return None;
    }
    let (after_comma, _): (&str, &str) = tag::<_, _, OracleError<'_>>(", ")
        .parse(after_choice)
        .ok()?;
    Some((after_comma, choice_lower))
}

/// Read a maximal prefix up to (but not including) the next "For each "
/// clause or, when none follows, the end of its own sentence. Strips a trailing
/// period from the consumed slice.
///
/// `scan_split_at_phrase` + `tag_no_case` is the idiomatic combinator pair
/// for "split at the next word-boundary occurrence of <phrase>": it tries
/// the combinator at every word boundary and returns the split point on
/// the first match.
fn read_effect_until_next_clause(input: &str) -> (&str, &str) {
    let (head, tail) = scan_split_at_phrase(input, |i| {
        tag_no_case::<_, _, OracleError<'_>>("for each ").parse(i)
    })
    // With no later "for each " clause, fall back to a sentence boundary: Expropriate prints its
    // self-exile as a separate instruction.
    .or_else(|| {
        parse_period_sentence(input)
            .ok()
            .map(|(rest, sentence)| (sentence, rest))
    })
    .unwrap_or((input, ""));
    let head_trimmed = head.trim_end();
    // allow-noncombinator: structural period strip on pre-extracted sentence clause
    let head_no_period = head_trimmed.strip_suffix('.').unwrap_or(head_trimmed);
    (head_no_period.trim(), tail.trim_start())
}

/// Parse one aggregate-tally per-choice clause (Emissary Green):
///
///   `"<effect ...a number of <X>...> equal to [<multiplier>] the number of <choice> votes."`
///
/// Canonical bodies:
///   * "You create a number of Treasure tokens equal to twice the number of profit votes."
///   * "Put a number of +1/+1 counters on each creature you control equal to the number of security votes."
///
/// The per-vote multiplier ("twice" → 2, "<n> times" → n, absent → 1) scales
/// the typed `QuantityRef::VoteCount` the caller binds into the effect's count
/// slot. The Vote resolver runs an aggregate-count body once and `resolve_ref`
/// sums the full tally (CR 701.38 + CR 608.2c), so the bound count yields
/// `multiplier × votes` total — exactly the aggregate the Oracle text describes.
///
/// Returns `(remainder_after_sentence, choice_lowercase, effect_head, multiplier)`,
/// where `effect_head` is the effect text preceding the "equal to ... votes"
/// tally suffix (still carrying its "a number of <X>" placeholder count, which
/// the caller rebinds). `None` when the clause is not in this shape, letting the
/// caller fall through.
fn parse_aggregate_tally_clause<'a>(
    input: &'a str,
    choices: &[String],
) -> Option<(&'a str, String, &'a str, u32)> {
    let (sentence, rest) = read_sentence(input);
    // Locate "equal to [<multiplier>] the number of <choice> votes" at a word
    // boundary via a single combinator; `scan_preceded` returns the head before
    // the match, the parsed (choice, multiplier), and the post-match remainder.
    let suffix = |i: &'a str| -> nom::IResult<&'a str, (String, u32), OracleError<'a>> {
        let (i, _) = tag_no_case("equal to ").parse(i)?;
        let (i, multiplier) = parse_tally_multiplier(i)?;
        let (i, _) = tag_no_case("the number of ").parse(i)?;
        let (i, choice) =
            take_while1(|c: char| c.is_alphanumeric() || c == '\'' || c == '-').parse(i)?;
        if !choices.iter().any(|c| c.eq_ignore_ascii_case(choice)) {
            return Err(nom::Err::Error(nom::error::Error::new(
                i,
                nom::error::ErrorKind::Verify,
            )));
        }
        let (i, _) = tag_no_case(" votes").parse(i)?;
        Ok((i, (choice.to_lowercase(), multiplier)))
    };
    let (head, (choice, multiplier), tail) = scan_preceded(sentence, suffix)?;
    // The tally clause must be the sentence suffix — reject trailing text we
    // are not modeling (keeps the detector tight).
    if !tail.trim().is_empty() {
        return None;
    }
    Some((rest, choice, head.trim_end(), multiplier))
}

/// Parse a trailing-suffix aggregate vote clause — the sibling of
/// [`parse_aggregate_tally_clause`] for the `"<effect> for each <choice> vote"`
/// shape, where the tally tail FOLLOWS the effect instead of preceding it.
///
/// Canonical body (Truth or Consequences):
///   `"Then choose an opponent at random. ~ deals 3 damage to that player for each consequences vote."`
///
/// Two optional pieces:
/// 1. A leading `"[then ]choose a(n) (opponent|player) at random. "` setup
///    sentence. When present its `ChoiceType` is returned so the caller can hoist
///    an `Effect::Choose { selection: Random, persist }` to wrap the Vote
///    (CR 608.2d random selection; CR 102.2 opponent). The `"that player"` anaphor
///    in the effect body — which `parse_effect_chain_with_context` lowers to
///    `TargetFilter::TriggeringPlayer` — is then retargeted to
///    `TargetFilter::SourceChosenPlayer` so the damage resolves against the
///    persisted chosen player (CR 608.2c).
/// 2. A per-unit multiplier carried by the parsed effect's own count/amount slot
///    (`"deals 3 damage ..."` → 3 per vote; `"create a Treasure token ..."` → 1
///    per vote). The slot is rebound to
///    `QuantityRef::VoteCount { choice_index }` scaled by that multiplier, so the
///    aggregate body resolves ONCE and `resolve_ref` sums the full tally
///    (CR 701.38 + CR 608.2c), yielding `multiplier × votes`.
///
/// Returns `(remainder, choice_index, parsed_def, setup_choice_type)`, or `None`
/// when the clause is not in this shape (so the caller falls through to the
/// prefix aggregate parser).
fn parse_vote_for_each_suffix_clause<'a>(
    input: &'a str,
    choices: &[String],
    kind: AbilityKind,
) -> Option<(
    &'a str,
    usize,
    Lowered<AbilityDefinition>,
    Option<ChoiceType>,
)> {
    // 1. Optional "[then ]choose a(n) opponent/player at random. " setup. The
    //    whole tuple is `opt`-wrapped, so when the leading "then " matches but the
    //    "choose ... at random" alternative does not, nom restores the original
    //    input (the "then " is not consumed) and `setup` is `None`.
    let setup_res: nom::IResult<&'a str, Option<ChoiceType>, OracleError<'a>> = opt((
        opt(tag_no_case("then ")),
        alt((
            value(
                ChoiceType::opponent(),
                tag_no_case("choose an opponent at random"),
            ),
            value(
                ChoiceType::player(),
                tag_no_case("choose a player at random"),
            ),
        )),
        tag(". "),
    ))
    .map(|opt_tuple| opt_tuple.map(|(_, ct, _)| ct))
    .parse(input);
    let (after_setup, setup) = setup_res.ok()?;

    // 2. Read the producer and its dependent continuations before binding.
    let (sentence, rest) = read_sentence(after_setup);
    let (head, idx, tail) = scan_preceded(sentence, |i| parse_for_each_vote_suffix(i, choices))?;
    let head = head.trim_end();
    if head.is_empty() {
        return None;
    }
    let (rest, mut parsed) = parse_suffix_body(head, tail, rest, choices, kind)?;
    bind_vote_count_aggregate(&mut parsed.value, idx)?;

    // 3. When a random "choose <player>" setup was hoisted to wrap the Vote, the
    //    "that player" anaphor (lowered to TriggeringPlayer) refers to the
    //    persisted chosen player; retarget it so the damage resolves against that
    //    choice (CR 608.2c + CR 120.1).
    if setup.is_some() {
        retarget_that_player_to_chosen(parsed.value.effect.as_mut());
    }

    Some((rest, idx, parsed, setup))
}

/// Retarget a `"that player"` anaphor (`TargetFilter::TriggeringPlayer`) to the
/// persisted chosen player (`TargetFilter::SourceChosenPlayer`) on a
/// player-directed effect. Used after a random "choose an opponent" setup is
/// hoisted to wrap the Vote: the damage clause's recipient is the chosen
/// opponent, recorded as `ChosenAttribute::Player` and resolved by
/// `deal_damage::player_context_target`. Only `Effect::DealDamage` carries this
/// anaphor in the suffix-vote class today; extend with new arms as new shapes
/// ship.
///
/// CR 608.2c: the controller follows instructions in order written; later text
/// ("that player") modifies the meaning of earlier text by referring back to the
/// player chosen in the preceding "choose an opponent at random" instruction.
fn retarget_that_player_to_chosen(effect: &mut Effect) {
    if let Effect::DealDamage { target, .. } = effect {
        if matches!(target, TargetFilter::TriggeringPlayer) {
            *target = TargetFilter::SourceChosenPlayer;
        }
    }
}

/// Parse the optional per-vote multiplier preceding "the number of <choice>
/// votes": `"twice "` → 2, `"<n> times "` → n (digit or English word), and an
/// absent multiplier → 1. Always succeeds so it composes inside the tally
/// combinator.
fn parse_tally_multiplier(input: &str) -> OracleResult<'_, u32> {
    alt((
        value(2u32, tag_no_case("twice ")),
        map((parse_number, tag_no_case(" times ")), |(n, _)| n),
        success(1u32),
    ))
    .parse(input)
}

/// Split the input at the first period: returns `(sentence, remainder)` with
/// surrounding whitespace trimmed. The final clause may lack a trailing period,
/// in which case the whole input is the sentence and the remainder is empty.
fn read_sentence(input: &str) -> (&str, &str) {
    match input.find('.') {
        Some(idx) => (input[..idx].trim(), input[idx + 1..].trim_start()),
        None => (input.trim(), ""),
    }
}

/// Read a word (alphanumeric + apostrophes). Returns (word, remainder).
fn read_word(input: &str) -> Option<(&str, &str)> {
    let end = input
        .char_indices()
        .find(|(_, c)| !c.is_alphanumeric() && *c != '\'' && *c != '-')
        .map(|(i, _)| i)
        .unwrap_or(input.len());
    if end == 0 {
        return None;
    }
    Some((&input[..end], &input[end..]))
}

/// Read characters up to and including a period; return the substring before
/// the period and the remainder after it.
fn read_until_period(input: &str) -> Option<(&str, &str)> {
    let idx = input.find('.')?;
    Some((&input[idx + 1..], &input[..idx]))
}

/// CR 701.38: Recover the named vote choices from a vote body's tally
/// references when the opener's choice list was lost to card-name normalization
/// (a card named after its own choices — Truth or Consequences — has "truth or
/// consequences" replaced by `~`). Scans the body at word boundaries for
/// "the number of <word> vote[s]" and "for each <word> vote[s]", collecting the
/// referenced choice words in first-seen order (deduplicated).
fn recover_choices_from_body(body: &str) -> Vec<String> {
    let mut choices: Vec<String> = Vec::new();
    let mut remaining = body;
    while !remaining.is_empty() {
        if let Ok((_, word)) = parse_vote_ref_word(remaining) {
            let w = word.to_lowercase();
            // allow-noncombinator: Vec membership dedup, not parsing dispatch
            if !choices.contains(&w) {
                choices.push(w);
            }
        }
        // allow-noncombinator: word-boundary scan advance (PATTERNS.md §9 scanning loop)
        remaining = remaining
            .find(' ')
            .map_or("", |idx| remaining[idx + 1..].trim_start());
    }
    choices
}

/// Match a leading vote-count reference — "the number of <word> vote[s]" or
/// "for each <word> vote[s]" — returning the referenced choice word.
fn parse_vote_ref_word(i: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
    let (i, _) = alt((tag_no_case("the number of "), tag_no_case("for each "))).parse(i)?;
    let (i, word) = take_while1(|c: char| c.is_alphanumeric() || c == '\'' || c == '-').parse(i)?;
    let (i, _) = tag_no_case(" vote").parse(i)?;
    let (i, _) = opt(tag_no_case("s")).parse(i)?;
    Ok((i, word))
}

/// Split a list like "evidence or bribery" or "guards, hounds, or dragons"
/// into individual lowercase choices. Returns `None` if fewer than two
/// choices were found.
///
/// Uses nom to consume word tokens separated by `", or "`, `" or "`, or `", "` —
/// handling the standard MTG list formats without string-splitting on raw bytes.
fn split_choices(input: &str) -> Option<Vec<String>> {
    let lower = input.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    let word_chars = |c: char| c.is_alphanumeric() || c == '\'' || c == '-';
    let mut choices: Vec<String> = Vec::new();
    let mut rest: &str = lower.as_str();
    loop {
        let (after_word, word) =
            nom::bytes::complete::take_while1::<_, &str, OracleError<'_>>(word_chars)
                .parse(rest)
                .ok()?;
        choices.push(word.to_string());
        rest = after_word;
        if rest.is_empty() {
            break;
        }
        // Consume separator; try longest match first to avoid partial matches.
        let sep_res: nom::IResult<&str, (), OracleError<'_>> =
            value((), alt((tag(", or "), tag(" or "), tag(", ")))).parse(rest);
        let (after_sep, ()) = sep_res.ok()?;
        rest = after_sep;
    }
    if choices.len() < 2 {
        return None;
    }
    Some(choices)
}

#[cfg(test)]
pub(super) const FATEFUL_TEMPEST: &str =
    "Council's dilemma — Starting with you, each player votes for past or present. \
     You mill a card for each past vote, then Fateful Tempest deals damage to each opponent \
     equal to the total mana value of cards milled this way. Exile the top card of your library \
     for each present vote. Until the end of your next turn, you may play the exiled cards.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::{TargetFilter, TypedFilter};

    #[test]
    fn player_vote_keeps_scoped_draw_and_optional_zero_vote_tail() {
        use crate::types::ability::{Comparator, PlayerScope};
        let def = parse_vote_block("Each player secretly votes for a player, then those votes are revealed. Each player draws a card for each vote they received. Each player who received no votes may put a permanent card from their hand onto the battlefield.", AbilityKind::Database).unwrap();
        assert!(matches!(
            *def.effect,
            Effect::Vote {
                subject: VoteSubject::Players {
                    candidates: PlayerFilter::All
                },
                visibility: VoteVisibility::Secret,
                ..
            }
        ));
        let draw = def.sub_ability.unwrap();
        assert_eq!(draw.sub_link, SubAbilityLink::SequentialSibling);
        assert_eq!(draw.player_scope, Some(PlayerFilter::All));
        assert_eq!(
            draw.effect.count_expr(),
            Some(&QuantityExpr::Ref {
                qty: QuantityRef::VotesReceived {
                    player: PlayerScope::ScopedPlayer
                }
            })
        );
        let put = draw.sub_ability.unwrap();
        assert!(put.optional);
        assert!(
            matches!(put.player_scope, Some(PlayerFilter::PlayerAttribute { attr, comparator: Comparator::EQ, value, .. })
            if matches!(*attr, QuantityRef::VotesReceived { player: PlayerScope::ScopedPlayer }) && *value == QuantityExpr::Fixed { value: 0 })
        );
    }

    #[test]
    fn player_ballots_require_vote_wording_and_a_complete_candidate_phrase() {
        for text in ["Each player chooses a player. Draw a card.", "Each player votes for a player or permanent. Draw a card.", "Each player secretly votes for another player, then those votes are revealed. Draw a card."] {
            assert!(parse_vote_block(text, AbilityKind::Spell).is_none(), "{text}");
        }
    }

    fn votes(choice_index: u32) -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::VoteCount { choice_index },
        }
    }

    fn assert_aggregate_slots<'a>(
        def: &'a AbilityDefinition,
        labels: [&str; 2],
    ) -> &'a [Box<AbilityDefinition>] {
        let Effect::Vote {
            choices,
            starting_with: ControllerRef::You,
            voter_scope: VoterScope::AllPlayers,
            tally_mode: VoteTally::PerVote,
            visibility: VoteVisibility::Open,
            subject: VoteSubject::Named,
            per_choice_effect,
        } = &*def.effect
        else {
            panic!("expected an open vote starting with you: {def:?}")
        };
        assert_eq!(choices.as_slice(), labels);
        assert!(def.player_scope.is_none() && def.sub_ability.is_none());
        assert_eq!(per_choice_effect.len(), 2);
        for (i, slot) in per_choice_effect.iter().enumerate() {
            assert!(slot.player_scope.is_none() && slot.repeat_for.is_none());
            assert_eq!(slot.effect.count_expr(), Some(&votes(i as u32)));
        }
        per_choice_effect
    }

    // SHAPE: CR 608.2c + CR 701.17c: the sum reads the whole mill result.
    #[test]
    fn fateful_tempest_keeps_each_result_reader_in_its_slot() {
        use crate::types::ability::{AggregateFunction, CardPlayMode, ObjectProperty, PlayerScope};
        let parsed = crate::parser::oracle::parse_oracle_text(
            FATEFUL_TEMPEST,
            "Fateful Tempest",
            &[],
            &["Sorcery".into()],
            &[],
        );
        let [def] = parsed.abilities.as_slice() else {
            panic!("expected one spell ability: {:?}", parsed.abilities)
        };
        let slots = assert_aggregate_slots(def, ["past", "present"]);
        assert!(matches!(
            *slots[0].effect,
            Effect::Mill {
                target: TargetFilter::Controller,
                destination: Zone::Graveyard,
                ..
            }
        ));
        let damage = slots[0].sub_ability.as_deref().expect("past damage");
        assert!(matches!(&*damage.effect, Effect::DamageEachPlayer {
            player_filter: PlayerFilter::Opponent, damage_source: None,
            amount: QuantityExpr::Ref { qty: QuantityRef::PropertyAggregate(sum) }
        } if sum.function() == AggregateFunction::Sum && sum.property() == ObjectProperty::ManaValue && matches!(sum.source(),CardTypeSetSource::TrackedSet { set: TrackedAnaphorSource::ChainSet, .. })));
        assert!(matches!(
            *slots[1].effect,
            Effect::ExileTop {
                player: TargetFilter::Controller,
                ..
            }
        ));
        let permission = slots[1].sub_ability.as_deref().expect("present permission");
        assert!(matches!(
            *permission.effect,
            Effect::CastFromZone {
                target: TargetFilter::ExiledBySource,
                mode: CardPlayMode::Play,
                without_paying_mana_cost: false,
                duration: Some(Duration::UntilEndOfNextTurnOf {
                    player: PlayerScope::Controller
                }),
                ..
            }
        ));
        for follower in [damage, permission] {
            assert!(
                follower.sub_ability.is_none()
                    && follower.repeat_for.is_none()
                    && follower.player_scope.is_none()
            );
        }
    }

    // SHAPE: CR 701.38a: the trigger owns the ballot, not a player distribution.
    #[test]
    fn lieutenants_etb_keeps_two_controller_imperatives() {
        use crate::types::{ability::PtValue, counter::CounterType, mana::ManaColor};
        let parsed = crate::parser::oracle::parse_oracle_text(
            "Council's dilemma — When this creature enters, starting with you, each player votes for strength or numbers. Put a +1/+1 counter on this creature for each strength vote and create a 1/1 white Soldier creature token for each numbers vote.",
            "Lieutenants of the Guard", &[], &["Creature".into()], &["Human".into(),"Soldier".into()]);
        let [trigger] = parsed.triggers.as_slice() else {
            panic!("expected one ETB trigger")
        };
        assert_eq!(
            trigger.mode,
            crate::types::triggers::TriggerMode::ChangesZone
        );
        assert_eq!(trigger.destination, Some(Zone::Battlefield));
        let slots = assert_aggregate_slots(
            trigger.execute.as_deref().expect("ETB body"),
            ["strength", "numbers"],
        );
        assert!(slots.iter().all(|slot| slot.sub_ability.is_none()));
        assert!(matches!(
            *slots[0].effect,
            Effect::PutCounter {
                counter_type: CounterType::Plus1Plus1,
                target: TargetFilter::SelfRef,
                ..
            }
        ));
        assert!(
            matches!(&*slots[1].effect, Effect::Token { name, types, power: PtValue::Fixed(1), toughness: PtValue::Fixed(1), colors, owner: TargetFilter::Controller, .. }
            if name == "Soldier" && types.as_slice() == ["Creature","Soldier"] && colors.as_slice() == [ManaColor::White])
        );
    }

    #[test]
    fn suffix_requires_a_dependent_tail_and_unit_imperatives() {
        // Fateful Tempest prints only ", then " and a suffix-counted exile.
        // Vary the connector and use a prefix-counted draw to check where the
        // dependent damage stops and the next outcome begins.
        let opener = "Starting with you, each player votes for past or present.";
        for connector in [", then ", " then ", ", and then "] {
            let text = format!("{opener} You mill a card for each past vote{connector}~ deals damage to each opponent equal to the total mana value of cards milled this way. Then for each present vote, draw a card.");
            let def =
                parse_vote_block(&text, AbilityKind::Spell).expect("sequence and next outcome");
            assert_eq!(chain(&per_choice(&def)[0]).len(), 2);
            assert!(matches!(*per_choice(&def)[1].effect, Effect::Draw { .. }));
        }
        // Deliberately invalid variants of Fateful Tempest and Lieutenants
        // of the Guard isolate unrelated tails, repeated labels, nonunit
        // counts and explicit subjects that the printed lines never supply.
        for body in [
            "You mill a card for each past vote, then draw a card. Draw a card for each present vote.",
            "You mill a card for each past vote. Draw a card. Draw a card for each present vote.",
            "You mill two cards for each past vote, then ~ deals damage to each opponent equal to the total mana value of cards milled this way. Draw a card for each present vote.",
            "Draw a card for each past vote and draw a card for each past vote.",
            "Draw two cards for each past vote and draw a card for each present vote.",
            "You draw a card for each past vote and draw a card for each present vote.",
            "Draw a card for each past vote and each opponent draws a card for each present vote.",
        ] {
            assert!(parse_vote_block(&format!("{opener} {body}"),AbilityKind::Spell).is_none(),"{body}");
        }
    }

    #[test]
    fn conjoined_exile_owns_permission_but_not_unconditional_draw() {
        // Fateful Tempest is the only printed top-card exile per vote. It has
        // separate sentences and ends at the permission. Combine its exile
        // with a Lieutenants of the Guard-style conjunction and append an
        // independent draw to probe both boundaries of the permission.
        let def = parse_vote_block("Starting with you, each player votes for past or present. Draw a card for each past vote and exile the top card of your library for each present vote. Until the end of your next turn, you may play the exiled cards. Draw a card.", AbilityKind::Spell).unwrap();
        let slots = per_choice(&def);
        assert!(matches!(*slots[0].effect, Effect::Draw { .. }));
        assert!(slots[0].sub_ability.is_none());
        assert!(matches!(*slots[1].effect, Effect::ExileTop { .. }));
        let permission = slots[1].sub_ability.as_deref().unwrap();
        assert!(matches!(
            *permission.effect,
            Effect::CastFromZone {
                target: TargetFilter::ExiledBySource,
                ..
            }
        ));
        assert!(permission.sub_ability.is_none());
        assert!(matches!(
            *def.sub_ability.unwrap().effect,
            Effect::Draw { .. }
        ));
    }

    #[test]
    fn messenger_jays_and_selvalas_stampede_stay_unsupported() {
        let jays = "starting with you, each player votes for feather or quill. Put a +1/+1 counter on ~ for each feather vote and draw a card for each quill vote.";
        let head = parse_vote_block(jays, AbilityKind::Spell).expect("both imperatives");
        assert_aggregate_slots(&head, ["feather", "quill"]);
        assert!(parse_vote_block(
            &format!("{jays} For each card drawn this way, discard a card."),
            AbilityKind::Spell
        )
        .is_none());
        let stampede = "Starting with you, each player votes for wild or free. Reveal cards from the top of your library until you reveal a creature card for each wild vote. Put those creature cards onto the battlefield, then shuffle the rest into your library. You may put a permanent card from your hand onto the battlefield for each free vote.";
        assert!(parse_vote_block(stampede, AbilityKind::Spell).is_none());
    }

    #[test]
    fn orchard_elemental_preserves_scaled_suffixes() {
        let def = parse_vote_block("starting with you, each player votes for sprout or harvest. Put two +1/+1 counters on ~ for each sprout vote. You gain 3 life for each harvest vote.", AbilityKind::Spell).unwrap();
        assert!(
            matches!(&*def.effect, Effect::Vote { choices, tally_mode: VoteTally::PerVote, .. } if choices.as_slice() == ["sprout","harvest"])
        );
        let slots = per_choice(&def);
        assert!(matches!(
            *slots[0].effect,
            Effect::PutCounter {
                target: TargetFilter::SelfRef,
                counter_type: crate::types::counter::CounterType::Plus1Plus1,
                ..
            }
        ));
        assert!(matches!(*slots[1].effect, Effect::GainLife { .. }));
        assert_eq!(slots[0].effect.count_expr(), Some(&votes(0).scaled_by(2)));
        assert_eq!(slots[1].effect.count_expr(), Some(&votes(1).scaled_by(3)));
        assert!(slots
            .iter()
            .all(|s| s.sub_ability.is_none() && s.player_scope.is_none()));
    }

    #[test]
    fn zndrsplts_judgment_preserves_controller_labels() {
        let def = parse_vote_block("For each player, choose friend or foe. Each friend creates a token that's a copy of a creature they control. Each foe returns a creature they control to its owner's hand.", AbilityKind::Spell).unwrap();
        assert!(
            matches!(&*def.effect, Effect::Vote { choices, voter_scope: VoterScope::ControllerLabels, .. } if choices.as_slice() == ["friend","foe"])
        );
        let slots = per_choice(&def);
        assert!(matches!(*slots[0].effect, Effect::CopyTokenOf { .. }));
        assert!(matches!(*slots[1].effect, Effect::Bounce { .. }));
        for (index, slot) in slots.iter().enumerate() {
            assert_eq!(
                slot.player_scope,
                Some(PlayerFilter::VotedFor {
                    choice_index: index as u32
                })
            );
            assert!(
                matches!(slot.effect.target_filter(), Some(TargetFilter::Typed(t)) if t.controller == Some(ControllerRef::ScopedPlayer))
            );
        }
    }

    #[test]
    fn elrond_and_felothar_keep_unsupported_instructions_in_place() {
        let elrond = parse_vote_block(r#"each player secretly votes for fellowship or aid, then those votes are revealed. For each fellowship vote, the voter chooses a creature they control. You gain control of each creature chosen this way, and they gain "This creature can't attack its owner." Then for each aid vote, put a +1/+1 counter on each creature you control."#,AbilityKind::Spell).unwrap();
        assert!(matches!(
            *per_choice(&elrond)[0].effect,
            Effect::Unimplemented { .. }
        ));
        assert!(matches!(
            *per_choice(&elrond)[1].effect,
            Effect::PutCounterAll { .. }
        ));
        let felothar = parse_vote_block("starting with you, each player votes for war or peace. For each war vote, put a +1/+1 counter on ~. For each peace vote, you draw a card and lose 1 life. ~ attacks a player who voted for war this turn each combat if able.",AbilityKind::Spell).unwrap();
        assert_eq!(chain(&per_choice(&felothar)[1]).len(), 2);
        assert!(matches!(
            *felothar.sub_ability.unwrap().effect,
            Effect::Unimplemented { .. }
        ));
    }

    #[test]
    fn parses_tivit_vote_block() {
        let text = "starting with you, each player votes for evidence or bribery. For each evidence vote, investigate. For each bribery vote, create a Treasure token.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                starting_with,
                voter_scope,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec!["evidence".to_string(), "bribery".to_string()]
                );
                assert_eq!(per_choice_effect.len(), 2);
                assert_eq!(starting_with, ControllerRef::You);
                assert_eq!(voter_scope, VoterScope::AllPlayers);
                // First per-choice = Investigate
                assert!(matches!(*per_choice_effect[0].effect, Effect::Investigate));
                // Second per-choice = Token (Treasure)
                assert!(matches!(*per_choice_effect[1].effect, Effect::Token { .. }));
                // Classic Tivit shape: per-choice sub-effects do not carry a
                // VotedFor scope (they fan out per-vote, not per-voter).
                assert!(per_choice_effect[0].player_scope.is_none());
                assert!(per_choice_effect[1].player_scope.is_none());
                assert!(per_choice_effect.iter().all(|s| s.sub_ability.is_none()));
                assert_eq!(
                    per_choice_effect[1].effect.count_expr(),
                    Some(&QuantityExpr::Fixed { value: 1 })
                );
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// Expropriate's vote block, card-name normalized.
    const EXPROPRIATE_BLOCK: &str = "Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. For each money vote, choose a permanent owned by the voter and gain control of it. Exile ~.";

    /// Every definition in `def`'s `sub_ability` chain, `def` first.
    fn chain(def: &AbilityDefinition) -> Vec<&AbilityDefinition> {
        std::iter::successors(Some(def), |d| d.sub_ability.as_deref()).collect()
    }

    fn per_choice(def: &AbilityDefinition) -> &[Box<AbilityDefinition>] {
        match &*def.effect {
            Effect::Vote {
                per_choice_effect, ..
            } => per_choice_effect,
            other => panic!("expected Vote, got {other:?}"),
        }
    }

    /// Expropriate's self-exile is unconditional. The parser attaches it after
    /// the vote, so it follows the ballot outcomes in printed order (CR 608.2c).
    #[test]
    fn vote_trailing_sentence_after_final_clause_resolves_after_the_ballot() {
        let def = parse_vote_block(EXPROPRIATE_BLOCK, AbilityKind::Spell).expect("vote parses");
        assert!(matches!(
            *per_choice(&def)[0].effect,
            Effect::ExtraTurn { .. }
        ));
        let money = chain(&per_choice(&def)[1]);
        assert!(
            matches!(*money[0].effect, Effect::ChooseFromZone { .. })
                && money
                    .iter()
                    .any(|d| matches!(*d.effect, Effect::GainControl { .. })),
            "reach-guard: the money body keeps its choose and gain control, got {money:?}"
        );
        assert!(
            !money
                .iter()
                .any(|d| matches!(*d.effect, Effect::ChangeZone { .. })),
            "the exile is not part of the money body"
        );
        let tail = def
            .sub_ability
            .as_deref()
            .expect("the exile follows the vote");
        assert!(
            matches!(
                *tail.effect,
                Effect::ChangeZone {
                    destination: Zone::Exile,
                    target: TargetFilter::SelfRef,
                    ..
                }
            ),
            "expected Exile ~, got {:?}",
            tail.effect
        );
        assert_eq!(tail.sub_link, SubAbilityLink::SequentialSibling);
    }

    /// A vote block that ends with its final per-choice clause has no tail.
    #[test]
    fn vote_without_trailing_sentence_has_no_tail() {
        let text = "starting with you, each player votes for evidence or bribery. For each evidence vote, investigate. For each bribery vote, create a Treasure token.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        let slots = per_choice(&def);
        assert_eq!(slots.len(), 2, "reach-guard: both slots parsed");
        assert!(matches!(*slots[0].effect, Effect::Investigate));
        assert!(matches!(*slots[1].effect, Effect::Token { .. }));
        assert!(def.sub_ability.is_none());
    }

    /// SYNTHETIC: no printed card has a trailing sentence while a choice has no
    /// clause; nearest printed card is Expropriate without its money clause.
    /// The post-vote tail needs every choice's clause first.
    #[test]
    fn vote_trailing_sentence_with_an_unfilled_choice_is_rejected() {
        let text = "Starting with you, each player votes for time or money. For each time vote, take an extra turn after this one. Exile ~.";
        assert!(parse_vote_block(text, AbilityKind::Spell).is_none());
        assert!(
            parse_vote_block(EXPROPRIATE_BLOCK, AbilityKind::Spell).is_some(),
            "paired positive: the same text with the money clause parses"
        );
    }

    /// In Seize the Spotlight, "those creatures" are the creatures taken for
    /// fame, so the parser keeps the untap and haste sentence with that choice.
    #[test]
    fn vote_middle_body_keeps_its_follower_sentence() {
        let def = parse_vote_block(SEIZE_THE_SPOTLIGHT, AbilityKind::Spell).expect("vote parses");
        let fame = chain(&per_choice(&def)[0]);
        assert!(matches!(*fame[0].effect, Effect::GainControl { .. }));
        assert!(
            matches!(
                fame.get(1).map(|d| &*d.effect),
                Some(Effect::SetTapState { .. })
            ),
            "the untap sentence stays in the fame body, got {fame:?}"
        );
        assert!(def.sub_ability.is_none());
    }

    /// SYNTHETIC: no printed card has a random-choose wrapper plus a tail;
    /// nearest printed card is Truth or Consequences. The tail attaches to the
    /// Vote, not to the wrapping Choose.
    #[test]
    fn vote_tail_under_random_choose_attaches_to_the_vote() {
        let text = "Each player secretly votes for ~, then those votes are \
                    revealed. You draw cards equal to the number of truth votes. \
                    Then choose an opponent at random. \
                    ~ deals 3 damage to that player for each consequences vote. \
                    Draw a card.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote parses");
        assert!(matches!(*def.effect, Effect::Choose { .. }));
        let vote = def.sub_ability.as_deref().expect("Vote under Choose");
        assert_eq!(per_choice(vote).len(), 2, "reach-guard: both slots parsed");
        let tail = vote
            .sub_ability
            .as_deref()
            .expect("the draw follows the vote");
        assert!(
            matches!(*tail.effect, Effect::Draw { .. }),
            "got {:?}",
            tail.effect
        );
        assert_eq!(tail.sub_link, SubAbilityLink::SequentialSibling);
    }

    /// CR 800.4g: Master of Ceremonies's full upkeep-trigger body — three
    /// choices, `EachOpponent` voter scope, and "for each player who chose X,
    /// you and that player each Y" per-choice clauses. This is the canonical
    /// regression test for the bug fix this module was generalized to support.
    #[test]
    fn parses_master_of_ceremonies_vote_block() {
        let text = "each opponent chooses money, friends, or secrets. For each player who chose money, you and that player each create a Treasure token. For each player who chose friends, you and that player each create a 1/1 green and white Citizen creature token. For each player who chose secrets, you and that player each draw a card.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                voter_scope,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![
                        "money".to_string(),
                        "friends".to_string(),
                        "secrets".to_string()
                    ]
                );
                assert_eq!(voter_scope, VoterScope::EachOpponent);
                assert_eq!(per_choice_effect.len(), 3);
                // Each per-choice sub-effect is wired to PlayerFilter::VotedFor
                // with its own choice index.
                assert_eq!(
                    per_choice_effect[0].player_scope,
                    Some(PlayerFilter::VotedFor { choice_index: 0 })
                );
                assert_eq!(
                    per_choice_effect[1].player_scope,
                    Some(PlayerFilter::VotedFor { choice_index: 1 })
                );
                assert_eq!(
                    per_choice_effect[2].player_scope,
                    Some(PlayerFilter::VotedFor { choice_index: 2 })
                );

                // CR 109.5: Each per-choice body has been distributed by the
                // compound-subject combinator. The top-level effect's recipient
                // is `OriginalController`; the second half is in `sub_ability`
                // with `ScopedPlayer`.
                let assert_distributed = |idx: usize, label: &str| {
                    let body = &per_choice_effect[idx];
                    let top_target = match &*body.effect {
                        Effect::Token { owner, .. } => owner.clone(),
                        Effect::Draw { target, .. } => target.clone(),
                        other => panic!("[{}] unexpected per_choice top effect {:?}", label, other),
                    };
                    assert_eq!(
                        top_target,
                        TargetFilter::OriginalController,
                        "[{}] top half must target OriginalController",
                        label
                    );
                    let sub = body
                        .sub_ability
                        .as_ref()
                        .unwrap_or_else(|| panic!("[{}] expected per_choice sub_ability", label));
                    let sub_target = match &*sub.effect {
                        Effect::Token { owner, .. } => owner.clone(),
                        Effect::Draw { target, .. } => target.clone(),
                        other => panic!("[{}] unexpected per_choice sub effect {:?}", label, other),
                    };
                    assert_eq!(
                        sub_target,
                        TargetFilter::ScopedPlayer,
                        "[{}] sub half must target ScopedPlayer",
                        label
                    );
                };
                assert!(
                    matches!(&*per_choice_effect[0].effect, Effect::Token { name, .. } if name == "Treasure")
                );
                assert!(
                    matches!(&*per_choice_effect[1].effect, Effect::Token { name, .. } if name == "Citizen")
                );
                assert!(matches!(*per_choice_effect[2].effect, Effect::Draw { .. }));
                assert!(per_choice_effect.iter().all(|slot| chain(slot).len() == 2));
                assert_distributed(0, "money");
                assert_distributed(1, "friends");
                assert_distributed(2, "secrets");
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// Two-choice variant of the "each opponent chooses ..." pattern.
    #[test]
    fn parses_each_opponent_chooses_two_options() {
        let text = "each opponent chooses left or right. For each player who chose left, you and that player each draw a card. For each player who chose right, you and that player each draw a card.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                voter_scope,
                ..
            } => {
                assert_eq!(choices, &vec!["left".to_string(), "right".to_string()]);
                assert_eq!(voter_scope, VoterScope::EachOpponent);
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// Three-choice variant of the "each opponent chooses ..." pattern.
    #[test]
    fn parses_each_opponent_chooses_three_options() {
        let text = "each opponent chooses one, two, or three. For each player who chose one, you and that player each draw a card. For each player who chose two, you and that player each draw a card. For each player who chose three, you and that player each draw a card.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                voter_scope,
                ref per_choice_effect,
                ..
            } => {
                assert_eq!(choices.len(), 3);
                assert_eq!(per_choice_effect.len(), 3);
                assert_eq!(voter_scope, VoterScope::EachOpponent);
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// Single-choice opener must be rejected — `parse_vote_block` requires
    /// at least two choices to avoid false-positives on unrelated text.
    #[test]
    fn rejects_each_opponent_with_only_one_choice() {
        let text = "each opponent chooses money. For each player who chose money, you and that player each draw a card.";
        // `split_choices` requires N>=2 — single-choice input fails the
        // detector outright.
        assert!(parse_vote_block(text, AbilityKind::Spell).is_none());
    }

    /// Regression: serialized vote effects from the previous schema
    /// (without `voter_scope`) deserialize as `VoterScope::AllPlayers`.
    /// We don't have direct access to a stale JSON blob here; instead,
    /// confirm the classic "starting with you, each player votes for ..."
    /// path produces `AllPlayers`, which is what the serde default emits.
    #[test]
    fn tivit_test_still_passes_with_default_voter_scope() {
        let text = "starting with you, each player votes for evidence or bribery. For each evidence vote, investigate. For each bribery vote, create a Treasure token.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        if let Effect::Vote { voter_scope, .. } = *def.effect {
            assert_eq!(voter_scope, VoterScope::AllPlayers);
        } else {
            panic!("expected Vote effect");
        }
    }

    /// Direct unit test for the "<player-noun> who chose <choice>, " sub-clause.
    #[test]
    fn parses_for_each_player_who_chose_money_clause() {
        let choices = vec!["money".to_string(), "friends".to_string()];
        let (rest, choice) =
            parse_who_chose_player_clause("player who chose money, do stuff", &choices)
                .expect("clause parses");
        assert_eq!(choice, "money");
        assert_eq!(rest, "do stuff");
        // Same with "opponent".
        let (rest2, choice2) =
            parse_who_chose_player_clause("opponent who chose friends, draw a card", &choices)
                .expect("clause parses");
        assert_eq!(choice2, "friends");
        assert_eq!(rest2, "draw a card");
    }

    /// Regression: existing N=3 voting card (Capital Punishment is the public
    /// reference; here we use its grammatical shape with stand-in choices).
    #[test]
    fn parses_capital_punishment_three_choice_vote() {
        let text = "starting with you, each player votes for first, second, or third. For each first vote, draw a card. For each second vote, investigate. For each third vote, create a Treasure token.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                voter_scope,
                ref per_choice_effect,
                ..
            } => {
                assert_eq!(choices.len(), 3);
                assert_eq!(per_choice_effect.len(), 3);
                assert_eq!(voter_scope, VoterScope::AllPlayers);
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    #[test]
    fn rejects_non_vote_text() {
        assert!(parse_vote_block("Draw a card.", AbilityKind::Spell).is_none());
    }

    /// CR 701.38 + CR 122.1 + CR 608.2c: Emissary Green's aggregate-tally vote.
    /// The per-choice effects reference the vote count via "a number of … equal
    /// to [twice] the number of <choice> votes" rather than the classic "For
    /// each <choice> vote, …" repetition. Each per-choice sub-effect's count
    /// slot is bound to a typed `QuantityRef::VoteCount { choice_index }` (scaled
    /// by the per-vote multiplier), and must NOT be VotedFor-scoped
    /// (controller-performed). The Vote resolver runs an aggregate-count body
    /// once; `resolve_ref` sums the full tally so `multiplier × votes` results.
    #[test]
    fn parses_emissary_green_aggregate_vote_block() {
        use crate::types::ability::{QuantityExpr, QuantityRef};
        let text = "starting with you, each player votes for profit or security. \
                    You create a number of Treasure tokens equal to twice the number of profit votes. \
                    Put a number of +1/+1 counters on each creature you control equal to the number of security votes.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                starting_with,
                voter_scope,
                ..
            } => {
                assert_eq!(choices, &vec!["profit".to_string(), "security".to_string()]);
                assert_eq!(starting_with, ControllerRef::You);
                assert_eq!(voter_scope, VoterScope::AllPlayers);
                assert_eq!(per_choice_effect.len(), 2);

                assert!(per_choice_effect
                    .iter()
                    .all(|slot| slot.player_scope.is_none() && slot.sub_ability.is_none()));
                // profit → "create Treasure tokens", count = 2 × VoteCount{0}
                // (the "twice" multiplier scales the profit tally). scaled_by(2)
                // wraps the dynamic ref in Multiply.
                match &*per_choice_effect[0].effect {
                    Effect::Token { name, count, .. } => {
                        assert_eq!(name, "Treasure");
                        assert_eq!(
                            *count,
                            QuantityExpr::Multiply {
                                factor: 2,
                                inner: Box::new(QuantityExpr::Ref {
                                    qty: QuantityRef::VoteCount { choice_index: 0 },
                                }),
                            }
                        );
                    }
                    other => panic!("expected profit → Token, got {:?}", other),
                }
                // security → "put +1/+1 counters on each creature you control",
                // count = VoteCount{1} (multiplier 1 is identity, so scaled_by
                // returns the bare ref).
                match &*per_choice_effect[1].effect {
                    Effect::PutCounterAll { count, target, .. } => {
                        assert_eq!(
                            *count,
                            QuantityExpr::Ref {
                                qty: QuantityRef::VoteCount { choice_index: 1 },
                            }
                        );
                        match target {
                            TargetFilter::Typed(tf) => {
                                assert_eq!(tf.controller, Some(ControllerRef::You));
                                assert!(
                                    tf.type_filters.iter().any(|t| matches!(
                                        t,
                                        crate::types::ability::TypeFilter::Creature
                                    )),
                                    "expected a Creature type filter, got {:?}",
                                    tf.type_filters
                                );
                            }
                            other => panic!("expected Typed creature target, got {:?}", other),
                        }
                    }
                    other => panic!("expected security → PutCounterAll, got {:?}", other),
                }

                // Controller-performed: no per-voter fan-out wiring.
                assert!(per_choice_effect[0].player_scope.is_none());
                assert!(per_choice_effect[1].player_scope.is_none());
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    #[test]
    fn parse_tally_multiplier_covers_twice_times_and_default() {
        // "twice " → 2
        let (rest, m) = parse_tally_multiplier("twice the number of profit votes").unwrap();
        assert_eq!(m, 2);
        assert_eq!(rest, "the number of profit votes");
        // "three times " → 3 (English word via parse_number)
        let (rest, m) = parse_tally_multiplier("three times the number of x votes").unwrap();
        assert_eq!(m, 3);
        assert_eq!(rest, "the number of x votes");
        // "4 times " → 4 (digit)
        let (_, m) = parse_tally_multiplier("4 times the number of x votes").unwrap();
        assert_eq!(m, 4);
        // absent → 1, consuming nothing
        let (rest, m) = parse_tally_multiplier("the number of security votes").unwrap();
        assert_eq!(m, 1);
        assert_eq!(rest, "the number of security votes");
    }

    /// CR 608.2c + CR 701.38: Documented parser gap (R5 in the
    /// implementation plan). The Master of Ceremonies vote skeleton parses
    /// correctly (see `parses_master_of_ceremonies_vote_block`), but the
    /// per-choice effect text "you and that player each create a Treasure
    /// token" is NOT yet distributed into a 2-element chain by
    /// `parse_effect_chain_with_context`.
    ///
    /// The current parser produces:
    ///   * top effect: `Effect::Unimplemented { name: "you", description: "you" }`
    ///   * sub_ability: `Effect::Draw { count: 1, target: Any }` (subject lost)
    ///
    /// The architecturally correct fix is to teach `oracle_effect` to
    /// recognize "<player-noun-A> and <player-noun-B> each Y" and emit a
    /// chain of two parallel sub-effects (one targeting `Controller`, one
    /// targeting `ScopedPlayer`/the recorded voter). That work is non-trivial
    /// new parser infrastructure (a new combinator + scoped-player wiring)
    /// and is therefore out of scope for this PR per the plan's R5 risk
    /// gate. Tracked as a follow-up.
    ///
    /// This test pins the current behavior so the gap is visible in the
    /// test suite and so any future fix updates this assertion in lockstep.
    /// CR 109.5 + CR 608.2c + CR 800.4g: "you and that player each Y" must
    /// distribute the body across two recipients. The first half is targeted
    /// at `OriginalController` (the printed ability controller); the second
    /// half is targeted at `ScopedPlayer` (the iterated voter from
    /// `PlayerFilter::VotedFor`). Halves chain via `sub_ability`.
    ///
    /// This was originally a documented gap test that pinned `Unimplemented`;
    /// it is now the positive regression for the R5 distribution combinator.
    #[test]
    fn parser_distributes_you_and_that_player_each_draw() {
        let parsed = parse_effect_chain_with_context(
            "you and that player each draw a card",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        match *parsed.effect {
            Effect::Draw { ref target, .. } => {
                assert_eq!(*target, TargetFilter::OriginalController);
            }
            other => panic!(
                "expected Draw {{ target: OriginalController }} for first half, got {:?}",
                other
            ),
        }
        let sub = parsed
            .sub_ability
            .expect("expected second-half sub_ability");
        match *sub.effect {
            Effect::Draw { ref target, .. } => {
                assert_eq!(*target, TargetFilter::ScopedPlayer);
            }
            other => panic!(
                "expected Draw {{ target: ScopedPlayer }} for second half, got {:?}",
                other
            ),
        }
    }

    /// "you and that player each create a Treasure token" — the canonical
    /// Master of Ceremonies "money" reward. Each half is `Effect::Token`
    /// with its `owner` field rewritten.
    #[test]
    fn parser_distributes_you_and_that_player_each_create_token() {
        let parsed = parse_effect_chain_with_context(
            "you and that player each create a Treasure token",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        match *parsed.effect {
            Effect::Token { ref owner, .. } => {
                assert_eq!(*owner, TargetFilter::OriginalController);
            }
            other => panic!("expected Token for first half, got {:?}", other),
        }
        let sub = parsed
            .sub_ability
            .expect("expected second-half sub_ability");
        match *sub.effect {
            Effect::Token { ref owner, .. } => {
                assert_eq!(*owner, TargetFilter::ScopedPlayer);
            }
            other => panic!("expected Token for second half, got {:?}", other),
        }
    }

    /// The coordinated set `AnyOf[Controller, TargetPlayer]` behind a
    /// `TargetOnly { opponent }` head — the declared player target.
    fn assert_targeted_coordinated_body(parsed: &AbilityDefinition) -> &AbilityDefinition {
        assert_eq!(
            *parsed.effect,
            Effect::TargetOnly {
                target: TargetFilter::Typed(
                    TypedFilter::default().controller(ControllerRef::Opponent)
                ),
            },
            "the head declares the targeted opponent"
        );
        let body = parsed.sub_ability.as_deref().expect("the coordinated body");
        assert_eq!(
            body.player_scope,
            Some(PlayerFilter::AnyOf {
                filters: vec![PlayerFilter::Controller, PlayerFilter::TargetPlayer],
            }),
            "exactly the caster and the targeted opponent act"
        );
        assert!(body.sub_ability.is_none(), "one body link, not two halves");
        body
    }

    /// "you and target opponent each create a Treasure token" — the chosen
    /// opponent is a real player target (the `TargetOnly` head), and one token
    /// effect is created per seat, owned by the seat (CR 111.2).
    #[test]
    fn parser_distributes_you_and_target_opponent_each_create_token() {
        let parsed = parse_effect_chain_with_context(
            "you and target opponent each create a Treasure token",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        let body = assert_targeted_coordinated_body(&parsed);
        match &*body.effect {
            Effect::Token { owner, .. } => assert_eq!(*owner, TargetFilter::ScopedPlayer),
            other => panic!("expected the body to create a Token, got {other:?}"),
        }
    }

    /// Fall of the First Civilization chapter I: "you and target opponent each
    /// draw two cards" — the opponent keeps a real opponent-scoped target slot
    /// (the `TargetOnly` head), and each seat draws two for itself.
    #[test]
    fn parser_distributes_you_and_target_opponent_each_draw_two() {
        let parsed = parse_effect_chain_with_context(
            "you and target opponent each draw two cards",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        let body = assert_targeted_coordinated_body(&parsed);
        assert_eq!(
            *body.effect,
            Effect::Draw {
                target: TargetFilter::ScopedPlayer,
                count: QuantityExpr::Fixed { value: 2 },
            }
        );
    }

    /// Full-line typed-token body (Citizen reward path): "1/1 green and white
    /// Citizen creature token" must round-trip through the body parser and
    /// retain its full type description on both halves.
    #[test]
    fn parser_distributes_you_and_that_player_each_chain_with_typed_token() {
        let parsed = parse_effect_chain_with_context(
            "you and that player each create a 1/1 green and white Citizen creature token",
            AbilityKind::Spell,
            &mut ParseContext::default(),
        );
        match *parsed.effect {
            Effect::Token {
                ref owner,
                ref types,
                ..
            } => {
                assert_eq!(*owner, TargetFilter::OriginalController);
                assert!(
                    types.iter().any(|t| t.eq_ignore_ascii_case("citizen")),
                    "expected types to include Citizen, got {:?}",
                    types
                );
            }
            other => panic!("expected Token for first half, got {:?}", other),
        }
        let sub = parsed
            .sub_ability
            .expect("expected second-half sub_ability");
        match *sub.effect {
            Effect::Token {
                ref owner,
                ref types,
                ..
            } => {
                assert_eq!(*owner, TargetFilter::ScopedPlayer);
                assert!(
                    types.iter().any(|t| t.eq_ignore_ascii_case("citizen")),
                    "expected sub types to include Citizen, got {:?}",
                    types
                );
            }
            other => panic!("expected Token for second half, got {:?}", other),
        }
    }

    // --- Battlebond friend-or-foe (Pir's Whim class) ---

    /// Pir's Whim is the canonical friend-or-foe spell (no explicit CR
    /// section; CR 101.4 APNAP + CR 608.2 resolution apply). The opener
    /// `"For each player, choose friend or foe."` emits a Vote with
    /// `voter_scope = ControllerLabels`; the two `"Each <choice> <effect>."`
    /// clauses emit per-choice sub-effects with `player_scope = VotedFor`.
    #[test]
    fn parses_pirs_whim_friend_or_foe_block() {
        let text = "For each player, choose friend or foe. \
                    Each friend searches their library for a land card, puts it onto \
                    the battlefield tapped, then shuffles. \
                    Each foe sacrifices an artifact or enchantment of their choice.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                voter_scope,
                ..
            } => {
                assert_eq!(choices, &vec!["friend".to_string(), "foe".to_string()]);
                assert_eq!(voter_scope, VoterScope::ControllerLabels);
                assert_eq!(per_choice_effect.len(), 2);
                assert_eq!(
                    per_choice_effect[0].player_scope,
                    Some(PlayerFilter::VotedFor { choice_index: 0 })
                );
                assert_eq!(
                    per_choice_effect[1].player_scope,
                    Some(PlayerFilter::VotedFor { choice_index: 1 })
                );
                // friend body parses to SearchLibrary chain
                assert!(
                    matches!(*per_choice_effect[0].effect, Effect::SearchLibrary { .. }),
                    "expected friend body to be SearchLibrary, got {:?}",
                    per_choice_effect[0].effect
                );
                // foe body parses to Sacrifice
                assert!(
                    matches!(*per_choice_effect[1].effect, Effect::Sacrifice { .. }),
                    "expected foe body to be Sacrifice, got {:?}",
                    per_choice_effect[1].effect
                );
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// The CR-ordering invariant — `choices[0]` must be `"friend"` so
    /// per-class fan-out runs friends before foes (Pir's Whim 2018-06-08
    /// ruling: "Friends perform their specified actions before foes."). All
    /// five Battlebond cards print the friend clause first.
    #[test]
    fn pirs_whim_emits_friend_before_foe_in_choices() {
        let text = "For each player, choose friend or foe. \
                    Each friend draws a card. Each foe loses 1 life.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote { ref choices, .. } => {
                assert_eq!(choices[0], "friend");
                assert_eq!(choices[1], "foe");
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// The bare `Each <choice>` per-class shape must not false-match
    /// intra-body `each` (e.g., "puts a +1/+1 counter on each creature they
    /// control" — Regna's Sanction friend body). The split discriminator
    /// requires the token after `each ` to be a known class label.
    #[test]
    fn regnas_sanction_friend_body_keeps_distributive_each_intact() {
        let text = "For each player, choose friend or foe. \
                    Each friend puts a +1/+1 counter on each creature they control. \
                    Each foe taps a creature.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                ..
            } => {
                assert_eq!(choices, &vec!["friend".to_string(), "foe".to_string()]);
                // Friend body should NOT be split at "each creature" — the full
                // body parses as PutCounterAll (distributive over creatures).
                assert!(
                    matches!(*per_choice_effect[0].effect, Effect::PutCounterAll { .. }),
                    "friend body must keep distributive 'each creature' intact, \
                     got {:?}",
                    per_choice_effect[0].effect
                );
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// CR 608.2c: a fan-out per-choice body runs once per player who chose its
    /// option, so its "they" names that player (`ScopedPlayer`). Regna's
    /// Sanction, verbatim: both bodies' "creature(s) they control" bind to the
    /// iterated player. A classic per-ballot body ("For each <choice> vote, …")
    /// does not fan out over voters and is not seeded.
    #[test]
    fn fan_out_vote_bodies_bind_they_to_the_iterated_player() {
        let text = "For each player, choose friend or foe. Each friend puts a +1/+1 counter on each creature they control. Each foe chooses one untapped creature they control, then taps the rest.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        let Effect::Vote {
            ref per_choice_effect,
            ..
        } = *def.effect
        else {
            panic!("expected Vote, got {:?}", def.effect);
        };
        let Effect::PutCounterAll {
            target: TargetFilter::Typed(ref friend),
            ..
        } = *per_choice_effect[0].effect
        else {
            panic!(
                "expected the friend body's PutCounterAll, got {:?}",
                per_choice_effect[0].effect
            );
        };
        let Effect::TargetOnly {
            target: TargetFilter::Typed(ref foe),
        } = *per_choice_effect[1].effect
        else {
            panic!(
                "expected the foe body's chosen-creature TargetOnly, got {:?}",
                per_choice_effect[1].effect
            );
        };
        assert_eq!(friend.controller, Some(ControllerRef::ScopedPlayer));
        assert_eq!(foe.controller, Some(ControllerRef::ScopedPlayer));

        let classic = "starting with you, each player votes for grace or guilt. For each grace vote, put a +1/+1 counter on each creature they control. For each guilt vote, investigate.";
        let def = parse_vote_block(classic, AbilityKind::Spell).expect("vote block parses");
        let Effect::Vote {
            ref per_choice_effect,
            ..
        } = *def.effect
        else {
            panic!("expected Vote, got {:?}", def.effect);
        };
        assert!(per_choice_effect[0].player_scope.is_none());
        let Effect::PutCounterAll {
            target: TargetFilter::Typed(ref grace),
            ..
        } = *per_choice_effect[0].effect
        else {
            panic!(
                "reach-guard: expected the grace body's PutCounterAll, got {:?}",
                per_choice_effect[0].effect
            );
        };
        assert!(
            grace.controller.is_some(),
            "reach-guard: the classic body's \"they control\" must bind a controller, got {grace:?}"
        );
        assert_ne!(grace.controller, Some(ControllerRef::ScopedPlayer));
    }

    /// Seize the Spotlight's Oracle text, verbatim.
    const SEIZE_THE_SPOTLIGHT: &str = "Each opponent chooses fame or fortune. For each player who chose fame, gain control of a creature that player controls until end of turn. Untap those creatures and they gain haste until end of turn. For each player who chose fortune, you draw a card and create a Treasure token.";

    /// The fame body of a Seize-shaped vote: its `player_scope`, its head, and
    /// the node after the head ("Untap those creatures").
    fn fame_body(text: &str) -> AbilityDefinition {
        let def = parse_vote_block(text, AbilityKind::Spell).expect("vote block parses");
        let Effect::Vote {
            mut per_choice_effect,
            ..
        } = *def.effect
        else {
            panic!("expected Vote, got {:?}", def.effect);
        };
        let fame = per_choice_effect.swap_remove(0);
        assert_eq!(
            fame.player_scope,
            Some(PlayerFilter::VotedFor { choice_index: 0 }),
            "reach-guard: the fame body fans out over the players who chose it"
        );
        let untap = fame
            .sub_ability
            .as_deref()
            .expect("reach-guard: the fame body continues past its head");
        assert!(
            matches!(
                *untap.effect,
                Effect::SetTapState {
                    target: TargetFilter::TrackedSet { .. },
                    ..
                }
            ),
            "reach-guard: \"Untap those creatures\" acts on the tracked set, got {:?}",
            untap.effect
        );
        *fame
    }

    /// CR 608.2c + CR 611.2c: in a fan-out body, "they" right after "Untap those
    /// creatures" is the affected object of the haste grant, so it names those
    /// creatures (`ParentTarget`), not the iterated player.
    #[test]
    fn fan_out_continuous_grant_they_keeps_its_object_antecedent() {
        let fame = fame_body(SEIZE_THE_SPOTLIGHT);
        let Effect::GainControl {
            target: TargetFilter::Typed(ref stolen),
        } = *fame.effect
        else {
            panic!("reach-guard: expected GainControl, got {:?}", fame.effect);
        };
        assert_eq!(
            stolen.controller,
            Some(ControllerRef::ScopedPlayer),
            "reach-guard: the per-choice seed reached the body"
        );
        let grant = fame
            .sub_ability
            .as_deref()
            .and_then(|untap| untap.sub_ability.as_deref())
            .expect("the haste grant follows the untap");
        let Effect::GenericEffect {
            ref static_abilities,
            ..
        } = *grant.effect
        else {
            panic!("expected the haste GenericEffect, got {:?}", grant.effect);
        };
        let haste = &static_abilities[0];
        assert!(haste
            .modifications
            .contains(&ContinuousModification::AddKeyword {
                keyword: Keyword::Haste
            }));
        assert_ne!(haste.affected, Some(TargetFilter::ScopedPlayer));
        assert_eq!(haste.affected, Some(TargetFilter::ParentTarget));
    }

    /// CR 608.2c: under the same seed and right after the same object-set clause,
    /// a "they" that acts as a player still names the iterated player.
    #[test]
    fn fan_out_player_action_they_after_an_object_set_names_the_player() {
        let fame = fame_body(
            "Each opponent chooses fame or fortune. For each player who chose fame, gain control of a creature that player controls until end of turn. Untap those creatures, then they draw a card. For each player who chose fortune, you create a Treasure token.",
        );
        let draw = fame
            .sub_ability
            .as_deref()
            .and_then(|untap| untap.sub_ability.as_deref())
            .expect("reach-guard: the draw follows the untap");
        assert!(
            draw.sub_ability.is_none(),
            "reach-guard: the draw ends the body"
        );
        let Effect::Draw { ref target, .. } = *draw.effect else {
            panic!("reach-guard: expected Draw, got {:?}", draw.effect);
        };
        assert_eq!(*target, TargetFilter::ScopedPlayer);
    }

    /// Rejects single-class openers — every friend-or-foe card prints two
    /// classes. A single-choice opener like `"For each player, choose
    /// friend."` is malformed and must fail (matches the existing
    /// single-choice rejection for classic votes).
    #[test]
    fn rejects_single_class_friend_or_foe_opener() {
        let text = "For each player, choose friend. Each friend draws a card.";
        assert!(parse_vote_block(text, AbilityKind::Spell).is_none());
    }

    /// CR 701.38d + issue #821: Expropriate — the money clause's "choose a
    /// permanent owned by the voter" must parse to `ChooseFromZone` with
    /// `zone_owner: ScopedPlayer` (interactive choice seam) and a sub_ability
    /// of `GainControl`. The chain splitter splits on " and gain control of
    /// it" producing two clauses that get linked via sub_ability.
    #[test]
    fn parses_expropriate_money_clause_with_voter_ownership() {
        use crate::types::ability::{ControllerRef, ZoneOwner};
        use crate::types::zones::Zone;
        let text = "starting with you, each player votes for time or money. \
                    For each time vote, take an extra turn after this one. \
                    For each money vote, choose a permanent owned by the voter \
                    and gain control of it.";
        let def =
            parse_vote_block(text, AbilityKind::Spell).expect("Expropriate vote block must parse");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                starting_with,
                voter_scope,
                ..
            } => {
                assert_eq!(choices, &vec!["time".to_string(), "money".to_string()]);
                assert_eq!(starting_with, ControllerRef::You);
                assert_eq!(voter_scope, VoterScope::AllPlayers);
                assert_eq!(per_choice_effect.len(), 2);
                // time → ExtraTurn
                assert!(
                    matches!(*per_choice_effect[0].effect, Effect::ExtraTurn { .. }),
                    "expected time → ExtraTurn, got {:?}",
                    per_choice_effect[0].effect
                );
                // money → ChooseFromZone { Battlefield, ScopedPlayer }
                let money_effect = &per_choice_effect[1];
                // The per-choice sub-effect should NOT have player_scope
                // (it uses per-ballot iteration, not per-voter fan-out).
                assert!(
                    money_effect.player_scope.is_none(),
                    "money clause must not carry player_scope (uses per-ballot iteration)"
                );
                // Verify the money clause produces ChooseFromZone with
                // zone_owner = ScopedPlayer (voter identity).
                match *money_effect.effect {
                    Effect::ChooseFromZone {
                        ref zone,
                        zone_owner,
                        ..
                    } => {
                        assert_eq!(
                            *zone,
                            Zone::Battlefield,
                            "money clause must choose from Battlefield, got {:?}",
                            zone
                        );
                        assert_eq!(
                            zone_owner,
                            ZoneOwner::ScopedPlayer,
                            "money clause zone_owner must be ScopedPlayer (voter)"
                        );
                    }
                    ref other => panic!("expected money → ChooseFromZone, got {:?}", other),
                }
                // Verify GainControl is present in the sub_ability chain.
                fn chain_contains_gain_control(
                    def: &crate::types::ability::AbilityDefinition,
                ) -> bool {
                    if matches!(*def.effect, Effect::GainControl { .. }) {
                        return true;
                    }
                    if let Some(ref sub) = def.sub_ability {
                        return chain_contains_gain_control(sub);
                    }
                    false
                }
                assert!(
                    chain_contains_gain_control(money_effect),
                    "money clause must contain GainControl in its sub_ability chain, got {:?}",
                    money_effect
                );
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    // --- Will-of-the-council threshold votes (CR 701.38a; strict-majority/tie
    //     outcome is card-defined, not a CR subrule) ---

    /// CR 701.38a: Binary Will-of-the-council vote (Plea for Power shape). Both
    /// outcomes are printed; the second clause carries "...or the vote is
    /// tied", making it the `tie_breaker_index`. Exactly one effect resolves.
    #[test]
    fn parses_plea_for_power_threshold_vote() {
        let text = "Starting with you, each player votes for time or knowledge. \
                    If time gets more votes, take an extra turn after this one. \
                    If knowledge gets more votes or the vote is tied, draw three cards.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("threshold vote parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                tally_mode,
                ..
            } => {
                assert_eq!(choices, &vec!["time".to_string(), "knowledge".to_string()]);
                assert_eq!(
                    tally_mode,
                    VoteTally::TopVotes {
                        tie: TieResolution::Breaker(1)
                    }
                );
                assert!(matches!(
                    *per_choice_effect[0].effect,
                    Effect::ExtraTurn { .. }
                ));
                assert!(matches!(*per_choice_effect[1].effect, Effect::Draw { .. }));
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// CR 701.38a + CR 101.3: Single-conditional Will-of-the-council vote
    /// (Trial of a Time Lord IV shape). Only the winning outcome is printed;
    /// the unlisted choice resolves to `Effect::NoOp` and the tie-breaker
    /// points at it ("If guilty gets more votes, X" — innocent / tied does
    /// nothing).
    #[test]
    fn parses_single_conditional_threshold_vote_with_noop_default() {
        let text = "Starting with you, each player votes for innocent or guilty. \
                    If guilty gets more votes, the owner of each card exiled with ~ \
                    puts that card on the bottom of their library.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("threshold vote parses");
        match *def.effect {
            Effect::Vote {
                ref choices,
                ref per_choice_effect,
                tally_mode,
                ..
            } => {
                assert_eq!(choices, &vec!["innocent".to_string(), "guilty".to_string()]);
                // innocent (index 0) is unlisted → NoOp and the tie-breaker.
                assert_eq!(
                    tally_mode,
                    VoteTally::TopVotes {
                        tie: TieResolution::Breaker(0)
                    }
                );
                assert!(matches!(*per_choice_effect[0].effect, Effect::NoOp));
                // guilty (index 1) reaches the source-linked exile owner path.
                assert_eq!(
                    per_choice_effect[1].player_scope,
                    Some(PlayerFilter::OwnersOfCardsExiledBySource)
                );
                assert!(matches!(
                    *per_choice_effect[1].effect,
                    Effect::PutAtLibraryPosition { .. }
                ));
            }
            other => panic!("expected Vote, got {:?}", other),
        }
    }

    /// CR 701.38a + CR 406.2 + CR 610.3: End-to-end regression for Trial of a
    /// Time Lord IV. Drives the FULL chapter-IV Oracle text (post self-ref
    /// normalization to `~`) through `parse_vote_block` and asserts the
    /// owner-of-exiled clause is genuinely reachable — the bottom-of-library
    /// move targets `ExiledBySource` (the source-linked exile pool), not the
    /// `ParentTarget` anaphor it parses to before the `rewrite_player_scope_refs`
    /// rebind. This is the assertion that fails if the vote-threshold grammar
    /// regresses and the card falls back to `Effect::Unimplemented`.
    #[test]
    fn trial_of_a_time_lord_iv_reaches_owner_of_exiled_clause() {
        use crate::types::ability::{LibraryPosition, TargetFilter};
        let text = "Starting with you, each player votes for innocent or guilty. \
                    If guilty gets more votes, the owner of each card exiled with ~ \
                    puts that card on the bottom of their library.";
        let def = parse_vote_block(text, AbilityKind::Spell)
            .expect("Trial of a Time Lord IV must parse as a threshold vote");
        let Effect::Vote {
            ref per_choice_effect,
            ..
        } = *def.effect
        else {
            panic!("expected Vote, got {:?}", def.effect);
        };
        // The "guilty" outcome must lower to the source-linked exile cleanup —
        // NOT remain Unimplemented and NOT target the trigger source.
        match &*per_choice_effect[1].effect {
            Effect::PutAtLibraryPosition {
                target,
                position: LibraryPosition::Bottom,
                ..
            } => {
                assert!(
                    matches!(target, TargetFilter::ExiledBySource),
                    "owner-of-exiled clause must move the exiled cards (ExiledBySource), got {target:?}"
                );
            }
            other => {
                panic!("guilty outcome must reach PutAtLibraryPosition(Bottom), got {other:?}")
            }
        }
        assert_eq!(
            per_choice_effect[1].player_scope,
            Some(PlayerFilter::OwnersOfCardsExiledBySource),
            "guilty outcome must carry the OwnersOfCardsExiledBySource scope"
        );
    }

    /// A two-clause body where both choices have effects but neither carries
    /// the "...or the vote is tied" qualifier is ambiguous about ties and must
    /// be rejected (fall through to the per-vote parser) rather than silently
    /// guessing a tie-breaker.
    #[test]
    fn rejects_threshold_body_without_tie_clause_when_all_choices_listed() {
        let text = "Starting with you, each player votes for time or knowledge. \
                    If time gets more votes, draw a card. \
                    If knowledge gets more votes, investigate.";
        // No tie clause and no unlisted no-op choice → ambiguous → None.
        assert!(parse_threshold_vote_clauses(
            "If time gets more votes, draw a card. If knowledge gets more votes, investigate.",
            &["time".to_string(), "knowledge".to_string()],
            AbilityKind::Spell,
            ControllerRef::You,
            VoterScope::AllPlayers,
            VoteVisibility::Open,
        )
        .is_none());
        // The full block falls through to the per-vote parser, which also
        // rejects (these are not "For each ... vote" clauses), so the whole
        // detector returns None.
        assert!(parse_vote_block(text, AbilityKind::Spell).is_none());
    }

    /// CR 701.38 secret ballot (Truth or Consequences): the secret opener parses
    /// to a `VoteVisibility::Secret` vote. This uses the REAL card-name-normalized
    /// text — the choices "truth or consequences" ARE the card name and are
    /// replaced by `~`, so the choices are recovered from the body's vote-count
    /// references. The draw (aggregate over truth votes) and the random-opponent
    /// damage (suffix aggregate over consequences votes) both bind to typed
    /// `VoteCount` quantities.
    #[test]
    fn parses_truth_or_consequences_secret_block() {
        // Card-name normalization has collapsed "truth or consequences" (opener)
        // and the "Truth or Consequences deals" clause to `~`; "truth"/"consequences"
        // in the tally clauses survive because they are not the full card name.
        let text = "Each player secretly votes for ~, then those votes are \
                    revealed. You draw cards equal to the number of truth votes. \
                    Then choose an opponent at random. \
                    ~ deals 3 damage to that player for each consequences vote.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("secret vote parses");
        // The random "choose an opponent" setup wraps the Vote in an
        // Effect::Choose; the Vote itself carries the secret visibility.
        assert!(matches!(
            *def.effect,
            Effect::Choose {
                choice_type: ChoiceType::Opponent { .. },
                selection: crate::types::ability::TargetSelectionMode::Random,
                persist: true,
                ..
            }
        ));
        let ballot = def
            .sub_ability
            .as_deref()
            .expect("vote under random choice");
        let slots = per_choice(ballot);
        assert_eq!(slots[0].effect.count_expr(), Some(&votes(0)));
        assert_eq!(slots[1].effect.count_expr(), Some(&votes(1).scaled_by(3)));
        assert!(matches!(
            *slots[1].effect,
            Effect::DealDamage {
                target: TargetFilter::SourceChosenPlayer,
                ..
            }
        ));
        let vote = &*ballot.effect;
        match vote {
            Effect::Vote {
                choices,
                visibility,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec!["truth".to_string(), "consequences".to_string()]
                );
                assert_eq!(*visibility, VoteVisibility::Secret);
            }
            other => panic!("expected secret Vote, got {other:?}"),
        }
    }

    /// Secret-opener unit: "each player secretly votes for" parses to a
    /// `VoteVisibility::Secret` opener whose choice list ends at the reveal
    /// marker (no period precedes "then those votes are revealed").
    #[test]
    fn secret_opener_parses_secret_visibility() {
        let opener = parse_each_player_votes_clause(
            "each player secretly votes for truth or consequences, then those votes are revealed. \
             You draw cards.",
        )
        .expect("secret opener parses");
        assert_eq!(opener.voting, Some(VoteVisibility::Secret));
        assert_eq!(opener.choice_text, "truth or consequences");
        assert_eq!(opener.voter_scope, VoterScope::AllPlayers);
        assert_eq!(opener.rest, "You draw cards.");
    }

    /// Suffix-aggregate building block (general, no setup): "<effect> for each
    /// <choice> vote" binds the effect's count slot to `VoteCount{idx}` scaled by
    /// the per-unit magnitude (1 here) with no hoisted Choose.
    #[test]
    fn suffix_aggregate_clause_no_setup_binds_vote_count() {
        let choices = vec!["profit".to_string(), "loss".to_string()];
        let (rest, idx, def, setup) = parse_vote_for_each_suffix_clause(
            "create a Treasure token for each profit vote",
            &choices,
            AbilityKind::Spell,
        )
        .expect("suffix aggregate parses");
        let def = def.value;
        assert_eq!(idx, 0);
        assert_eq!(rest, "");
        assert!(setup.is_none());
        match &*def.effect {
            Effect::Token { name, count, .. } => {
                assert_eq!(name, "Treasure");
                assert_eq!(
                    *count,
                    QuantityExpr::Ref {
                        qty: QuantityRef::VoteCount { choice_index: 0 },
                    }
                );
            }
            other => panic!("expected Token, got {:?}", other),
        }
    }

    /// Suffix-aggregate with a random-opponent setup: the setup `ChoiceType` is
    /// surfaced for hoisting and the "that player" anaphor is retargeted to
    /// `SourceChosenPlayer`, with the per-unit damage (3) scaling `VoteCount{1}`.
    #[test]
    fn suffix_aggregate_clause_with_random_opponent_setup_retargets() {
        let choices = vec!["truth".to_string(), "consequences".to_string()];
        let (rest, idx, def, setup) = parse_vote_for_each_suffix_clause(
            "Then choose an opponent at random. ~ deals 3 damage to that player for each consequences vote.",
            &choices,
            AbilityKind::Spell,
        )
        .expect("suffix aggregate with setup parses");
        let def = def.value;
        assert_eq!(idx, 1);
        assert_eq!(rest, "");
        assert!(matches!(
            setup,
            Some(ChoiceType::Opponent {
                restriction: None,
                ..
            })
        ));
        match &*def.effect {
            Effect::DealDamage { amount, target, .. } => {
                assert_eq!(
                    *amount,
                    QuantityExpr::Multiply {
                        factor: 3,
                        inner: Box::new(QuantityExpr::Ref {
                            qty: QuantityRef::VoteCount { choice_index: 1 },
                        }),
                    }
                );
                assert_eq!(*target, TargetFilter::SourceChosenPlayer);
            }
            other => panic!("expected DealDamage, got {:?}", other),
        }
    }

    /// WS-A — Council Guardian: "vote for blue/black/red/green; this creature
    /// gains protection from each color with the most votes or tied for most
    /// votes." Parses to a `TopVotes { AllTied }` named vote whose per-choice
    /// effects each grant protection from the matching color. CR 611.2a: the
    /// grant has no stated duration, so it lasts until the end of the game
    /// (`Duration::Permanent`) — the regression guard against the EOT default.
    #[test]
    fn parses_council_guardian_all_tied_block() {
        use crate::types::keywords::ProtectionTarget;
        use crate::types::mana::ManaColor;
        let text = "starting with you, each player votes for blue, black, red, or green. \
                    This creature gains protection from each color with the most votes or \
                    tied for most votes.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("all-tied vote parses");
        match &*def.effect {
            Effect::Vote {
                choices,
                per_choice_effect,
                tally_mode,
                subject,
                ..
            } => {
                assert_eq!(
                    choices,
                    &vec![
                        "blue".to_string(),
                        "black".to_string(),
                        "red".to_string(),
                        "green".to_string()
                    ]
                );
                assert_eq!(
                    *tally_mode,
                    VoteTally::TopVotes {
                        tie: TieResolution::AllTied
                    }
                );
                assert_eq!(*subject, VoteSubject::Named);
                assert_eq!(per_choice_effect.len(), 4);
                let expected = [
                    ManaColor::Blue,
                    ManaColor::Black,
                    ManaColor::Red,
                    ManaColor::Green,
                ];
                for (i, color) in expected.iter().enumerate() {
                    match &*per_choice_effect[i].effect {
                        Effect::GenericEffect {
                            static_abilities,
                            duration,
                            ..
                        } => {
                            // CR 611.2a regression guard: indefinite, not EOT.
                            assert_eq!(duration, &Some(Duration::Permanent));
                            assert!(matches!(
                                &static_abilities[0].modifications[0],
                                ContinuousModification::AddKeyword {
                                    keyword: Keyword::Protection(ProtectionTarget::Color(c))
                                } if c == color
                            ));
                        }
                        other => panic!("expected protection grant, got {other:?}"),
                    }
                }
            }
            other => panic!("expected Vote, got {other:?}"),
        }
    }

    /// WS-B — Capital Punishment: "vote for death or taxes. Each opponent
    /// sacrifices a creature ... for each death vote and discards a card for
    /// each taxes vote." The conjoined dual-suffix clause fills BOTH per-choice
    /// slots with the shared `Each opponent` subject distributed, each bound to
    /// its own `VoteCount`. `tally_mode` stays `PerVote`.
    #[test]
    fn parses_capital_punishment_dual_suffix() {
        let text = "Starting with you, each player votes for death or taxes. \
                    Each opponent sacrifices a creature of their choice for each death vote \
                    and discards a card for each taxes vote.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("dual-suffix vote parses");
        match &*def.effect {
            Effect::Vote {
                choices,
                per_choice_effect,
                tally_mode,
                ..
            } => {
                assert_eq!(choices, &vec!["death".to_string(), "taxes".to_string()]);
                assert_eq!(*tally_mode, VoteTally::PerVote);
                assert_eq!(per_choice_effect.len(), 2);
                // death (idx 0): Sacrifice, count VoteCount{0}, scoped to opponents.
                assert_eq!(
                    per_choice_effect[0].player_scope,
                    Some(PlayerFilter::Opponent),
                    "death conjunct must inherit the 'Each opponent' subject"
                );
                assert!(matches!(
                    &*per_choice_effect[0].effect,
                    Effect::Sacrifice { .. }
                ));
                assert_eq!(
                    per_choice_effect[0].effect.count_expr(),
                    Some(&QuantityExpr::Ref {
                        qty: QuantityRef::VoteCount { choice_index: 0 }
                    }),
                    "death sacrifice count must be VoteCount{{death}}, not Fixed{{1}}"
                );
                assert!(matches!(
                    *per_choice_effect[1].effect,
                    Effect::Discard { .. }
                ));
                assert!(per_choice_effect
                    .iter()
                    .all(|slot| slot.sub_ability.is_none()));
                // taxes (idx 1): Discard, count VoteCount{1}, scoped to opponents.
                assert_eq!(
                    per_choice_effect[1].player_scope,
                    Some(PlayerFilter::Opponent),
                    "taxes conjunct must inherit the 'Each opponent' subject"
                );
                assert_eq!(
                    per_choice_effect[1].effect.count_expr(),
                    Some(&QuantityExpr::Ref {
                        qty: QuantityRef::VoteCount { choice_index: 1 }
                    })
                );
            }
            other => panic!("expected Vote, got {other:?}"),
        }
    }

    /// WS-B building block — the conjoined-suffix helper is not Capital
    /// Punishment-specific: a synthetic dual-suffix dilemma over different
    /// effects/choices fills both slots.
    #[test]
    fn conjoined_suffix_is_general_building_block() {
        let text = "Starting with you, each player votes for a or b. \
                    Each player draws a card for each a vote and gains 1 life for each b vote.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("synthetic dual-suffix parses");
        match &*def.effect {
            Effect::Vote {
                per_choice_effect, ..
            } => {
                assert_eq!(per_choice_effect.len(), 2);
                assert_eq!(
                    per_choice_effect[0].effect.count_expr(),
                    Some(&QuantityExpr::Ref {
                        qty: QuantityRef::VoteCount { choice_index: 0 }
                    })
                );
            }
            other => panic!("expected Vote, got {other:?}"),
        }
    }

    /// WS-C — Council's Judgment: object-pool vote. "Each player votes for a
    /// nonland permanent you don't control. Exile each permanent with the most
    /// votes or tied for most votes." Parses to a `TopVotes { AllTied }` object
    /// vote whose `subject` carries the candidate filter and a single-target
    /// exile `outcome_template`; `choices`/`per_choice_effect` are empty.
    #[test]
    fn parses_councils_judgment_object_vote() {
        let text = "Starting with you, each player votes for a nonland permanent you don't \
                    control. Exile each permanent with the most votes or tied for most votes.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("object vote parses");
        match &*def.effect {
            Effect::Vote {
                choices,
                per_choice_effect,
                tally_mode,
                subject,
                ..
            } => {
                assert!(choices.is_empty());
                assert!(per_choice_effect.is_empty());
                assert_eq!(
                    *tally_mode,
                    VoteTally::TopVotes {
                        tie: TieResolution::AllTied
                    }
                );
                match subject {
                    VoteSubject::Objects {
                        outcome_template, ..
                    } => {
                        assert!(matches!(
                            &*outcome_template.effect,
                            Effect::ChangeZone {
                                destination: Zone::Exile,
                                ..
                            }
                        ));
                    }
                    other => panic!("expected Objects subject, got {other:?}"),
                }
            }
            other => panic!("expected Vote, got {other:?}"),
        }
    }

    /// WS-C — Prime Minister's Cabinet Room (chaos-ensues body): the same object
    /// vote shape over "a creature you don't control".
    #[test]
    fn parses_pmcr_creature_object_vote() {
        let text = "starting with you, each player votes for a creature you don't control. \
                    Exile each creature with the most votes or tied for most votes.";
        let def = parse_vote_block(text, AbilityKind::Spell).expect("object vote parses");
        match &*def.effect {
            Effect::Vote {
                subject,
                tally_mode,
                ..
            } => {
                assert_eq!(
                    *tally_mode,
                    VoteTally::TopVotes {
                        tie: TieResolution::AllTied
                    }
                );
                assert!(matches!(subject, VoteSubject::Objects { .. }));
            }
            other => panic!("expected Vote, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod parent_controller_population_tests {
    use super::*;
    use crate::types::ability::FilterProp;

    fn assert_nested_population(definition: &AbilityDefinition) {
        let tail = std::iter::successors(Some(definition), |d| d.sub_ability.as_deref())
            .find(|d| matches!(d.effect.as_ref(), Effect::DamageAll { .. }))
            .expect("vote body reaches the ordinary or qualified population");
        let Effect::DamageAll {
            target: TargetFilter::Typed(filter),
            ..
        } = tail.effect.as_ref()
        else {
            panic!("{tail:?}");
        };
        assert_ne!(
            filter.controller,
            Some(ControllerRef::ParentTargetController)
        );
        assert!(!filter.properties.iter().any(|property| matches!(
            property, FilterProp::DistinctFrom { reference }
                if reference.as_ref() == &TargetFilter::ParentTarget
        )));
    }

    #[test]
    fn vote_result_bodies_keep_parent_controller_population_permission_disabled() {
        let choices = vec!["ember".to_string(), "frost".to_string()];
        for population in [
            "each creature",
            "each other creature with the same controller",
        ] {
            let body = format!("~ deals 2 damage to target creature and 1 damage to {population}");
            // The per-choice helper's two context arms (1111/1113).
            for scope in [None, Some(ControllerRef::ScopedPlayer)] {
                assert_nested_population(
                    &parse_per_choice_body(&body, AbilityKind::Spell, scope).value,
                );
            }
            let earlier_target = format!("Tap target creature and {body}");
            assert_nested_population(
                &parse_per_choice_body(&earlier_target, AbilityKind::Spell, None).value,
            );
            // The threshold result entry (371), with damage inside the If body.
            let threshold = format!("If ember gets more votes, {body}.");
            let threshold = parse_threshold_vote_clauses(
                &threshold,
                &choices,
                AbilityKind::Spell,
                ControllerRef::You,
                VoterScope::AllPlayers,
                VoteVisibility::Open,
            )
            .expect("threshold result-body entry")
            .into_ability(AbilityKind::Spell);
            let Effect::Vote {
                per_choice_effect, ..
            } = threshold.effect.as_ref()
            else {
                panic!("{threshold:?}");
            };
            assert_nested_population(&per_choice_effect[0]);
            // The suffix tally entry (1283), not a following damage sentence.
            let suffix = format!("{body} for each ember vote.");
            let (_, _, definition, _) =
                parse_vote_for_each_suffix_clause(&suffix, &choices, AbilityKind::Spell)
                    .expect("suffix aggregate body entry");
            assert_nested_population(&definition.value);
        }
    }

    #[test]
    fn vote_aggregate_parent_controller_population_neutral_entries_remain_tallied() {
        // The prefix aggregate entry (243) requires a bindable count after its
        // "equal to ... votes" suffix is removed; it is still part of the vote.
        let prefix = parse_vote_block(
            "Each player votes for ember or frost. You create a number of Treasure tokens equal to the number of ember votes. For each frost vote, draw a card.",
            AbilityKind::Spell,
        ).expect("prefix aggregate body entry");
        let Effect::Vote {
            per_choice_effect, ..
        } = prefix.effect.as_ref()
        else {
            panic!("{prefix:?}");
        };
        assert_eq!(
            per_choice_effect[0].effect.count_expr(),
            Some(&QuantityExpr::Ref {
                qty: QuantityRef::VoteCount { choice_index: 0 },
            })
        );

        // The conjoined entry (633) reconstructs each fragment with the shared
        // player subject, then binds its magnitude. Neither is a new ability.
        let choices = vec!["ember".to_string(), "frost".to_string()];
        let (_, pairs) = parse_conjoined_suffix_clauses(
            "Each opponent loses 1 life for each ember vote and discards a card for each frost vote.",
            &choices, AbilityKind::Spell,
        ).expect("conjoined suffix body entries");
        for (idx, definition) in pairs {
            assert_eq!(
                definition.value.effect.count_expr(),
                Some(&QuantityExpr::Ref {
                    qty: QuantityRef::VoteCount {
                        choice_index: idx as u32
                    },
                })
            );
        }
    }
}

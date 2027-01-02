//! Recursive structural-slot peeling for clause text.
//!
//! Phase 2 of the no-text-swallowing refactor (see
//! `data/parser-swallow-progress.md`). The parser's body parsers were
//! historically responsible for recognizing AND consuming structural slots
//! (optional, condition, duration, etc.) inline. When a body parser matched
//! its core verb but ignored a surrounding structural slot, the slot was
//! silently dropped — the swallowing problem.
//!
//! The shell inverts that responsibility. `peel_clause` strips structural
//! slots off the head of a clause, accumulating them into a `ClauseContext`
//! (synthesized attributes). The peeled bare imperative is then handed to
//! the existing body parsers, and the accumulated context is applied onto
//! the resulting `AbilityDefinition`/`ParsedEffectClause` before return.
//!
//! ## Migrated slots
//!
//! - **Optional** (`you may [verb]` → `optional: true`)
//! - **Opponent-may** (`each opponent may` / `any opponent may` / … →
//!   `opponent_may_scope` + optional + implicit `player_scope`)
//! - **Duration** (`... this turn` / `... until end of turn` /
//!   `... until your next turn` / `... for as long as ~ remains tapped` etc.
//!   → `Duration` variant)
//! - **Leading condition** (`if [cond], [effect]` → `AbilityCondition`)
//! - **Repeat-for** (`for each [qty], ` prefix and trailing `twice` / `N times`)
//! - **Player-scope** (`each opponent` / `each player` subject prefixes)
//!
//! Remaining slots (unless-pay, activation limits, `where X`) continue through
//! the chunk loop until migrated here.
//!
//! As slots migrate, each becomes:
//! 1. A new field on `ClauseContext`.
//! 2. A new branch in `peel_inner`.
//! 3. A new `apply_*` method on `ClauseContext`.
//! 4. Removal of the corresponding linear `strip_*` helper at its call
//!    sites.
//!
//! ## Specialized-phrase blocklist (CR 608.2d)
//!
//! "you may " in Oracle text isn't always a generic optional-effect modal.
//! Several specialized constructions share the same prefix. The disambiguation
//! is on the BODY SHAPE after the verb, not the verb itself — a bare
//! imperative like "you may reveal that card and put it into your hand" must
//! peel as a generic optional effect, while "you may reveal a creature card
//! from your hand" must NOT peel because `RevealFromHand` needs the full
//! surface form to dispatch.
//!
//! Head-only specialized phrases (always block on these verb heads):
//! - `you may pay {X} rather than ...` — alternative cost
//! - `you may cast ... as though ...` — static permission grant
//! - `you may play that card ...` — impulse draw permission
//! - `you may have it [verb] ...` — causative construction
//! - `you may choose new targets for ...` — retarget effect
//! - `you may instead ...` — Dig alternative selection
//! - `you may repeat this process` — directive (no effect)
//! - `you may look at ...` — peek-with-may
//!
//! Shape-gated specialized phrases (block only when the body matches):
//! - `you may reveal {your hand | ... from your hand | ... from outside the
//!   game | ... from among ... | ... opening hand}` — specialized reveal
//!   handlers; anaphoric `reveal that card`/`reveal it` peels through.
//! - `you may put ... {from among | of them | of those cards}` — Dig
//!   keep-from-among grammar; generic `put it onto the battlefield` peels
//!   through.
//! - `you may activate ... any time you could cast an instant` — instant-timing
//!   activation permission grant (Jace's Machinations / tagged-ability class);
//!   unrelated `you may activate ...` grants (e.g. Comet's extra loyalty
//!   activations) peel through.
//!
//! `search` and bare anaphoric `reveal`/`put` are intentionally NOT blocked
//! — they peel cleanly and reach the generic optional-effect path.

use crate::parser::oracle_nom::error::OracleError;
use nom::branch::alt;
use nom::bytes::complete::{tag, tag_no_case, take_until};
use nom::combinator::{map, opt, value};
use nom::sequence::{delimited, terminated};
use nom::Parser;

use super::oracle_effect::conditions::{
    strip_leading_general_conditional, strip_unrecognized_conditional_head_when_body_optional,
};
use super::oracle_effect::strip_trailing_duration;
use super::oracle_ir::ast::is_play_from_exile_lifetime_duration;
use super::oracle_ir::context::ParseContext;
use super::oracle_ir::effect_chain::RepeatCount;
use super::oracle_nom::bridge::nom_on_lower;
use super::oracle_util::TextPair;
use crate::types::ability::{
    AbilityCondition, AbilityDefinition, Duration, Effect, OpponentMayScope, PlayerFilter,
    PlayerScope, QuantityExpr,
};

/// CR 118.12 + CR 115.10a: bind the possessive in an *offered* payment's amount
/// to the player being offered it, at the point where the shell's subject is
/// known.
///
/// "Any player may pay half their life, rounded up" — the "their" is the
/// responder's, because the shell's own subject is the responder. A
/// third-person possessive otherwise lowers to [`PlayerScope::Target`], which is
/// the right encoding when the ability really does announce a player target
/// (Astarion's "life they lost this turn" resolves against its target), but in
/// this shell there is no such target and the anaphor would dangle — resolving
/// to 0, making the cost free and firing the "If a player does" rider for
/// nothing.
///
/// This is the single authority for that binding, and it lives here rather than
/// at runtime deliberately. The runtime cannot tell the two cases apart: it read
/// "no player in `ability.targets`" as proof that no player target was
/// announced, but `ability_with_event_context_targets` also populates those
/// slots from the triggering event, and CR 115.10a distinguishes an affected
/// object or player from a target. So an event-hydrated slot made the runtime
/// skip a rebind it owed. The shell knows the answer unambiguously; the event
/// does not.
///
/// Visits BOTH operands, matching the where-X pass in
/// `oracle_effect/lower.rs`, which already binds `scale` before `cost`. The
/// previous runtime rewrite destructured `Effect::PayCost { payer, cost, .. }`
/// and so silently skipped `scale` — a per-object scaled amount kept its
/// dangling anaphor.
pub(crate) fn bind_offered_payment_possessive(def: &mut AbilityDefinition) {
    let Effect::PayCost { cost, scale, .. } = def.effect.as_mut() else {
        return;
    };
    if let Some(times) = scale.as_mut() {
        rebind_dangling_possessive_to_responder(times);
    }
    cost.for_each_quantity_expr_mut(&mut rebind_dangling_possessive_to_responder);
}

/// CR 118.12: rewrite a dangling third-person possessive onto the scoped player.
///
/// Goes through the traversal authorities (`each_ref_mut` -> `player_scope_mut`)
/// rather than matching one cost shape, so every quantity-bearing cost in the
/// class is covered.
fn rebind_dangling_possessive_to_responder(expr: &mut QuantityExpr) {
    expr.each_ref_mut(&mut |qty| {
        if let Some(scope) = qty.player_scope_mut() {
            if *scope == PlayerScope::Target {
                *scope = PlayerScope::ScopedPlayer;
            }
        }
    });
}

/// Synthesized attributes accumulated by `peel_clause` as it strips
/// structural slots off the head of a clause.
///
/// The shell guarantees that any slot recognized here is *removed* from the
/// peeled text — body parsers see only the bare imperative remainder. The
/// caller is responsible for applying each populated slot back onto the
/// parsed clause via the corresponding `apply_*` method (or by reading the
/// slot value directly via accessors like `duration()`) before returning.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ClauseContext {
    /// CR 608.2d: "you may [verb]" — controller-choice optional effect made
    /// during the spell/ability's resolution. Set when `peel_clause` strips
    /// a "you may " prefix.
    pub(crate) optional: bool,
    /// CR 611.2 + CR 514.2: "... this turn" / "... until end of turn" /
    /// "... until your next turn" / "... for as long as ~ remains tapped"
    /// etc. — temporal-bound duration suffix. Set when `peel_clause` strips
    /// a recognized duration suffix via the existing `strip_trailing_duration`
    /// building block.
    pub(crate) duration: Option<Duration>,
    /// CR 608.2c: "if [condition], [effect]" — leading conditional guard.
    /// Set when `peel_clause` strips a recognized "if" prefix and the
    /// condition fragment parses through the `parse_inner_condition`
    /// pipeline (via the existing `strip_leading_general_conditional`
    /// building block).
    pub(crate) condition: Option<AbilityCondition>,
    /// CR 608.2d: `any opponent may` / `any player may` first-accept-wins
    /// scope. Set when `peel_clause` strips an opponent-may prefix.
    pub(crate) opponent_may_scope: Option<OpponentMayScope>,
    /// CR 608.2d: Implicit per-player iteration from an opponent-may prefix
    /// (`each opponent may`, `target opponent may`, `defending player may`, …).
    pub(crate) may_implicit_player_scope: Option<PlayerFilter>,
    /// CR 608.2c: `for each [qty], ` prefix or trailing `twice` / `N times` — the
    /// controller follows the instruction as written, once per counted iteration.
    /// The timing comes from the peel (`RepeatCount::for_each_prefix`).
    pub(crate) repeat_for: Option<RepeatCount>,
    /// CR 109.5: `each opponent` / `each player` subject-prefix iteration scope.
    pub(crate) player_scope: Option<PlayerFilter>,
    /// CR 608.2c + CR 109.4: gates the "each of your other opponents" subject
    /// arm (whose "other" anaphors to a targeted player from an earlier
    /// instruction in the same chain). Seeded by the caller from
    /// `chain_prior_targeted_player`; `false` on every standalone peel.
    pub(crate) target_anchor_in_scope: bool,
}

impl ClauseContext {
    /// Apply the accumulated optional context onto a target boolean.
    ///
    /// Idempotent: if the target is already `true`, this is a no-op.
    pub(crate) fn apply_optional(&self, target: &mut bool) {
        if self.optional {
            *target = true;
        }
    }

    /// Read the accumulated duration slot.
    ///
    /// Returned by reference so callers can pass the value through the
    /// existing `with_clause_duration` building block without coupling
    /// `clause_shell` to the `pub(super)` `ParsedEffectClause` type.
    pub(crate) fn duration(&self) -> Option<&Duration> {
        self.duration.as_ref()
    }

    /// Read the accumulated leading-condition slot.
    ///
    /// Returned by reference; callers assign onto `clause.condition` when
    /// the inner parse didn't already produce one.
    pub(crate) fn condition(&self) -> Option<&AbilityCondition> {
        self.condition.as_ref()
    }

    /// True when no slot has been populated. Callers can short-circuit
    /// `apply_*` when nothing was peeled.
    pub(crate) fn is_empty(&self) -> bool {
        !self.optional
            && self.duration.is_none()
            && self.condition.is_none()
            && self.opponent_may_scope.is_none()
            && self.may_implicit_player_scope.is_none()
            && self.repeat_for.is_none()
            && self.player_scope.is_none()
    }
}

/// Recursive peel: strip structural slots off the head of `text` until no
/// stripper matches. Returns the bare imperative remainder and the
/// accumulated `ClauseContext`.
///
/// The remainder is owned (`String`) because peelers may need to perform
/// case-insensitive head matching that produces a remainder slice with a
/// shorter lifetime than the input. Allocation is one-per-peel and only
/// when at least one slot fires.
/// Standalone peel (gate closed). Production uses `peel_clause_with_anchor`;
/// this name survives only for the in-file unit tests below.
#[cfg(test)]
pub(crate) fn peel_clause(text: &str) -> (String, ClauseContext) {
    peel_clause_with_anchor(text, false)
}

/// Chain-aware `peel_clause`: seeds the "each of your other opponents" gate
/// from the caller's `chain_prior_targeted_player`. Standalone peels use
/// `peel_clause` (gate closed).
pub(crate) fn peel_clause_with_anchor(
    text: &str,
    target_anchor_in_scope: bool,
) -> (String, ClauseContext) {
    peel_inner(
        text.to_string(),
        ClauseContext {
            target_anchor_in_scope,
            ..ClauseContext::default()
        },
    )
}

fn peel_inner(text: String, mut ctx: ClauseContext) -> (String, ClauseContext) {
    // Optional / opponent-may prefixes — leading slot family (CR 608.2d).
    if !ctx.optional && ctx.opponent_may_scope.is_none() && ctx.may_implicit_player_scope.is_none()
    {
        if let Some((scope, player_scope, rest)) = try_peel_opponent_may_prefix(&text) {
            ctx.optional = true;
            ctx.opponent_may_scope = scope;
            ctx.may_implicit_player_scope = player_scope;
            return peel_inner(rest, ctx);
        }
        if let Some(rest) = peel_you_may_prefix(&text, YouMayBlocklist::PeelClause) {
            ctx.optional = true;
            return peel_inner(rest, ctx);
        }
    }

    // Duration: "... this turn" / "... until end of turn" / etc. — trailing
    // suffix. Delegates to the existing `strip_trailing_duration` building
    // block so the suffix table stays the single source of truth across
    // both the peel shell and the legacy linear callsites.
    if ctx.duration.is_none() {
        let lower = text.to_lowercase();
        if !is_specialized_duration_carrier(&lower) {
            let (rest, dur) = strip_trailing_duration(&text);
            if let Some(dur) = dur {
                ctx.duration = Some(dur);
                return peel_inner(rest.to_string(), ctx);
            }
        }
    }

    // Condition: "if [cond], [effect]" — leading conditional. Delegates to
    // the existing `strip_leading_general_conditional` building block so
    // the same `parse_inner_condition` pipeline that the chunk loop uses
    // is the single authority for condition recognition.
    if ctx.condition.is_none() {
        let (cond, rest) = strip_leading_general_conditional(&text, &mut ParseContext::default());
        if let Some(cond) = cond {
            ctx.condition = Some(cond);
            return peel_inner(rest, ctx);
        }
    }

    // CR 705.2: Redundant "for each flip you won, " coin-flip quantifier — the
    // flip loop (`complete_run` / the `FlipCoins` win branch) already runs
    // the win effect once per win, so drop the prefix (no `repeat_for`) and keep
    // peeling the bare imperative. Must precede the generic for-each peel, which
    // cannot strip "flip(s) you won" (not a countable clause) and would leave
    // the text to fall through to an `Unimplemented` "for" dispatch (#5966).
    if let Some(rest) = super::oracle_effect::lower::strip_redundant_flip_win_quantifier(&text) {
        return peel_inner(rest, ctx);
    }

    // Repeat-for: "for each [qty], " leading prefix (CR 608.2c: the instruction is
    // followed as written, once per counted iteration). "for each opponent,
    // choose … that player controls" is a per-opponent choice, not a repeat
    // count, and keeps its prefix.
    if ctx.repeat_for.is_none()
        && !super::oracle_effect::is_for_each_opponent_choose_controlled(&text.to_lowercase())
        && !super::oracle_effect::is_object_exiler_play_grant(&text.to_lowercase())
    {
        let (qty, rest) = peel_for_each_prefix(&text);
        if qty.is_some() {
            ctx.repeat_for = qty;
            return peel_inner(rest, ctx);
        }
    }

    // Player-scope subject: "each opponent/player …" (CR 109.5).
    if ctx.player_scope.is_none() {
        let (scope, rest) = peel_player_scope_subject(&text, ctx.target_anchor_in_scope);
        if let Some(scope) = scope {
            ctx.player_scope = Some(scope);
            return peel_inner(rest, ctx);
        }
    }

    // CR 608.2c + CR 608.2d: Unrepresentable `If <X>, ` head fallback — strips
    // ONLY when the body begins with `"you may "` so the recursive call's
    // step-1 optional-prefix peel captures the may-choice. Runs after the
    // typed strip so any recognized condition wins; the condition is
    // intentionally dropped (the Condition_If swallow detector still flags
    // it). Issue #2277.
    if ctx.condition.is_none() && !ctx.optional {
        let stripped = strip_unrecognized_conditional_head_when_body_optional(&text);
        if stripped.len() < text.len() {
            return peel_inner(stripped, ctx);
        }
    }

    // Termination: no stripper matched.
    (text, ctx)
}

/// Which specialized-phrase blocklist applies when peeling a leading `you may `.
enum YouMayBlocklist {
    /// `peel_clause` / `parse_effect_clause`: broad blocklist — specialized
    /// cast/play/pay/reveal handlers keep the full surface form.
    PeelClause,
    /// Chunk-loop cascade: narrow blocklist — only retarget phrases block peel;
    /// Beseech-style `you may cast the exiled card …` still peels optional.
    ChunkLoop,
}

/// CR 608.2c: Peel a leading `for each [qty], ` repeat prefix — the controller
/// follows the instruction as written, once per counted iteration.
/// Delegates to the existing `strip_for_each_prefix` building block. The timing
/// comes from the peel (`RepeatCount::for_each_prefix`).
pub(crate) fn peel_for_each_prefix(text: &str) -> (Option<RepeatCount>, String) {
    super::oracle_effect::lower::strip_for_each_prefix(text)
}

/// CR 608.2c: Peel a trailing `twice` / `N times` repeat suffix.
pub(crate) fn peel_repeat_count_suffix(text: &str) -> (Option<QuantityExpr>, String) {
    super::oracle_effect::lower::strip_repeat_count_suffix(text)
}

/// CR 109.5: Peel an `each player` / `each opponent` subject prefix.
/// `target_anchor_in_scope` gates ONLY the "each of your other opponents"
/// arm (the caller's `chain_prior_targeted_player`); every other arm ignores it.
pub(crate) fn peel_player_scope_subject(
    text: &str,
    target_anchor_in_scope: bool,
) -> (Option<PlayerFilter>, String) {
    super::oracle_effect::lower::strip_player_scope_subject(text, target_anchor_in_scope)
}

/// CR 608.2d: Single authority for optional / opponent-may prefix peeling in
/// the chunk-loop cascade. Delegates opponent-may arms and the narrow `you may`
/// blocklist to `clause_shell` so the strip logic is not duplicated in
/// `oracle_effect/lower.rs`.
pub(crate) fn peel_optional_slots(
    text: &str,
) -> (bool, Option<OpponentMayScope>, Option<PlayerFilter>, String) {
    if let Some((scope, player_scope, rest)) = try_peel_opponent_may_prefix(text) {
        return (true, scope, player_scope, rest);
    }
    if let Some(rest) = peel_you_may_prefix(text, YouMayBlocklist::ChunkLoop) {
        return (true, None, None, rest);
    }
    (false, None, None, text.to_string())
}

/// CR 608.2d: Opponent-may and group-bargain prefixes (`each opponent may`,
/// `any opponent may`, `defending player may`, …). Shared by `peel_clause`
/// and `peel_optional_slots`.
fn try_peel_opponent_may_prefix(
    text: &str,
) -> Option<(Option<OpponentMayScope>, Option<PlayerFilter>, String)> {
    let lower = text.to_lowercase();
    // CR 608.2d + CR 115.1: "target opponent may draw / sacrifice …" names the
    // ANNOUNCED target opponent as the actor, and the causative "target opponent
    // may have <you | ~> …" names that same announced opponent as the decider.
    // Neither is a controller-held optional that fans out to every opponent.
    // Declining the peel lets the whole clause parse through the
    // subject-predicate path, where `subject.rs` marks the clause optional and
    // `assembly.rs` stamps `optional_player` from this same clause provenance
    // (`DeclaredPlayer { group }` when the clause declares one, else `Opponent`,
    // which the prompt resolver reads back as the announced target) —
    // deliberately NOT a `player_scope`, which would rebind the whole chain's
    // controller to the opponent's seat. Mirrors
    // `is_specialized_you_may_phrase`: a dedicated body path needs the full
    // surface form. The discriminator is evaluated on the WHOLE clause (the
    // shared `classify_targeted_opponent_may`), matching the subject witness,
    // the causative lowering and the assembly stamp so they cannot drift. Shape 3
    // (`may pay …`, `may exile …`, `may choose …`) fails it
    // and still peels to `player_scope: Opponent` through the
    // `"target opponent may "` arm below.
    if super::oracle_effect::subject::classify_targeted_opponent_may(&lower).is_some() {
        return None;
    }
    // CR 608.2d: a relative clause can separate the population from "may".
    if let Some((scope, rest)) = nom_on_lower(text, &lower, |i| {
        alt((
            delimited(
                tag("each "),
                super::oracle_quantity::parse_player_attribute_predicate,
                tag(" may "),
            ),
            value(PlayerFilter::All, tag("each player may ")),
        ))
        .parse(i)
    }) {
        let rest_lower = rest.trim_start().to_lowercase();
        if alt((tag::<_, _, OracleError<'_>>("play "), tag("cast ")))
            .parse(rest_lower.as_str())
            .is_err()
        {
            return Some((None, Some(scope), rest.to_string()));
        }
    }
    nom_on_lower(text, &lower, |input| {
        alt((
            // CR 102.2 + CR 603.2: "each of ⟨that player | its controller⟩'s
            // opponents may" — the TRIGGERING player's opponents, fanned out
            // per-player. Must precede the bare "each opponent may" arm (which
            // scopes to the ABILITY CONTROLLER's opponents). The subject grammar
            // itself is the single authority in `oracle_effect::lower`, shared with
            // the mandatory (no-"may") route so the two cannot drift apart; only
            // the trailing "may " is this site's own.
            map(
                terminated(
                    super::oracle_effect::lower::parse_each_of_triggering_players_opponents,
                    tag("may "),
                ),
                |scope| (None, Some(scope)),
            ),
            // CR 607.2a + CR 108.3 + CR 608.2d: "the exiled card's owner may"
            // (Spell Queller) — the owner of each card the source's linked
            // exile ability exiled makes the choice, fanned out per owner. The
            // subject grammar is shared with the mandatory route (Skyclave
            // Apparition's "the exiled card's owner creates …"); only the
            // trailing "may " is this site's own.
            map(
                terminated(
                    super::oracle_effect::lower::parse_linked_exile_owner_subject,
                    tag("may "),
                ),
                |scope| (None, Some(scope)),
            ),
            value(
                (None, Some(PlayerFilter::Opponent)),
                tag("each opponent may "),
            ),
            value(
                (Some(OpponentMayScope::AnyOpponent), None),
                tag("any opponent may "),
            ),
            // CR 608.2d + CR 101.4: "any other player may" — every player except
            // the affected player of the resolving replaced event (Zur's
            // Weirding). Must precede the bare "any player may " arm; the tag
            // is disjoint ("any other …" vs "any player …") but ordering keeps
            // the more specific phrase first.
            value(
                (Some(OpponentMayScope::AnyOtherPlayer), None),
                tag("any other player may "),
            ),
            value(
                (Some(OpponentMayScope::AnyPlayer), None),
                tag("any player may "),
            ),
            value(
                (None, Some(PlayerFilter::TriggeringPlayer)),
                tag("the first player may "),
            ),
            value(
                (None, Some(PlayerFilter::Opponent)),
                tag("target opponent may "),
            ),
            value(
                (None, Some(PlayerFilter::DefendingPlayer)),
                tag("defending player may "),
            ),
            value(
                (None, Some(PlayerFilter::ParentObjectTargetController)),
                tag("that creature's controller may "),
            ),
        ))
        .parse(input)
    })
    .map(|(slots, rest)| (slots.0, slots.1, rest.to_string()))
}

/// CR 608.2d: Strip a leading bare `you may ` when it precedes a fresh
/// imperative. Returns the remainder on a match, `None` when the phrase is
/// part of a specialized construction handled by a dedicated body parser.
fn peel_you_may_prefix(text: &str, blocklist: YouMayBlocklist) -> Option<String> {
    let lower = text.to_lowercase();
    let (_, rest) = nom_on_lower(text, &lower, |i| {
        value((), tag::<_, _, OracleError<'_>>("you may ")).parse(i)
    })?;
    let rest_lower = rest.to_lowercase();
    let blocked = match blocklist {
        YouMayBlocklist::PeelClause => is_specialized_you_may_phrase(&rest_lower),
        YouMayBlocklist::ChunkLoop => {
            is_specialized_you_may_retarget_phrase(&rest_lower)
                || is_you_may_pay_to_end_effect_phrase(&rest_lower)
        }
    };
    if blocked {
        return None;
    }
    Some(rest.to_string())
}

/// CR 400.7i: Detect duration-carrying constructions whose specialized
/// parsers REQUIRE the duration suffix to be present in their input as a
/// disambiguation signal. The impulse-draw parser at
/// `try_parse_play_from_exile` distinguishes "bare play that card"
/// (`Effect::CastFromZone`) from "play that card this turn" (impulse-draw
/// `GrantCastingPermission`) on the presence of "this turn" / "until ".
/// If we peel the duration here, the disambiguation fails. Defer to the
/// specialized parser by leaving the duration on for these phrases.
fn is_specialized_duration_carrier(text_lower: &str) -> bool {
    use nom::branch::alt;
    use nom::bytes::complete::tag;
    use nom::combinator::value;
    let (body, duration) = strip_trailing_duration(text_lower);
    let bare_tracked_exile_grant = duration
        .as_ref()
        .is_some_and(is_play_from_exile_lifetime_duration)
        && tag::<_, _, OracleError<'_>>("cast spells from among ")
            .parse(body)
            .is_ok();

    let head: nom::IResult<&str, (), OracleError<'_>> = alt((
        // CR 400.7i — impulse-draw bare form (post strip_optional_effect_prefix
        // in the chunk loop). `try_parse_play_from_exile` requires the
        // duration suffix to disambiguate vs. `Effect::CastFromZone`.
        value((), tag("play that ")),
        value((), tag("play those ")),
        value((), tag("play it")),
        value((), tag("play one of ")),
        value((), tag("cast that ")),
        value((), tag("cast those ")),
        value((), tag("cast it")),
        value((), tag("cast one of ")),
        // CR 400.7i — Escape to the Wilds impulse-set anaphor. The trailing
        // duration ("until the end of your next turn") must reach
        // `try_parse_play_from_exile` to disambiguate vs. `Effect::CastFromZone`.
        value((), tag("play cards exiled this way")),
        value((), tag("play the cards exiled this way")),
        value((), tag("cast cards exiled this way")),
        value((), tag("cast the cards exiled this way")),
        // Full impulse-draw form (when the optional strip didn't fire
        // because we're a recursive sub-clause). Mirrors the alternatives
        // at `oracle_effect/mod.rs:2701`.
        value((), tag("you may play ")),
        value((), tag("you may cast ")),
        // CR 400.7i + CR 118.9 — Gonti, Night Minister third-person impulse
        // play with any-mana conjunct. Same deferral as the first-person forms.
        value((), tag("they may play ")),
        value((), tag("they may cast ")),
        // CR 601.2f — "the next [type] spell you cast this turn ..."
        // next-spell limiter (cost reduction, keyword grant). The
        // specialized parser `oracle_effect::try_parse_grant_next_spell_ability`
        // requires "this turn" (via `parse_next_spell_subject`) to be present
        // in the input.
        value((), tag("the next ")),
        // CR 305.2 — "play an additional land this turn" / "play <n> additional
        // lands this turn" (Escape to the Wilds). `try_parse_additional_land_this_turn`
        // requires the " this turn" suffix to discriminate the turn-scoped
        // grant from the printed static ("on each of your turns") form.
        parse_additional_land_head,
    ))
    .parse(text_lower);
    bare_tracked_exile_grant || head.is_ok()
}

/// CR 305.2: Head matcher for the turn-scoped additional-land grant, used by
/// `is_specialized_duration_carrier` so the trailing duration is deferred to
/// `try_parse_additional_land_this_turn`.
fn parse_additional_land_head(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    use nom::branch::alt;
    use nom::bytes::complete::tag;
    use nom::combinator::{opt, value};
    alt((
        value((), tag("play an additional land")),
        // CR 305.2: "play <n> additional lands" and the equivalent
        // "play up to <n> additional lands" (Summer Bloom) — the "up to" is
        // redundant grammar (land plays are already optional), so it grants the
        // same +n land-play allowance.
        value(
            (),
            (
                tag("play "),
                opt(tag("up to ")),
                crate::parser::oracle_nom::primitives::parse_number,
                tag(" additional lands"),
            ),
        ),
    ))
    .parse(input)
}

/// CR 608.2d: Suffixes after "you may " that have specialized parsing elsewhere
/// in the parser. Stripping the prefix in front of these would prevent the
/// dedicated parser from matching its full pattern.
///
/// The disambiguation is on the BODY SHAPE after the verb, not the verb itself.
/// A bare imperative like "you may reveal that card and put it into your hand"
/// must peel — the inner anaphoric reveal is a generic optional effect, NOT
/// the specialized `RevealFromHand`/`RevealUntil`/etc. constructions that
/// require the full surface form. Generic `you may search your library for X`
/// likewise peels cleanly; the from-among continuation is handled by the
/// prior sub_ability path (sequence.rs), not parse_effect_clause.
/// CR 115.7: Retarget clauses that must keep the full `you may choose new
/// targets for …` surface in the chunk loop so `try_parse_change_targets`
/// dispatches. Narrower than `is_specialized_you_may_phrase` — Beseech-style
/// `you may cast …` still peels `you may` here to set `optional: true`.
pub(crate) fn is_specialized_you_may_retarget_phrase(rest_lower: &str) -> bool {
    alt((
        value((), tag::<_, _, OracleError<'_>>("choose new targets ")),
        value((), tag("choose new target ")),
    ))
    .parse(rest_lower)
    .is_ok()
}

/// CR 611.2 + CR 702.5a: Licid-class "you may pay {U} to end this effect" grants a
/// separate activated way to terminate the ongoing enchantment. The "may" is the
/// later payment permission, not an optional resolution choice on the licid
/// activation itself (issue #4000).
///
/// Accepts either the post-optional-strip body (`pay {U} to end this effect`) or
/// the full clause surface (`you may pay {U} to end this effect`) so chunk-loop
/// and full-clause carve-out call sites share one detector.
///
/// Deliberately BROADER than [`parse_pay_to_end_effect_mana_cost`] below. This
/// recognizer accepts ANY cost body (`take_until`) because its job is the
/// `YouMayBlocklist::ChunkLoop` peel blocklist, which must keep working for a
/// shape the extractor cannot model — a hypothetical "pay 2 life to end this
/// effect". Absorption into `Effect::GenericEffect.end_cost` is gated on the
/// NARROW extractor, so an unmodellable shape falls through to its existing
/// lowering rather than being silently accepted with dropped semantics. That
/// asymmetry is the fail-closed boundary; do not collapse the two detectors.
pub(crate) fn is_you_may_pay_to_end_effect_phrase(text_lower: &str) -> bool {
    value(
        (),
        (
            opt(tag::<_, _, OracleError<'_>>("you may ")),
            tag("pay "),
            take_until(" to end this effect"),
            tag(" to end this effect"),
        ),
    )
    .parse(text_lower)
    .is_ok()
}

/// CR 116.2c + CR 118.1: extract the MANA cost from a Licid-class termination
/// clause — `[you may ]pay <mana cost> to end this effect[.]`.
///
/// > 116.2c Some effects allow a player to take an action at a later time,
/// > usually to end a continuous effect [...]. Doing so is a special action.
///
/// Runs on ORIGINAL-CASE input: `nom_primitives::parse_mana_cost` is
/// case-sensitive (its shard arms are `tag("W")`, `tag("W/U")`, &c.), so the
/// English words use `tag_no_case` rather than lowering the whole input and
/// destroying the symbols.
///
/// Deliberately NARROWER than [`is_you_may_pay_to_end_effect_phrase`] above —
/// see that function's doc for the two-detector asymmetry. This one is the
/// ABSORPTION gate: it must reject anything whose cost the engine cannot model
/// as a `ManaCost`, because `types::mana::SpecialAction` admits only payments
/// made through the mana pool.
///
/// Anchored on `eof` so a trailing clause ("… to end this effect and draw a
/// card") is not absorbed with its tail silently dropped.
pub(crate) fn parse_pay_to_end_effect_mana_cost(
    input: &str,
) -> crate::parser::oracle_nom::error::OracleResult<'_, crate::types::mana::ManaCost> {
    delimited(
        (
            opt(tag_no_case::<_, _, OracleError<'_>>("you may ")),
            tag_no_case("pay "),
        ),
        crate::parser::oracle_nom::primitives::parse_mana_cost,
        (
            tag_no_case(" to end this effect"),
            opt(tag(".")),
            nom::combinator::eof,
        ),
    )
    .parse(input)
}

pub(crate) fn is_specialized_you_may_phrase(rest_lower: &str) -> bool {
    // Head-only blocklist: phrases whose dedicated body parsers need the full
    // `you may <verb>` surface present in their input to dispatch correctly.
    let head: nom::IResult<&str, (), OracleError<'_>> = alt((
        // "you may have target creature get ..." — causative
        value((), tag("have ")),
        // "you may cast ... as though ..." — static permission grant
        value((), tag("cast ")),
        // "you may play that card ..." — impulse draw permission
        value((), tag("play ")),
        // "you may choose new targets for ..." — retarget effect
        value((), tag("choose new targets ")),
        value((), tag("choose new target ")),
        // "you may instead ..." — Dig alternative selection
        value((), tag("instead ")),
        // "you may repeat this process" — repetition directive
        value((), tag("repeat ")),
        // "you may pay {X} rather than pay this spell's mana cost" — alt cost
        value((), tag("pay ")),
        // "you may look at ..." — peek-with-may
        value((), tag("look ")),
    ))
    .parse(rest_lower);
    if head.is_ok() {
        return true;
    }
    // Body-shape sub-checks: only block when the body after the verb matches
    // a specialized shape; anaphoric/conjunctive forms peel through as generic
    // optional effects (CR 608.2d).
    is_specialized_reveal_body(rest_lower)
        || is_specialized_put_body(rest_lower)
        || is_specialized_activate_body(rest_lower)
}

/// CR 606.3 + CR 304.5 + CR 602.5e + CR 608.2d: "you may activate ... any
/// time you could cast an instant" grants a later activation-timing
/// permission rather than an optional resolution-time choice; keep the
/// surface intact and non-optional. Delegates to the shared nom parser after
/// stripping any trailing duration so unrelated "you may activate ..."
/// grants (e.g. Comet's extra loyalty activations) keep peeling unchanged.
fn is_specialized_activate_body(rest_lower: &str) -> bool {
    let (body, _) = strip_trailing_duration(rest_lower);
    let tp = TextPair::new(body, body);
    super::oracle_static::parse_activate_as_instant_permission_body(&tp, body).is_some()
}

/// CR 701.20 (Reveal): `reveal `-headed phrases are specialized ONLY when
/// the body matches a hand/outside/from-among/opening-hand shape. Anaphoric
/// reveals (`reveal that card`, `reveal it`, `reveal those cards`, etc.) are
/// generic optional effects — peel the `you may ` prefix and let the generic
/// reveal handler take over.
fn is_specialized_reveal_body(rest_lower: &str) -> bool {
    let Ok((after_reveal, _)) = tag::<_, _, OracleError<'_>>("reveal ").parse(rest_lower) else {
        return false;
    };
    // Specialized shapes:
    //   "your hand"                  — RevealHand
    //   "... from your hand"         — RevealFromHand
    //   "... from outside the game"  — SearchOutsideGame / reveal-outside
    //   "... from among ..."         — Dig keep-from-among
    //   "... opening hand"           — opening-hand reveal
    let starts_with_your_hand: nom::IResult<&str, (), OracleError<'_>> =
        value((), tag("your hand")).parse(after_reveal);
    if starts_with_your_hand.is_ok() {
        return true;
    }
    take_until::<_, _, OracleError<'_>>("from your hand")
        .parse(after_reveal)
        .is_ok()
        || take_until::<_, _, OracleError<'_>>("from outside the game")
            .parse(after_reveal)
            .is_ok()
        || take_until::<_, _, OracleError<'_>>("from among")
            .parse(after_reveal)
            .is_ok()
        || take_until::<_, _, OracleError<'_>>("opening hand")
            .parse(after_reveal)
            .is_ok()
}

/// CR 608.2d: `put `-headed phrases are specialized ONLY when
/// the body contains a `from among …` / ` of them` / ` of those cards`
/// continuation — keep-from-among grammar that the dedicated handler
/// needs the full surface for. All other `you may put …` forms (onto the
/// battlefield from hand, onto the battlefield with anaphor, etc.) peel as
/// generic optional effects.
fn is_specialized_put_body(rest_lower: &str) -> bool {
    let Ok((after_put, _)) = tag::<_, _, OracleError<'_>>("put ").parse(rest_lower) else {
        return false;
    };
    take_until::<_, _, OracleError<'_>>("from among")
        .parse(after_put)
        .is_ok()
        || take_until::<_, _, OracleError<'_>>(" of them")
            .parse(after_put)
            .is_ok()
        || take_until::<_, _, OracleError<'_>>(" of those cards")
            .parse(after_put)
            .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::RepeatForTiming;

    #[test]
    fn peel_optional_prefix_strips_you_may() {
        let (peeled, ctx) = peel_clause("You may draw a card");
        assert_eq!(peeled, "draw a card");
        assert!(ctx.optional);
    }

    #[test]
    fn peel_optional_prefix_case_insensitive() {
        let (peeled, ctx) = peel_clause("you may gain 3 life");
        assert_eq!(peeled, "gain 3 life");
        assert!(ctx.optional);
    }

    #[test]
    fn peel_skips_specialized_you_may_have() {
        let (peeled, ctx) = peel_clause("you may have target creature get +3/+3");
        assert_eq!(peeled, "you may have target creature get +3/+3");
        assert!(!ctx.optional);
    }

    #[test]
    fn peel_skips_specialized_you_may_pay() {
        let input = "you may pay {2} rather than pay this spell's mana cost";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, input);
        assert!(!ctx.optional);
    }

    #[test]
    fn peel_skips_specialized_you_may_cast() {
        let (peeled, ctx) = peel_clause("you may cast that card");
        assert_eq!(peeled, "you may cast that card");
        assert!(!ctx.optional);
    }

    #[test]
    fn peel_optional_prefix_strips_generic_you_may_put() {
        let input =
            "you may put a construct, robot, or vehicle card from your hand onto the battlefield";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(
            peeled,
            "put a construct, robot, or vehicle card from your hand onto the battlefield"
        );
        assert!(ctx.optional);
    }

    #[test]
    fn peel_skips_specialized_you_may_put_from_among() {
        let input = "you may put a creature card from among them onto the battlefield";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, input);
        assert!(!ctx.optional);
    }

    /// CR 608.2d: An anaphoric reveal (`reveal that card …`) is a generic
    /// optional effect, NOT a specialized `RevealFromHand`/`RevealUntil`
    /// construction. The `you may ` prefix must peel and `ctx.optional`
    /// must be set so the controller chooses during resolution.
    /// Regression for issue #2277 (Amareth-pattern reveal-and-put).
    #[test]
    fn peel_optional_prefix_strips_anaphoric_reveal() {
        let input = "you may reveal that card and put it into your hand";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, "reveal that card and put it into your hand");
        assert!(ctx.optional);
    }

    /// CR 608.2d: Generic `you may search your library for X` is an optional
    /// effect — the from-among continuation is on the prior sub_ability path
    /// (sequence.rs), not parse_effect_clause. The prefix must peel.
    /// Regression for issue #2277 (Tithe-pattern optional search).
    #[test]
    fn peel_optional_prefix_strips_search_library() {
        let input = "you may search your library for an additional plains card";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, "search your library for an additional plains card");
        assert!(ctx.optional);
    }

    /// CR 608.2d: Generic `you may put it onto the battlefield` (no
    /// `from among`/`of them`/`of those cards` continuation) is an optional
    /// effect — the prefix must peel.
    #[test]
    fn peel_optional_prefix_strips_anaphoric_put_onto_battlefield() {
        let input = "you may put it onto the battlefield";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, "put it onto the battlefield");
        assert!(ctx.optional);
    }

    /// CR 701.20 (Reveal): `reveal a [type] card from your hand` is the
    /// specialized `RevealFromHand` shape — the dedicated body parser needs the
    /// full `you may reveal …` surface to dispatch. Must NOT peel.
    #[test]
    fn peel_skips_specialized_reveal_from_hand() {
        let input = "you may reveal an instant card from your hand";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, input);
        assert!(!ctx.optional);
    }

    /// CR 701.20: `reveal a card from among them` is the specialized Dig
    /// keep-from-among shape — must NOT peel.
    #[test]
    fn peel_skips_specialized_reveal_from_among() {
        let input = "you may reveal a creature card from among them";
        let (peeled, ctx) = peel_clause(input);
        assert_eq!(peeled, input);
        assert!(!ctx.optional);
    }

    #[test]
    fn peel_no_match_passes_through() {
        let (peeled, ctx) = peel_clause("draw a card");
        assert_eq!(peeled, "draw a card");
        assert!(!ctx.optional);
        assert!(ctx.is_empty());
    }

    #[test]
    fn apply_optional_idempotent() {
        let ctx = ClauseContext {
            optional: true,
            ..ClauseContext::default()
        };
        let mut already_true = true;
        ctx.apply_optional(&mut already_true);
        assert!(already_true);

        let mut starts_false = false;
        ctx.apply_optional(&mut starts_false);
        assert!(starts_false);
    }

    #[test]
    fn apply_optional_when_unset_is_noop() {
        let ctx = ClauseContext::default();
        let mut target = false;
        ctx.apply_optional(&mut target);
        assert!(!target);
    }

    #[test]
    fn peel_duration_this_turn() {
        let (peeled, ctx) = peel_clause("target creature gets +2/+2 this turn");
        assert_eq!(peeled, "target creature gets +2/+2");
        assert_eq!(ctx.duration(), Some(&Duration::UntilEndOfTurn));
    }

    #[test]
    fn peel_duration_until_end_of_turn() {
        let (peeled, ctx) = peel_clause("target creature gains flying until end of turn");
        assert_eq!(peeled, "target creature gains flying");
        assert_eq!(ctx.duration(), Some(&Duration::UntilEndOfTurn));
    }

    #[test]
    fn peel_duration_until_your_next_turn() {
        let (peeled, ctx) = peel_clause("you don't lose unspent mana until your next turn");
        assert_eq!(peeled, "you don't lose unspent mana");
        assert_eq!(
            ctx.duration(),
            Some(&Duration::UntilNextTurnOf {
                player: crate::types::ability::PlayerScope::Controller,
            })
        );
    }

    #[test]
    fn peel_combines_optional_and_duration() {
        let (peeled, ctx) = peel_clause("you may draw a card this turn");
        assert_eq!(peeled, "draw a card");
        assert!(ctx.optional);
        assert_eq!(ctx.duration(), Some(&Duration::UntilEndOfTurn));
    }

    #[test]
    fn peel_does_not_strip_you_may_choose_new_targets() {
        let text = "you may choose new targets for target spell or ability";
        let (peeled, ctx) = peel_clause(text);
        assert_eq!(peeled, text);
        assert!(!ctx.optional);
    }

    #[test]
    fn peel_duration_no_suffix_passes_through() {
        let (peeled, ctx) = peel_clause("draw a card");
        assert_eq!(peeled, "draw a card");
        assert!(ctx.duration().is_none());
    }

    #[test]
    fn peel_leading_condition_if_strips_and_captures() {
        let (peeled, ctx) = peel_clause("if you control a Forest, draw a card");
        assert_eq!(peeled, "draw a card");
        assert!(ctx.condition().is_some());
    }

    #[test]
    fn peel_no_condition_passes_through() {
        let (peeled, ctx) = peel_clause("draw a card");
        assert_eq!(peeled, "draw a card");
        assert!(ctx.condition().is_none());
    }

    #[test]
    fn peel_combines_condition_and_duration() {
        // Condition stripper runs after duration stripper; both peel.
        let (peeled, ctx) =
            peel_clause("if you control a Forest, target creature gets +2/+2 until end of turn");
        assert_eq!(peeled, "target creature gets +2/+2");
        assert!(ctx.condition().is_some());
        assert_eq!(ctx.duration(), Some(&Duration::UntilEndOfTurn));
    }

    #[test]
    fn peel_each_opponent_may_strips_and_captures_scope() {
        let (peeled, ctx) = peel_clause("each opponent may sacrifice a creature");
        assert_eq!(peeled, "sacrifice a creature");
        assert!(ctx.optional);
        assert_eq!(ctx.may_implicit_player_scope, Some(PlayerFilter::Opponent));
        assert!(ctx.opponent_may_scope.is_none());
    }

    #[test]
    fn peel_each_player_may_put_strips_optional_and_all_scope() {
        let (peeled, ctx) = peel_clause(
            "each player may put an artifact, creature, enchantment, or land card from their hand onto the battlefield",
        );
        assert_eq!(
            peeled,
            "put an artifact, creature, enchantment, or land card from their hand onto the battlefield"
        );
        assert!(ctx.optional);
        assert_eq!(ctx.may_implicit_player_scope, Some(PlayerFilter::All));
    }

    #[test]
    fn peel_each_player_may_play_permission_is_not_generic_optional() {
        let text = "each player may play the card they exiled this way";
        let (peeled, ctx) = peel_clause(text);
        assert_eq!(peeled, text);
        assert!(!ctx.optional);
        assert!(ctx.may_implicit_player_scope.is_none());
    }

    #[test]
    fn peel_optional_slots_each_player_may_put() {
        let (is_optional, _, implicit_scope, rest) = peel_optional_slots(
            "each player may put a land card from their hand onto the battlefield",
        );
        assert!(is_optional);
        assert_eq!(implicit_scope, Some(PlayerFilter::All));
        assert_eq!(rest, "put a land card from their hand onto the battlefield");
    }

    #[test]
    fn peel_any_opponent_may_strips_and_captures_first_accept_scope() {
        let (peeled, ctx) = peel_clause("any opponent may pay {3}");
        assert_eq!(peeled, "pay {3}");
        assert!(ctx.optional);
        assert_eq!(ctx.opponent_may_scope, Some(OpponentMayScope::AnyOpponent));
    }

    #[test]
    fn peel_optional_slots_chunk_loop_beseech_cast_still_strips() {
        let (is_optional, _, _, rest) =
            peel_optional_slots("you may cast the exiled card without paying its mana cost");
        assert!(is_optional);
        assert_eq!(rest, "cast the exiled card without paying its mana cost");
    }

    /// CR 607.2a + CR 108.3 + CR 608.2d: every spelling of the linked-exile
    /// owner subject composes with the trailing "may " into the same per-owner
    /// optional scope, on both the chunk-loop entry (`peel_optional_slots`) and
    /// the clause shell (`peel_clause`). The subject grammar is the one the
    /// mandatory route uses, so a spelling cannot peel on one route only.
    #[test]
    fn peel_linked_exile_owner_may_captures_owner_scope_across_subjects() {
        for subject in [
            "the exiled card's owner",
            "the exiled cards' owners",
            "the owner of each card exiled with ~",
            "the owner of each card exiled with this saga",
        ] {
            let text = format!("{subject} may cast that card without paying its mana cost");

            let (is_optional, opponent_may_scope, implicit_scope, rest) =
                peel_optional_slots(&text);
            assert!(is_optional, "{subject}");
            assert_eq!(opponent_may_scope, None, "{subject}");
            assert_eq!(
                implicit_scope,
                Some(PlayerFilter::OwnersOfCardsExiledBySource),
                "{subject}"
            );
            assert_eq!(
                rest, "cast that card without paying its mana cost",
                "{subject}"
            );

            let (peeled, ctx) = peel_clause(&text);
            assert_eq!(
                peeled, "cast that card without paying its mana cost",
                "{subject}"
            );
            assert!(ctx.optional, "{subject}");
            assert_eq!(ctx.opponent_may_scope, None, "{subject}");
            assert_eq!(
                ctx.may_implicit_player_scope,
                Some(PlayerFilter::OwnersOfCardsExiledBySource),
                "{subject}"
            );
        }
    }

    /// CR 608.2d: the owner subject is optional only when "may" follows it. The
    /// mandatory form (Skyclave Apparition) is left for the player-scope subject
    /// peel, which owns it.
    #[test]
    fn peel_linked_exile_owner_without_may_is_not_optional() {
        let text = "the exiled card's owner creates an X/X blue Illusion creature token";
        let (is_optional, opponent_may_scope, implicit_scope, rest) = peel_optional_slots(text);
        assert!(!is_optional);
        assert_eq!(opponent_may_scope, None);
        assert_eq!(implicit_scope, None);
        assert_eq!(rest, text);
    }

    #[test]
    fn is_you_may_pay_to_end_effect_phrase_matches_body_and_full_clause() {
        assert!(is_you_may_pay_to_end_effect_phrase(
            "pay {u} to end this effect"
        ));
        assert!(is_you_may_pay_to_end_effect_phrase(
            "you may pay {u} to end this effect"
        ));
        assert!(!is_you_may_pay_to_end_effect_phrase(
            "you may pay {u} rather than pay this spell's mana cost"
        ));
    }

    /// CR 116.2c + CR 118.1: the NARROW absorption gate. Only a body the
    /// `SpecialAction` mana-pool contract can model is extracted; everything
    /// else must fall through to its existing lowering.
    #[test]
    fn parse_pay_to_end_effect_mana_cost_accepts_only_mana_bodies() {
        use crate::types::mana::{ManaCost, ManaCostShard};
        for (text, expected) in [
            (
                "You may pay {W} to end this effect.",
                ManaCost::Cost {
                    shards: vec![ManaCostShard::White],
                    generic: 0,
                },
            ),
            (
                "pay {1} to end this effect",
                ManaCost::Cost {
                    shards: vec![],
                    generic: 1,
                },
            ),
            (
                "You may pay {1}{U}{U} to end this effect.",
                ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
                    generic: 1,
                },
            ),
        ] {
            let (rest, cost) = parse_pay_to_end_effect_mana_cost(text)
                .unwrap_or_else(|e| panic!("{text:?} must be absorbed: {e:?}"));
            assert!(rest.is_empty(), "{text:?} must be consumed to eof");
            assert_eq!(cost, expected, "{text:?} must extract {expected:?}");
        }

        // Adjacent grammar: "this turn" is not "this effect".
        assert!(
            parse_pay_to_end_effect_mana_cost("you may pay {W} to end this turn").is_err(),
            "\"to end this turn\" is not the CR 116.2c termination clause"
        );
        // A non-mana cost the mana-pool contract cannot model.
        assert!(
            parse_pay_to_end_effect_mana_cost("you may pay 2 life to end this effect").is_err(),
            "CR 118.1: a life payment is not a `ManaCost` and must not be absorbed"
        );
    }

    /// The fail-closed asymmetry: the BROAD peel-blocklist recognizer must keep
    /// accepting the very body the NARROW extractor rejects, or the
    /// `YouMayBlocklist::ChunkLoop` carve-out stops firing for that shape and
    /// the clause is silently peeled into a generic optional effect.
    #[test]
    fn broad_recognizer_still_accepts_a_body_the_narrow_extractor_rejects() {
        let non_mana = "you may pay 2 life to end this effect";
        assert!(
            is_you_may_pay_to_end_effect_phrase(non_mana),
            "the peel blocklist must still recognize a non-mana termination cost"
        );
        assert!(
            parse_pay_to_end_effect_mana_cost(non_mana).is_err(),
            "…while absorption stays gated on the narrow extractor"
        );
        // N2: adjacent grammar is rejected by BOTH detectors.
        assert!(!is_you_may_pay_to_end_effect_phrase(
            "you may pay {w} to end this turn"
        ));
    }

    #[test]
    fn peel_optional_slots_chunk_loop_licid_pay_to_end_does_not_strip() {
        let text = "you may pay {U} to end this effect";
        let (is_optional, _, _, rest) = peel_optional_slots(text);
        assert!(
            !is_optional,
            "licid pay-to-end must keep full surface form, not become optional"
        );
        assert_eq!(rest, text);
        assert!(is_you_may_pay_to_end_effect_phrase(text));
        assert!(is_you_may_pay_to_end_effect_phrase(
            "pay {u} to end this effect"
        ));
    }

    #[test]
    fn peel_player_scope_each_opponent() {
        let (scope, rest) = peel_player_scope_subject("each opponent discards a card", false);
        assert_eq!(scope, Some(PlayerFilter::Opponent));
        assert_eq!(rest, "discard a card");
    }

    #[test]
    fn peel_player_scope_skips_per_grantee_play_permission() {
        let text = "each player may play the card they exiled this way";
        let (scope, rest) = peel_player_scope_subject(text, false);
        assert_eq!(scope, None);
        assert_eq!(rest, text);
        let (peeled, ctx) = peel_clause(text);
        assert!(ctx.player_scope.is_none());
        assert_eq!(peeled, text);
    }

    #[test]
    fn peel_for_each_prefix_strips_repeat_quantity() {
        let (qty, rest) = peel_for_each_prefix("for each creature you control, draw a card");
        assert!(qty.is_some());
        // CR 608.2c + CR 101.4: the peel carries the for-each timing.
        assert_eq!(
            qty.as_ref().map(RepeatCount::timing),
            Some(RepeatForTiming::SimultaneousInstances)
        );
        assert_eq!(rest, "draw a card");
    }

    #[test]
    fn peel_clause_combines_for_each_and_player_scope() {
        let (peeled, ctx) = peel_clause("for each opponent, each opponent loses 1 life");
        assert!(ctx.repeat_for.is_some());
        assert_eq!(
            ctx.repeat_for.as_ref().map(RepeatCount::timing),
            Some(RepeatForTiming::SimultaneousInstances)
        );
        assert_eq!(ctx.player_scope, Some(PlayerFilter::Opponent));
        assert_eq!(peeled, "lose 1 life");
    }
}

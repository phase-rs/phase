use std::collections::HashSet;

use crate::parser::oracle_nom::error::OracleError;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_while1};
use nom::character::complete::{space0, space1};
use nom::combinator::{all_consuming, opt, verify};
use nom::multi::separated_list1;
use nom::sequence::{delimited, preceded};
use nom::Parser;

use crate::types::ability::{
    AbilityDefinition, AbilityKind, CounterTriggerFilter, Duration, Effect, QuantityExpr,
    ReplacementDefinition, SubAbilityLink, TargetFilter, TriggerDefinition,
};
use crate::types::counter::CounterType;
use crate::types::replacements::ReplacementEvent;
use crate::types::triggers::TriggerMode;
use crate::types::zones::Zone;

use super::oracle_effect::parse_effect_chain_with_provenance;
use super::oracle_ir::history_provenance::Lowered;
use super::oracle_ir::replacement::ReplacementIr;
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_util::strip_reminder_text;

/// Parse a roman numeral to u32. Handles I(1) through XX(20).
///
/// Delegates to the shared `nom_primitives::parse_roman_numeral` combinator,
/// but requires the entire input to be a roman numeral (no trailing non-roman text).
#[cfg(test)]
pub(crate) fn parse_roman_numeral(s: &str) -> Option<u32> {
    let (rest, val) = nom_primitives::parse_roman_numeral(s).ok()?;
    // The original function required the entire string to be a roman numeral.
    // The nom combinator consumes all roman chars, so verify nothing else remains.
    if !rest.is_empty() {
        return None;
    }
    Some(val)
}

/// Parse a saga chapter line. Returns (chapter_numbers, effect_text).
/// Handles "I — effect", "I, II — effect", "III, IV, V — effect" (arbitrary-length lists).
///
/// Also strips the optional flavor-name (chapter title) interjection used on FIN
/// Summon sagas, FIN warden sagas, Weatherseed Treaty, etc.:
/// `"I — Crescent Fang — Search your library…"` → effect = `"Search your library…"`.
pub(crate) fn parse_chapter_line(line: &str) -> Option<(Vec<u32>, String)> {
    // Split the line around the first chapter-separator (em dash preferred, hyphen fallback).
    let (prefix, effect) = split_on_chapter_separator(line)?;

    let nums = parse_chapter_prefix(prefix)?;

    Some((nums, strip_chapter_title(effect.trim()).to_string()))
}

/// Parse the source-text prefix of a Saga chapter header.
///
/// Plain and comma-separated numeral headers are the historical form. Newer
/// cards may put a mixed-case Title Case chapter label after one numeral (for
/// example, `I Denial`), but that label must be structurally distinguishable
/// from ordinary prose such as `I LOVE Squirrels!`.
fn parse_chapter_prefix(prefix: &str) -> Option<Vec<u32>> {
    let prefix = prefix.trim();
    let mut numeral_list = all_consuming(separated_list1(
        delimited(space0, tag(","), space0),
        nom_primitives::parse_roman_numeral,
    ));
    if let Ok((_, nums)) = numeral_list.parse(prefix) {
        return Some(nums);
    }

    let mut labeled_numeral = all_consuming((
        nom_primitives::parse_roman_numeral,
        opt(preceded(space1, parse_title_case_label)),
    ));
    let (_, (num, _)) = labeled_numeral.parse(prefix).ok()?;
    Some(vec![num])
}

/// Parse a title-case label word. A word must start uppercase and continue in
/// lowercase, so all-uppercase prose cannot be mistaken for a chapter label.
fn parse_title_case_word(input: &str) -> crate::parser::oracle_nom::error::OracleResult<'_, &str> {
    verify(
        take_while1(|c: char| c.is_ascii_alphabetic()),
        |word: &str| {
            word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().skip(1).any(|c| c.is_ascii_lowercase())
                && word.chars().skip(1).all(|c| c.is_ascii_lowercase())
        },
    )
    .parse(input)
}

fn parse_title_case_label(
    input: &str,
) -> crate::parser::oracle_nom::error::OracleResult<'_, Vec<&str>> {
    separated_list1(space1, parse_title_case_word).parse(input)
}

/// Split a chapter line on its first chapter-separator (em dash `" — "` or hyphen
/// fallback `" - "`), returning `(prefix_before_separator, body_after_separator)`.
///
/// Uses `take_until` + `alt(tag,tag)` so the separator alternatives live in a single
/// composable combinator with structured `OracleError` diagnostics, rather than
/// chained `split_once` calls.
fn split_on_chapter_separator(line: &str) -> Option<(&str, &str)> {
    for sep in [" — ", " - "] {
        let parse =
            nom::bytes::complete::take_until::<_, _, OracleError<'_>>(sep).and(tag::<
                _,
                _,
                OracleError<'_>,
            >(sep));
        let mut parser = parse;
        if let Ok((body, (prefix, _))) = parser.parse(line) {
            return Some((prefix, body));
        }
    }
    None
}

/// Strip an optional chapter-title flavor-name prefix from a saga chapter effect.
///
/// Chapter titles (e.g. `"Crescent Fang"`, `"Jecht Beam"`, `"Domain"`) are purely
/// flavorful and have no game meaning. They appear as `"<Title> — <effect>"`
/// inside the chapter body, separated from the actual rules text by another em-dash.
///
/// Recognized by structure, not a name list: the prefix must be short, capitalized,
/// and free of sentence punctuation. Any effect that naturally contains an em-dash
/// would be highly unusual in Oracle text.
fn strip_chapter_title(effect: &str) -> &str {
    let Some((title, body)) = split_on_chapter_separator(effect) else {
        return effect;
    };
    let title = title.trim();
    // CR 700.2: a modal instruction ("Choose one —") is rules text, not a
    // flavor title. Keep it, so a same-line modal chapter ("I — Choose one —
    // • … • …") reaches the modal dispatch with its header, as a multi-line one
    // does. `parse_modal_header_ast` is the authority on what a modal header is.
    if crate::parser::oracle_modal::parse_modal_header_ast(
        title,
        Some(crate::types::ability::StackAbilityKind::Triggered),
    )
    .is_some()
    {
        return effect;
    }
    let normalized_title = title.trim_end_matches(['!', '?']).trim_end();
    let looks_like_title = !normalized_title.is_empty()
        && normalized_title.len() < 40
        && normalized_title
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        && !normalized_title.contains(['.', ',', ';', ':']);
    if looks_like_title {
        body.trim()
    } else {
        effect
    }
}

/// Returns `true` if `line` is a bullet-list continuation of the previous chapter's
/// body (e.g. a `"• Option A"` entry under a `"Choose one —"` chapter).
///
/// Trailing keyword lines (`"Flying"`, `"Menace"`, `"Trample, haste"`) on FIN Summon
/// sagas and Weatherseed-era Wardens are *not* continuations — they belong to the
/// creature's keyword set and must flow through the general dispatcher's keyword
/// extractor (priority 1b in `oracle.rs`).
fn is_chapter_body_continuation(line: &str) -> bool {
    let result: nom::IResult<&str, &str, OracleError<'_>> = alt((tag("•"), tag("·"))).parse(line);
    result.is_ok()
}

/// Return shape of [`parse_saga_chapters`]: source-line-tagged chapter triggers,
/// the `(line, ETB replacement)` pair, and the set of consumed line indices.
type SagaChaptersParse = (
    Vec<(usize, Lowered<TriggerDefinition>)>,
    (usize, ReplacementIr),
    HashSet<usize>,
);

/// CR 715: Parse all chapter lines from a Saga's Oracle text.
/// Returns (chapter_triggers, etb_replacement, consumed_line_indices).
pub(crate) fn parse_saga_chapters(lines: &[&str], _card_name: &str) -> SagaChaptersParse {
    // Each chapter carries its source line index so `parse_oracle_ir` can emit its
    // trigger(s) in printed source order (unit-4 c2). A multi-numeral chapter line
    // (CR 715.2c: "I, II — [Effect]") yields one trigger per numeral, all on the
    // SAME line; emitting them in numeral order gives ascending ordinals on the
    // shared `(first_line, start_byte)` key, i.e. correct printed order.
    let mut chapters: Vec<(Vec<u32>, String, usize)> = Vec::new();
    let mut consumed = HashSet::new();

    for (idx, &line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let stripped = strip_reminder_text(trimmed);
        if stripped.is_empty() {
            continue;
        }

        if let Some((nums, effect)) = parse_chapter_line(&stripped) {
            chapters.push((nums, effect, idx));
            consumed.insert(idx);
        } else if is_chapter_body_continuation(&stripped) && !chapters.is_empty() {
            // Multi-line chapter body: bullet-list continuation of previous chapter
            // (e.g. "I, II — Choose one —\n• Option A.\n• Option B.").
            chapters.last_mut().unwrap().1.push(' ');
            chapters.last_mut().unwrap().1.push_str(&stripped);
            consumed.insert(idx);
        }
        // Any other non-chapter line (trailing keyword like "Flying" on FIN Summon
        // sagas, or the reminder paragraph) is left for the general dispatcher.
    }

    let mut triggers = Vec::new();
    for (nums, effect_text, line_idx) in &chapters {
        for &n in nums {
            // CR 701.38 (Council's-dilemma / Will-of-the-council vote): a saga
            // chapter may itself be a vote (Trial of a Time Lord IV: "Starting
            // with you, each player votes for innocent or guilty. If guilty
            // gets more votes, ..."). The vote dispatcher recognizes the entire
            // opener + outcome clauses as one synthesized Vote effect; chain
            // parsing would mis-split the opener and leave the outcome clauses
            // Unimplemented. Try it first, mirroring the spell-line dispatch in
            // `oracle.rs`.
            let history;
            let mut execute = match crate::parser::oracle_vote::parse_vote_block_with_provenance(
                effect_text,
                AbilityKind::Spell,
            ) {
                Some(lowered) => {
                    history = lowered.history;
                    lowered.value
                }
                // CR 700.2 + CR 700.2b: a chapter whose body is a modal
                // head followed by a bulleted option list ("Choose one —
                // • … • …", Life of Toshiro Umezawa I/II; "Choose one at
                // random —", Summon: Magus Sisters I/II/III) is a MODAL
                // triggered ability — a chapter ability is a triggered
                // ability (CR 715.2b), and its controller chooses the
                // mode(s) as it goes on the stack. The bullet lines were
                // space-joined into this body by the continuation branch
                // above, so the option list arrives inline; chain parsing
                // would execute every bullet sequentially instead of one
                // chosen mode. Try it before `parse_effect_chain`, mirroring
                // the vote dispatch directly above.
                //
                // CR 715.2 + CR 715.2b: the modes are a triggered ability's
                // body, so they parse in trigger context, as the trigger
                // modal path's modes do. The chapter head establishes no
                // self-reference host or event-object antecedent, so every
                // other context field stays at its default.
                None => {
                    let lowered = crate::parser::oracle_modal::try_parse_inline_modal_ability_with_provenance(
                    effect_text,
                    &crate::parser::oracle_ir::context::ParseContext {
                        in_trigger: true,
                        ..Default::default()
                    },
                )
                    .unwrap_or_else(|| parse_effect_chain_with_provenance(effect_text, AbilityKind::Spell));
                    history = lowered.history;
                    lowered.value
                }
            };
            // CR 611.2a + CR 715.2b: A chapter ability that grants an ability with no
            // explicit duration in its Oracle text creates a continuous effect that
            // lasts until the end of the game. The general-purpose `try_parse_gain_quoted_ability`
            // path defaults to `UntilEndOfTurn` (correct for pump-spell sub-effects like
            // "target creature gains flying"), but a chapter grant that states no
            // duration gets its CR 611.2a lifetime instead: while the Saga is on the
            // battlefield for a grant to the Saga itself (Urza's Saga: "I — This Saga
            // gains '{T}: Add {C}.'"), and until the end of the game for a grant to
            // other objects. See `apply_duration_free_lifetime`.
            promote_grant_duration_for_chapter(&mut execute);
            // CR 603.3c + CR 700.2b: a "you may choose one —" chapter lets the
            // controller choose no mode. The resolving execute ability already
            // carries the flag; stamp the definition too, as the block-level
            // modal lowering does, so coverage and card-data export see it.
            let optional = execute.modal.is_some() && execute.optional;
            let mut trigger = TriggerDefinition::new(TriggerMode::CounterAdded)
                .valid_card(TargetFilter::SelfRef)
                .counter_filter(CounterTriggerFilter {
                    counter_type: crate::types::counter::CounterType::Lore,
                    threshold: Some(n),
                })
                // CR 715.2: this trigger came from an actual chapter symbol, so
                // record the numeral. Consumers that need "is this a chapter
                // ability, and which one" read this rather than inferring it
                // from the lore threshold above.
                .saga_chapter(n)
                .execute(execute)
                .trigger_zones(vec![Zone::Battlefield])
                .description(format!("Chapter {n}"));
            if optional {
                trigger = trigger.optional();
            }
            triggers.push((
                *line_idx,
                Lowered {
                    value: trigger,
                    history,
                },
            ));
        }
    }

    // CR 715.3a: As a Saga enters the battlefield, its controller puts a lore counter on it.
    //
    // Provenance convention for a SYNTHESIZED rule item: the source text is the
    // definition's own description. CR 715.3a prints no line — the rule applies
    // from the subtype alone — so there is no Oracle slice to cite. Naming the
    // first chapter's line instead would be a lie the anchor already tempts us
    // into: `etb_line` points there for ordering, but the chapter-I trigger owns
    // that text. A synthetic label cannot be located in the Oracle text, which is
    // the honest answer for an item that was never printed.
    const ETB_SYNTHETIC_SOURCE: &str = "Saga ETB lore counter";
    let etb_replacement = ReplacementDefinition::new(ReplacementEvent::Moved)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::PutCounter {
                counter_type: CounterType::Lore,
                count: QuantityExpr::Fixed { value: 1 },
                target: TargetFilter::SelfRef,
            },
        ))
        .valid_card(TargetFilter::SelfRef)
        .destination_zone(Zone::Battlefield)
        .description(ETB_SYNTHETIC_SOURCE.to_string());
    let etb_replacement = ReplacementIr::from_definition(ETB_SYNTHETIC_SOURCE, etb_replacement);

    // CR 715.3a: the ETB lore-counter replacement has no printed line of its own;
    // anchor it at the FIRST chapter's line so it emits at/near the front of the
    // document (preserving today's `replacements[0]` position). Falls back to line
    // 0 for a degenerate Saga with no parsed chapters.
    let etb_line = chapters.first().map_or(0, |(_, _, idx)| *idx);

    (triggers, (etb_line, etb_replacement), consumed)
}

/// Check if a line is a saga chapter (e.g. "I —", "II —", "III —").
pub(crate) fn is_saga_chapter(lower: &str) -> bool {
    parse_chapter_line(lower).is_some()
}

/// CR 611.2a + CR 715.2b: When a Saga chapter grants an ability with no
/// stated duration, the grant gets its CR 611.2a lifetime: while the Saga is on
/// the battlefield for a grant to the Saga itself ("This Saga gains 'X.'",
/// `UntilHostLeavesPlay`, cleaned up at zone exit by `prune_host_left_effects`),
/// until the end of the game for a grant to other objects (see
/// `apply_duration_free_lifetime`).
///
/// A continuous effect "lasts as long as stated by the spell or ability
/// creating it", so each grant is judged by the duration ITS OWN clause states,
/// which the effect-chain parser records on that clause's definition
/// (`AbilityDefinition::duration`, set for a leading "Until end of turn, …" as
/// for a trailing "… until end of turn"). Every clause of the chain is visited:
/// an earlier instruction neither shields a later duration-free grant nor lends
/// it a duration (see `promote_duration_free_grants` for which later grants are
/// promoted). Roar of the Fifth People IV ("… gain double strike and trample
/// until end of turn.") and Firja's Retribution II ("Until end of turn, Angels
/// you control gain …") keep their stated duration.
fn promote_grant_duration_for_chapter(execute: &mut AbilityDefinition) {
    // CR 700.2 + CR 611.2a: a MODAL chapter's root is a mode-dispatch marker that
    // grants nothing on its own; any granted ability lives in the chosen mode,
    // and each mode's chain is judged clause by clause the same way.
    if execute.modal.is_some() {
        for mode in execute.mode_abilities.iter_mut() {
            promote_duration_free_grants(mode);
        }
        return;
    }
    promote_duration_free_grants(execute);
}

/// Give the `GenericEffect` grants in `ability`'s chain whose own clause
/// states no duration their CR 611.2a lifetime (see
/// `promote_grant_duration_for_chapter` and `apply_duration_free_lifetime`).
///
/// The chain's root is judged on the root clause's recorded duration. A LATER
/// clause is judged the same way when it is its own instruction, which the
/// parser links as a `SequentialSibling` (Victory of the Pyrohammer I's
/// "Victory of the Pyrohammer gains …"). A clause carrying a duration on its
/// effect ("… can't be blocked this turn") states its own lifetime and is left
/// as parsed.
///
/// A `ContinuationStep` is ambiguous here: it is either a conjunct of an
/// earlier clause, whose leading "Until end of turn, … and …" the parser does
/// not distribute onto it (World War Hulk III's "… and it gains trample"), or a
/// separate sentence the parser relinked because it depends on the earlier one.
/// For a grant to the Saga the two readings differ (end of turn, or while the
/// Saga remains), and the chain doesn't say which, so that grant is an explicit
/// gap rather than a guess; no printed Saga has it.
///
/// A continuation grant to other objects is decided by its governing clause:
/// the clauses of the instruction it continues, back to the root or the last
/// `SequentialSibling`. If one of them states a duration (Hulk III's leading
/// "Until end of turn"), the grant is left as parsed and expires with it
/// through the GenericEffect resolver's end-of-turn fallback
/// (effects/effect.rs). If none does, nothing states a duration for the grant,
/// so it lasts until the end of the game (CR 611.2a), as a grant to other
/// objects does anywhere else in the chain.
fn promote_duration_free_grants(ability: &mut AbilityDefinition) {
    if ability.duration.is_none() {
        apply_duration_free_lifetime(&mut ability.effect);
    }
    let mut instruction_states_duration = ability.duration.is_some();
    let mut node = ability.sub_ability.as_deref_mut();
    while let Some(sub) = node {
        instruction_states_duration = match sub.sub_link {
            SubAbilityLink::SequentialSibling => sub.duration.is_some(),
            SubAbilityLink::ContinuationStep => {
                instruction_states_duration || sub.duration.is_some()
            }
        };
        if sub.duration.is_none() {
            match (sub.sub_link, duration_free_grant_recipients(&sub.effect)) {
                (_, None) => {}
                (SubAbilityLink::SequentialSibling, Some(_)) => {
                    apply_duration_free_lifetime(&mut sub.effect);
                }
                (SubAbilityLink::ContinuationStep, Some(GrantRecipients::Others)) => {
                    if !instruction_states_duration {
                        apply_duration_free_lifetime(&mut sub.effect);
                    }
                }
                (
                    SubAbilityLink::ContinuationStep,
                    Some(GrantRecipients::Saga | GrantRecipients::Undetermined),
                ) => {
                    *sub.effect = Effect::unimplemented(
                        "saga_continuation_self_grant_duration",
                        "a duration-free grant to this Saga continuing an earlier clause",
                    );
                }
            }
        }
        node = sub.sub_ability.as_deref_mut();
    }
}

/// Who a chapter's `GenericEffect` grant affects.
#[derive(Clone, Copy, PartialEq, Eq)]
enum GrantRecipients {
    /// Every static affects the Saga itself (`SelfRef`).
    Saga,
    /// Every static affects some other object or set named by its filter.
    Others,
    /// A mix of the two, or a static with no `affected` filter.
    Undetermined,
}

fn grant_recipients(
    static_abilities: &[crate::types::ability::StaticDefinition],
) -> GrantRecipients {
    let is_saga = |def: &crate::types::ability::StaticDefinition| {
        matches!(def.affected, Some(TargetFilter::SelfRef))
    };
    if static_abilities.iter().all(is_saga) {
        GrantRecipients::Saga
    } else if static_abilities
        .iter()
        .all(|def| def.affected.is_some() && !is_saga(def))
    {
        GrantRecipients::Others
    } else {
        GrantRecipients::Undetermined
    }
}

/// The recipients of a `GenericEffect` grant whose effect carries no duration,
/// or `None` for any other effect.
fn duration_free_grant_recipients(effect: &Effect) -> Option<GrantRecipients> {
    match effect {
        Effect::GenericEffect {
            duration: None,
            static_abilities,
            ..
        } if !static_abilities.is_empty() => Some(grant_recipients(static_abilities)),
        _ => None,
    }
}

/// CR 611.2a: "If no duration is stated, it lasts until the end of the game."
/// Called only for a clause that states no duration of its own, on a
/// `GenericEffect` whose duration is the parser default (`UntilEndOfTurn` or
/// `None`).
///
/// - A grant to the Saga itself lasts while the Saga is on the battlefield:
///   the Saga that leaves is a new object (CR 400.7), so `UntilHostLeavesPlay`
///   is exactly its lifetime.
/// - A grant to other objects (The Bears of Littjara II's "Any number of target
///   Shapeshifter creatures you control have base power and toughness 4/4")
///   lasts until the end of the game, `Duration::Permanent`, and outlives the
///   Saga.
/// - A grant mixing the two, or one with no `affected` filter, has no single
///   lifetime here and is an explicit gap. No printed Saga has it.
fn apply_duration_free_lifetime(effect: &mut Effect) {
    let Effect::GenericEffect {
        duration,
        static_abilities,
        ..
    } = effect
    else {
        return;
    };
    if !matches!(duration, None | Some(Duration::UntilEndOfTurn)) || static_abilities.is_empty() {
        return;
    }
    match grant_recipients(static_abilities) {
        GrantRecipients::Saga => *duration = Some(Duration::UntilHostLeavesPlay),
        GrantRecipients::Others => *duration = Some(Duration::Permanent),
        GrantRecipients::Undetermined => {
            *effect = Effect::unimplemented(
                "saga_grant_duration_recipients",
                "a duration-free chapter grant whose recipients have no single lifetime",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_reminder_view_keeps_chapter_indices_and_following_rules() {
        let oracle = "(As this Saga enters and after your draw\nstep, add a lore counter. Sacrifice after III.)\nI — Draw two cards, then discard two cards.\nII — Return up to one target artifact, instant, or sorcery card from your graveyard to your hand.\nIII — Choose up to two target cards in graveyards. The owners of those cards shuffle them into their libraries.";
        let view = super::super::oracle_util::mask_multiline_reminder_text(oracle);
        let lines: Vec<_> = view.lines().collect();
        let (chapters, _, consumed) = parse_saga_chapters(&lines, "Those Old Scientists");
        assert_eq!(
            chapters.iter().map(|(line, _)| *line).collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
        assert_eq!(consumed, HashSet::from([2, 3, 4]));
        let view = super::super::oracle_util::mask_multiline_reminder_text("(Nested (reminder)\ntext)\nI — Choose one —\n• Draw a card.\n• You gain 2 life.\nFlying");
        let lines: Vec<_> = view.lines().collect();
        let (chapters, _, consumed) = parse_saga_chapters(&lines, "Modal chapter fixture");
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].0, 2);
        assert!(consumed.contains(&3) && consumed.contains(&4));
        assert!(!consumed.contains(&5));
    }

    /// u4-c2 test shim: map the source-line-tagged preprocessor return back to the
    /// bare-def shape the existing assertions read.
    fn saga_test_chapters(
        lines: &[&str],
        name: &str,
    ) -> (
        Vec<TriggerDefinition>,
        ReplacementDefinition,
        std::collections::HashSet<usize>,
    ) {
        let (triggers, (_, etb), consumed) = parse_saga_chapters(lines, name);
        (
            triggers.into_iter().map(|(_, t)| t.value).collect(),
            etb.definition,
            consumed,
        )
    }
    use crate::types::ability::{
        ContinuousModification, ControllerRef, FilterProp, PtValue, TargetSelectionMode, TypeFilter,
    };

    /// CR 700.2: "An ability is modal if it has two or more options in a
    /// bulleted list preceded by instructions for a player to choose."
    /// CR 715.2b: a Saga chapter ability is a triggered ability, so CR 700.2b
    /// governs it — the mode is chosen as the chapter ability is put on the stack.
    ///
    /// `is_chapter_body_continuation` folds the `•` lines into the chapter body,
    /// so the modal head has to be recognized from the *joined inline* body.
    /// Until it was, every bullet resolved sequentially: the +1/+1 counters were
    /// silently dropped and "You gain 3 life" resolved on all three chapters.
    #[test]
    fn saga_chapter_with_random_modal_head_makes_each_bullet_a_mode() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)",
            "I, II, III \u{2014} Choose one at random \u{2014}",
            "\u{2022} Combine Powers! \u{2014} Put three +1/+1 counters on target creature.",
            "\u{2022} Defense! \u{2014} Put a shield counter on target creature. You gain 3 life.",
            "\u{2022} Fight! \u{2014} This creature fights up to one target creature an opponent controls.",
            "Haste",
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Summon: Magus Sisters");

        assert_eq!(
            triggers.len(),
            3,
            "I, II, III should produce one chapter trigger each"
        );

        for trigger in &triggers {
            let execute = trigger.execute.as_deref().expect("chapter has an ability");
            let modal = execute
                .modal
                .as_ref()
                .expect("bulleted chapter body is modal (CR 700.2)");
            assert_eq!(modal.mode_count, 3, "three bullets are three modes");
            assert_eq!((modal.min_choices, modal.max_choices), (1, 1));
            // CR 700.2b override: "at random" replaces controller choice.
            assert_eq!(modal.selection, TargetSelectionMode::Random);
            assert_eq!(execute.mode_abilities.len(), 3);

            // Positive reach guard: each bullet lowered into its own mode with
            // the effect it prints, rather than into a shared sequential chain.
            assert!(
                matches!(
                    &*execute.mode_abilities[0].effect,
                    Effect::PutCounter { counter_type, count, .. }
                        if *counter_type == CounterType::Plus1Plus1
                            && *count == QuantityExpr::Fixed { value: 3 }
                ),
                "mode 1 puts three +1/+1 counters, got {:?}",
                execute.mode_abilities[0].effect
            );
            assert!(
                matches!(
                    &*execute.mode_abilities[1].effect,
                    Effect::PutCounter { counter_type, count, .. }
                        if *counter_type == CounterType::Shield
                            && *count == QuantityExpr::Fixed { value: 1 }
                ),
                "mode 2 puts a shield counter, got {:?}",
                execute.mode_abilities[1].effect
            );
            assert!(
                matches!(*execute.mode_abilities[2].effect, Effect::Fight { .. }),
                "mode 3 fights, got {:?}",
                execute.mode_abilities[2].effect
            );

            // The misprice this fixes: "You gain 3 life" belongs to mode 2 only.
            // Before the modal head was recognized it sat in the chapter's own
            // chain, so all three chapters gained 3 life unconditionally.
            assert!(
                !chain_contains_gain_life(execute),
                "chapter root must not gain life outside a chosen mode"
            );
            assert!(
                chain_contains_gain_life(&execute.mode_abilities[1]),
                "mode 2 gains 3 life as a follow-on effect"
            );

            // The modal marker is inert, so the chapter grant-duration promoter
            // must leave it alone rather than stamping a duration on it.
            assert!(
                matches!(
                    *execute.effect,
                    Effect::GenericEffect { duration: None, .. }
                ),
                "modal marker stays undated, got {:?}",
                execute.effect
            );
        }
    }

    /// The other half of the class: a Saga whose modal chapters use *plain*
    /// bullets and are followed by a further chapter. Guards both the
    /// non-random (CR 700.2a/700.2b) chooser default and against the bullet
    /// consumption running past the modal block into chapter III.
    #[test]
    fn saga_modal_chapter_bullets_stop_before_the_next_chapter() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            "I, II \u{2014} Choose one \u{2014}",
            "\u{2022} Target creature gets +2/+2 until end of turn.",
            "\u{2022} Target creature gets -1/-1 until end of turn.",
            "\u{2022} You gain 2 life.",
            "III \u{2014} Exile this Saga, then return it to the battlefield transformed under your control.",
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Life of Toshiro Umezawa");

        assert_eq!(triggers.len(), 3, "chapters I, II and III each trigger");

        for trigger in triggers.iter().take(2) {
            let execute = trigger.execute.as_deref().expect("chapter has an ability");
            let modal = execute
                .modal
                .as_ref()
                .expect("chapters I and II are modal (CR 700.2)");
            assert_eq!(modal.mode_count, 3);
            // CR 700.2a: absent an override, the controller chooses.
            assert_eq!(modal.selection, TargetSelectionMode::Chosen);
            assert_eq!(execute.mode_abilities.len(), 3);
        }

        // Chapter III is its own chapter, not a fourth mode of the block above.
        let third = triggers[2]
            .execute
            .as_deref()
            .expect("chapter III has an ability");
        assert!(
            third.modal.is_none(),
            "chapter III is not modal, got {:?}",
            third.modal
        );
        assert!(
            matches!(*third.effect, Effect::ChangeZone { .. }),
            "chapter III still exiles the Saga, got {:?}",
            third.effect
        );
    }

    /// Anti-widening control: a chapter whose em-dash is a flavor title, not a
    /// modal head, must keep lowering as a plain effect chain. CR 700.2 requires
    /// an instruction to choose, which this body has not got.
    #[test]
    fn saga_chapter_without_a_choose_instruction_is_not_modal() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            "I \u{2014} Draw a card.",
            "II \u{2014} You gain 2 life.",
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Control Saga");

        assert_eq!(triggers.len(), 2);
        for trigger in &triggers {
            let execute = trigger.execute.as_deref().expect("chapter has an ability");
            assert!(
                execute.modal.is_none(),
                "plain chapter body must not become modal, got {:?}",
                execute.modal
            );
            assert!(execute.mode_abilities.is_empty());
        }
        // Positive reach guard for this control: the chapters really did parse,
        // so `modal.is_none()` above is measuring a parsed chapter and not a
        // silent failure to produce one.
        let second = triggers[1].execute.as_deref().expect("chapter II parsed");
        assert!(
            chain_contains_gain_life(second),
            "chapter II still gains life, got {:?}",
            second.effect
        );
    }

    /// Duration of mode `index`'s `GenericEffect`. Panics (the reach guard) when
    /// the mode did not lower to a `GenericEffect`, so the duration assertions
    /// can't pass vacuously on some other effect shape.
    fn mode_generic_effect_duration(execute: &AbilityDefinition, index: usize) -> Option<Duration> {
        match &*execute.mode_abilities[index].effect {
            Effect::GenericEffect { duration, .. } => duration.clone(),
            other => panic!("mode {index} must lower to a GenericEffect grant, got {other:?}"),
        }
    }

    /// Parse a one-chapter modal saga with `bullets` and return the duration of
    /// the "until end of turn" mode and of the duration-free grant.
    fn modal_chapter_durations(
        bullets: [&str; 2],
        explicit_index: usize,
    ) -> (Option<Duration>, Option<Duration>) {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            "I \u{2014} Choose one \u{2014}",
            bullets[0],
            bullets[1],
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
        let execute = triggers[0]
            .execute
            .as_deref()
            .expect("chapter has an ability");
        assert!(execute.modal.is_some(), "chapter must be modal");
        (
            mode_generic_effect_duration(execute, explicit_index),
            mode_generic_effect_duration(execute, 1 - explicit_index),
        )
    }

    const EXPLICIT_GRANT_MODE: &str =
        "\u{2022} This Saga gains \"{T}: Add {C}.\" until end of turn.";
    const BARE_GRANT_MODE: &str = "\u{2022} This Saga gains \"{T}: Add {R}.\"";

    /// CR 611.2a + CR 700.2: each mode of a modal chapter is judged on its own
    /// printed text. With the "until end of turn" mode FIRST, the joined chapter
    /// ends without a suffix; that must not promote the explicit mode.
    #[test]
    fn modal_chapter_keeps_an_explicit_duration_before_a_bare_mode() {
        let (explicit, bare) = modal_chapter_durations([EXPLICIT_GRANT_MODE, BARE_GRANT_MODE], 0);
        assert_eq!(explicit, Some(Duration::UntilEndOfTurn));
        assert_eq!(bare, Some(Duration::UntilHostLeavesPlay));
    }

    /// CR 611.2a + CR 700.2: with the "until end of turn" mode LAST, the joined
    /// chapter ends with a suffix; that must not shield the bare grant from
    /// promotion.
    #[test]
    fn modal_chapter_promotes_a_bare_mode_before_an_explicit_duration() {
        let (explicit, bare) = modal_chapter_durations([BARE_GRANT_MODE, EXPLICIT_GRANT_MODE], 1);
        assert_eq!(explicit, Some(Duration::UntilEndOfTurn));
        assert_eq!(bare, Some(Duration::UntilHostLeavesPlay));
    }

    /// CR 611.2a: a grant's stated duration is read from the grant's own clause.
    /// A later instruction in the same mode ("… until end of turn. Draw a card.")
    /// must not hide it; a bare grant followed by an instruction that states a
    /// duration must not borrow it.
    #[test]
    fn modal_chapter_reads_the_duration_from_the_grant_clause() {
        let (explicit, bare) = modal_chapter_durations(
            [
                "\u{2022} This Saga gains \"{T}: Add {C}.\" until end of turn. Draw a card.",
                "\u{2022} This Saga gains \"{T}: Add {R}.\" Target creature gets +1/+1 until end of turn.",
            ],
            0,
        );
        assert_eq!(
            explicit,
            Some(Duration::UntilEndOfTurn),
            "the grant states until end of turn; the later sentence must not hide it"
        );
        assert_eq!(
            bare,
            Some(Duration::UntilHostLeavesPlay),
            "the grant states no duration; a later clause's must not shield it"
        );
    }

    /// The non-modal chapter path reads the same grant clause.
    #[test]
    fn chapter_reads_the_duration_from_the_grant_clause() {
        for (body, expected) in [
            (
                "I \u{2014} This Saga gains \"{T}: Add {C}.\" until end of turn. Draw a card.",
                Duration::UntilEndOfTurn,
            ),
            (
                "I \u{2014} This Saga gains \"{T}: Add {C}.\" Target creature gets +1/+1 until end of turn.",
                Duration::UntilHostLeavesPlay,
            ),
        ] {
            let lines = vec![
                "(As this Saga enters and after your draw step, add a lore counter.)",
                body,
            ];
            let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
            let execute = triggers[0]
                .execute
                .as_deref()
                .expect("chapter has an ability");
            match &*execute.effect {
                Effect::GenericEffect { duration, .. } => {
                    assert_eq!(duration.clone(), Some(expected.clone()), "{body}")
                }
                other => panic!("{body}: the grant must lower to a GenericEffect, got {other:?}"),
            }
        }
    }

    /// CR 700.2: a modal chapter printed on ONE line ("I — Choose one — • … •
    /// …") keeps its "Choose one" instruction through chapter-title stripping,
    /// so it becomes a modal ability exactly as the multi-line form does (the
    /// control). Parsed through the full `parse_oracle_text` pipeline.
    #[test]
    fn same_line_modal_chapter_keeps_its_modal_header() {
        let reminder = "(As this Saga enters and after your draw step, add a lore counter.)";
        for (form, chapter) in [
            (
                "same line",
                "I \u{2014} Choose one \u{2014} \u{2022} Draw a card. \u{2022} You gain 2 life.",
            ),
            (
                "multi-line",
                "I \u{2014} Choose one \u{2014}\n\u{2022} Draw a card.\n\u{2022} You gain 2 life.",
            ),
        ] {
            let parsed = crate::parser::oracle::parse_oracle_text(
                &format!("{reminder}\n{chapter}"),
                "Header Saga",
                &[],
                &["Enchantment".to_string()],
                &["Saga".to_string()],
            );
            let execute = parsed
                .triggers
                .iter()
                .find(|trigger| trigger.saga_chapter == Some(1))
                .and_then(|trigger| trigger.execute.as_deref())
                .unwrap_or_else(|| panic!("{form}: chapter I has an ability"));
            let modal = execute
                .modal
                .as_ref()
                .unwrap_or_else(|| panic!("{form}: the chapter must be modal"));
            assert_eq!(modal.mode_count, 2, "{form}: two bullets are two modes");
            assert!(
                !chain_contains_gain_life(execute),
                "{form}: the life gain belongs to its mode, not the chapter root"
            );
        }
    }

    /// CR 603.3c + CR 700.2b: "You may choose one —" lets the controller choose
    /// no mode, so the chapter's resolving ability and its trigger are marked
    /// optional (the engine's model of that decline), while `min_choices` stays
    /// 1. The plain "Choose one —" chapter is the control.
    #[test]
    fn you_may_choose_one_chapter_is_optional() {
        for (header, optional) in [
            ("I \u{2014} You may choose one \u{2014}", true),
            ("I \u{2014} Choose one \u{2014}", false),
        ] {
            let lines = vec![
                "(As this Saga enters and after your draw step, add a lore counter.)",
                header,
                "\u{2022} Draw a card.",
                "\u{2022} You gain 2 life.",
            ];
            let (triggers, _, _) = saga_test_chapters(&lines, "Optional Saga");
            let execute = triggers[0]
                .execute
                .as_deref()
                .expect("chapter has an ability");
            let modal = execute
                .modal
                .as_ref()
                .unwrap_or_else(|| panic!("{header}: chapter must be modal"));
            assert_eq!(modal.min_choices, 1, "{header}: min_choices stays 1");
            assert_eq!(execute.optional, optional, "{header}: execute.optional");
            assert_eq!(triggers[0].optional, optional, "{header}: trigger.optional");
        }
    }

    /// CR 715.2 + CR 715.2b: a modal chapter's modes are the body of a
    /// triggered ability, so a trigger-only clause in a mode parses in trigger
    /// context. Parsed through the full `parse_oracle_text` pipeline.
    /// No printed modal Saga chapter carries such a clause (the census finds
    /// only Life of Toshiro Umezawa and Summon: Magus Sisters, neither of which
    /// does), so the chapter is synthetic; the clause is the trigger-gated
    /// "that permanent or player" damage recipient. This is a parse-level
    /// witness only: a chapter's lore-counter event supplies no event target, so
    /// at runtime this synthetic mode deals no damage (measured).
    #[test]
    fn modal_chapter_modes_parse_in_trigger_context() {
        let oracle = "(As this Saga enters and after your draw step, add a lore counter.)\n\
            I \u{2014} Choose one \u{2014}\n\
            \u{2022} This Saga deals 2 damage to that permanent or player.\n\
            \u{2022} You gain 2 life.";
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            "Trigger Context Saga",
            &[],
            &["Enchantment".to_string()],
            &["Saga".to_string()],
        );
        let execute = parsed
            .triggers
            .iter()
            .find(|trigger| trigger.saga_chapter == Some(1))
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("chapter I has an ability");
        assert!(execute.modal.is_some(), "chapter I must be modal");
        // Reach guard: the mode really lowered to damage.
        let Effect::DealDamage { target, .. } = &*execute.mode_abilities[0].effect else {
            panic!(
                "mode 1 must deal damage, got {:?}",
                execute.mode_abilities[0].effect
            );
        };
        assert_eq!(
            *target,
            TargetFilter::EventTarget,
            "the trigger-only recipient must bind the event target"
        );
    }

    /// Walk an ability's effect and its `sub_ability` chain looking for a
    /// life-gain effect. Chapter bodies chain follow-on effects through
    /// `sub_ability`, so a root-only check would miss them.
    fn chain_contains_gain_life(ability: &AbilityDefinition) -> bool {
        if matches!(*ability.effect, Effect::GainLife { .. }) {
            return true;
        }
        ability
            .sub_ability
            .as_deref()
            .is_some_and(chain_contains_gain_life)
    }

    #[test]
    fn parse_roman_numeral_range() {
        assert_eq!(parse_roman_numeral("I"), Some(1));
        assert_eq!(parse_roman_numeral("ii"), Some(2));
        assert_eq!(parse_roman_numeral("III"), Some(3));
        assert_eq!(parse_roman_numeral("IV"), Some(4));
        assert_eq!(parse_roman_numeral("v"), Some(5));
        assert_eq!(parse_roman_numeral("VI"), Some(6));
        assert_eq!(parse_roman_numeral("VII"), Some(7));
        assert_eq!(parse_roman_numeral("VIII"), Some(8));
        assert_eq!(parse_roman_numeral("IX"), Some(9));
        assert_eq!(parse_roman_numeral("X"), Some(10));
        assert_eq!(parse_roman_numeral("XI"), Some(11));
        assert_eq!(parse_roman_numeral("XII"), Some(12));
        assert_eq!(parse_roman_numeral("XIV"), Some(14));
        assert_eq!(parse_roman_numeral("XV"), Some(15));
        assert_eq!(parse_roman_numeral("XX"), Some(20));
        // Non-roman characters return None
        assert_eq!(parse_roman_numeral("ABC"), None);
    }

    #[test]
    fn parse_chapter_line_single() {
        let (nums, effect) = parse_chapter_line("I — Draw a card.").unwrap();
        assert_eq!(nums, vec![1]);
        assert_eq!(effect, "Draw a card.");
    }

    #[test]
    fn parse_chapter_line_labeled_single_numeral() {
        for (line, expected_num, expected_effect) in [
            (
                "I Denial — Until your next turn, noncreature spells cost {2} more to cast.",
                1,
                "Until your next turn, noncreature spells cost {2} more to cast.",
            ),
            (
                "V Acceptance — The next spell you cast has epic.",
                5,
                "The next spell you cast has epic.",
            ),
        ] {
            let (nums, effect) = parse_chapter_line(line).unwrap();
            assert_eq!(nums, vec![expected_num], "{line}");
            assert_eq!(effect, expected_effect, "{line}");
        }

        assert!(parse_chapter_line(
            "I LOVE Squirrels! — {1}{G}{G}{G}: Create X 1/1 green Squirrel creature tokens, where X is the number of Squirrels you control."
        )
        .is_none());
    }

    #[test]
    fn parse_chapter_line_multi() {
        let (nums, effect) = parse_chapter_line("I, II — Target creature gets +2/+0.").unwrap();
        assert_eq!(nums, vec![1, 2]);
        assert_eq!(effect, "Target creature gets +2/+0.");
    }

    #[test]
    fn parse_chapter_line_hyphen_fallback() {
        let (nums, effect) = parse_chapter_line("III - Destroy target creature.").unwrap();
        assert_eq!(nums, vec![3]);
        assert_eq!(effect, "Destroy target creature.");
    }

    #[test]
    fn parse_chapter_line_strips_flavor_title() {
        // FIN Summon saga pattern: "I — Crescent Fang — Search your library…"
        let (nums, effect) =
            parse_chapter_line("I — Crescent Fang — Search your library for a basic land card.")
                .unwrap();
        assert_eq!(nums, vec![1]);
        assert_eq!(effect, "Search your library for a basic land card.");

        // Multi-chapter with title: "I, II — Jecht Beam — Each opponent discards a card."
        let (nums, effect) =
            parse_chapter_line("I, II — Jecht Beam — Each opponent discards a card.").unwrap();
        assert_eq!(nums, vec![1, 2]);
        assert_eq!(effect, "Each opponent discards a card.");

        // Single-word title: Weatherseed Treaty "III — Domain — Target creature…"
        let (nums, effect) =
            parse_chapter_line("III — Domain — Target creature you control gets +X/+X.").unwrap();
        assert_eq!(nums, vec![3]);
        assert_eq!(effect, "Target creature you control gets +X/+X.");

        // FIN Summon titles can carry emphatic punctuation.
        let (nums, effect) = parse_chapter_line(
            "I, II, III, IV — Stampede! — Other creatures you control get +1/+0 until end of turn.",
        )
        .unwrap();
        assert_eq!(nums, vec![1, 2, 3, 4]);
        assert_eq!(
            effect,
            "Other creatures you control get +1/+0 until end of turn."
        );

        // No title: plain chapter still works
        let (nums, effect) = parse_chapter_line("II — Create a 1/1 green Saproling.").unwrap();
        assert_eq!(nums, vec![2]);
        assert_eq!(effect, "Create a 1/1 green Saproling.");
    }

    #[test]
    fn emphatic_chapter_title_keeps_mass_pump_subject() {
        let lines = vec![
            "I, II, III, IV — Stampede! — Other creatures you control get +1/+0 until end of turn.",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Summon: Choco/Mog");
        assert_eq!(triggers.len(), 4);

        for trigger in triggers {
            let exec = trigger.execute.expect("chapter should have execute effect");
            match &*exec.effect {
                Effect::PumpAll {
                    power,
                    toughness,
                    target,
                } => {
                    assert_eq!(*power, PtValue::Fixed(1));
                    assert_eq!(*toughness, PtValue::Fixed(0));
                    match target {
                        TargetFilter::Typed(filter) => {
                            assert_eq!(filter.controller, Some(ControllerRef::You));
                            assert!(filter.type_filters.contains(&TypeFilter::Creature));
                            assert!(filter.properties.contains(&FilterProp::Another));
                        }
                        other => panic!("expected typed creature target, got {other:?}"),
                    }
                }
                other => panic!("expected PumpAll, got {other:?}"),
            }
            assert_eq!(exec.duration, Some(Duration::UntilEndOfTurn));
        }
    }

    #[test]
    fn summon_yojimbo_chapter_combat_tax_parses() {
        use crate::parser::oracle_effect::parse_effect;
        use crate::types::ability::{ContinuousModification, StaticCondition};
        use crate::types::statics::StaticMode;

        let lines = vec!["II, III — Until your next turn, creatures can't attack you unless their controller pays {2} for each of those creatures."];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Summon: Yojimbo");
        assert_eq!(triggers.len(), 2);

        for trigger in &triggers {
            let exec = trigger.execute.as_ref().expect("chapter execute");
            assert!(
                matches!(exec.duration, Some(Duration::UntilNextTurnOf { .. })),
                "expected UntilNextTurnOf, got {:?}",
                exec.duration
            );
            match &*exec.effect {
                Effect::GenericEffect {
                    static_abilities,
                    target,
                    ..
                } => {
                    assert_eq!(target, &None);
                    assert_eq!(static_abilities[0].affected, Some(TargetFilter::Controller));
                    let ContinuousModification::GrantStaticAbility { definition } =
                        &static_abilities[0].modifications[0]
                    else {
                        panic!("expected GrantStaticAbility combat tax");
                    };
                    assert!(matches!(definition.mode, StaticMode::CantAttack));
                    assert!(matches!(
                        definition.condition,
                        Some(StaticCondition::UnlessPay { .. })
                    ));
                }
                other => panic!("expected GenericEffect combat tax, got {other:?}"),
            }
        }

        let effect = parse_effect(
            "Until your next turn, creatures can't attack you unless their controller pays {2} for each of those creatures.",
        );
        assert!(
            matches!(effect, Effect::GenericEffect { .. }),
            "peeled duration combat tax must not be Unimplemented"
        );
    }

    #[test]
    fn is_saga_chapter_extended() {
        assert!(is_saga_chapter("VI — Something"));
        assert!(is_saga_chapter("VII — Something"));
        assert!(is_saga_chapter("i — something"));
        assert!(is_saga_chapter(
            "I Denial — Until your next turn, noncreature spells cost {2} more to cast."
        ));
        assert!(!is_saga_chapter("I LOVE Squirrels! — {1}{G}{G}{G}: Create X 1/1 green Squirrel creature tokens, where X is the number of Squirrels you control."));
        assert!(!is_saga_chapter("Draw a card."));
    }

    /// CR 715.2b: each printed chapter numeral creates a triggered chapter
    /// ability. The real Five Stages of Grief text uses labeled single-numeral
    /// headers; the full document must keep those bodies on the Saga trigger
    /// path, including the durations and Food continuation.
    #[test]
    fn the_five_stages_of_grief_labeled_chapters_parse_as_triggers() {
        use std::ops::ControlFlow;

        let oracle = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after V.)\n\
            I Denial — Until your next turn, noncreature spells cost {2} more to cast.\n\
            II Anger — Goad target creature.\n\
            III Bargaining — Each player sacrifices an artifact, enchantment, or token.\n\
            IV Depression — Target creature loses all abilities until your next turn. Create a Food token.\n\
            V Acceptance — The next spell you cast has epic.";
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            "The Five Stages of Grief",
            &[],
            &["Enchantment".to_string()],
            &["Saga".to_string()],
        );

        let mut chapters = parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.saga_chapter)
            .collect::<Vec<_>>();
        chapters.sort_unstable();
        assert_eq!(chapters, vec![1, 2, 3, 4, 5]);
        assert!(parsed.statics.is_empty(), "chapter labels became statics");
        assert!(
            parsed.parse_warnings.is_empty(),
            "labeled chapter text was swallowed: {:?}",
            parsed.parse_warnings
        );

        let chapter = |number| {
            parsed
                .triggers
                .iter()
                .find(|trigger| trigger.saga_chapter == Some(number))
                .and_then(|trigger| trigger.execute.as_deref())
                .unwrap_or_else(|| panic!("chapter {number} has an execute body"))
        };
        assert!(matches!(
            chapter(1).duration,
            Some(Duration::UntilNextTurnOf { .. })
        ));
        assert!(matches!(
            chapter(4).duration,
            Some(Duration::UntilNextTurnOf { .. })
        ));

        let effects_for = |number| {
            let mut effects = Vec::new();
            let execute = chapter(number);
            let _ = crate::types::ability_visit::visit_ability_def(execute, &mut |effect| {
                effects.push(effect.clone());
                ControlFlow::Continue(())
            });
            effects
        };
        for number in [2, 3, 4] {
            let effects = effects_for(number);
            assert!(
                effects
                    .iter()
                    .all(|effect| !matches!(effect, Effect::Unimplemented { .. })),
                "supported chapter {number} contains an unimplemented fallback: {effects:#?}"
            );
        }
        let effects = effects_for(4);
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Token { name, .. } if name == "Food")),
            "chapter IV must create a Food token: {effects:#?}"
        );
    }

    /// CR 611.2a + CR 715.2b: Urza's Saga chapter I grants the Saga an activated
    /// mana ability with no Oracle-text duration. The chapter trigger's
    /// `GenericEffect` must carry `Duration::UntilHostLeavesPlay`, NOT the
    /// default `UntilEndOfTurn` — otherwise the granted `{T}: Add {C}` ability
    /// would vanish at the next cleanup step and never be activatable.
    #[test]
    fn urzas_saga_chapter_one_grants_persist_until_host_leaves_play() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)",
            "I — This Saga gains \"{T}: Add {C}.\"",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Urza's Saga");
        assert_eq!(triggers.len(), 1, "expected one chapter trigger");
        let exec = triggers[0]
            .execute
            .as_ref()
            .expect("chapter trigger must have an execute body");
        match &*exec.effect {
            Effect::GenericEffect { duration, .. } => {
                assert_eq!(
                    duration.as_ref(),
                    Some(&Duration::UntilHostLeavesPlay),
                    "chapter-granted ability must persist while saga is in play"
                );
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// CR 611.2a + CR 715.2b: Urza's Saga chapter II grants `{2}, {T}: Create
    /// a 0/0 colorless Construct...`. Same persistence requirement as chapter I.
    #[test]
    fn urzas_saga_chapter_two_grants_persist_until_host_leaves_play() {
        let lines = vec![
            "II — This Saga gains \"{2}, {T}: Create a 0/0 colorless Construct artifact creature token with 'This token gets +1/+1 for each artifact you control.'\"",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Urza's Saga");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().unwrap();
        match &*exec.effect {
            Effect::GenericEffect { duration, .. } => {
                assert_eq!(duration.as_ref(), Some(&Duration::UntilHostLeavesPlay));
            }
            other => panic!("expected GenericEffect, got {other:?}"),
        }
    }

    /// CR 111.3 (issue #4605): Urza's Saga chapter II grants
    /// `{2}, {T}: Create a 0/0 colorless Construct artifact creature token with
    /// 'This token gets +1/+1 for each artifact you control.'`. Because the
    /// create-token clause is nested inside the double-quoted granted ability,
    /// its inner token ability uses SINGLE quotes. The granted ability's effect
    /// must be a token-creation effect — NOT the inner `Pump` lifted out of the
    /// single-quoted span (which is what made activating it create no token).
    #[test]
    fn urzas_saga_chapter_two_granted_ability_creates_token() {
        let lines = vec![
            "II — This Saga gains \"{2}, {T}: Create a 0/0 colorless Construct artifact creature token with 'This token gets +1/+1 for each artifact you control.'\"",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Urza's Saga");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().unwrap();
        let Effect::GenericEffect {
            static_abilities, ..
        } = &*exec.effect
        else {
            panic!("expected GenericEffect, got {:?}", exec.effect);
        };
        let granted = static_abilities
            .iter()
            .flat_map(|s| s.modifications.iter())
            .find_map(|m| match m {
                ContinuousModification::GrantAbility { definition } => Some(definition),
                _ => None,
            })
            .expect("chapter II must grant an activated ability");
        assert!(
            matches!(&*granted.effect, Effect::Token { .. }),
            "granted ability must create a token, got {:?}",
            granted.effect
        );
    }

    /// CR 611.2a + CR 715.2b + CR 602.5: Roar of the Fifth People chapter II
    /// grants the Saga a static ability whose text is "Creatures you control have
    /// '{T}: Add {R}, {G}, or {W}.'". The nested single-quoted tap ability must
    /// parse as a `GrantStaticAbility` on creatures you control — NOT a broken
    /// activated ability on the Saga itself (#5978).
    #[test]
    fn roar_chapter_two_grants_creature_tap_mana_ability() {
        use crate::types::ability::is_mana_ability;
        use crate::types::ability::{
            ContinuousModification, ControllerRef, ManaProduction, TypeFilter,
        };
        use crate::types::mana::ManaColor;

        let lines = vec![
            "II — This Saga gains \"Creatures you control have '{T}: Add {R}, {G}, or {W}.'\"",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Roar of the Fifth People");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().unwrap();
        let Effect::GenericEffect {
            static_abilities,
            duration,
            ..
        } = &*exec.effect
        else {
            panic!("expected GenericEffect, got {:?}", exec.effect);
        };
        assert_eq!(
            duration.as_ref(),
            Some(&Duration::UntilHostLeavesPlay),
            "chapter-granted ability must persist while saga is in play"
        );
        let ContinuousModification::GrantStaticAbility { definition } =
            &static_abilities[0].modifications[0]
        else {
            panic!(
                "expected GrantStaticAbility for nested static grant, got {:?}",
                static_abilities[0].modifications
            );
        };
        let affected = definition
            .affected
            .as_ref()
            .expect("inner static must scope creatures you control");
        match affected {
            TargetFilter::Typed(tf) => {
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert!(tf.type_filters.contains(&TypeFilter::Creature));
            }
            other => panic!("expected typed creature filter, got {other:?}"),
        }
        let ContinuousModification::GrantAbility {
            definition: granted,
        } = &definition
            .modifications
            .iter()
            .find(|m| matches!(m, ContinuousModification::GrantAbility { .. }))
            .expect("inner static must grant the tap mana ability")
        else {
            unreachable!();
        };
        assert!(
            is_mana_ability(granted),
            "granted ability must be a mana ability"
        );
        assert!(
            matches!(&*granted.effect, Effect::Mana { .. }),
            "granted ability must add mana, got {:?}",
            granted.effect
        );
        if let Effect::Mana {
            produced: ManaProduction::AnyOneColor { color_options, .. },
            ..
        } = &*granted.effect
        {
            assert!(color_options.contains(&ManaColor::Red));
            assert!(color_options.contains(&ManaColor::Green));
            assert!(color_options.contains(&ManaColor::White));
        } else {
            panic!("expected AnyOneColor mana production");
        }
    }

    /// CR 514.2: Roar of the Fifth People chapter IV explicitly says "until end
    /// of turn" — the explicit duration must NOT be promoted to
    /// `UntilHostLeavesPlay`. Regression guard for the promoter's
    /// "explicit-suffix → preserve" branch.
    #[test]
    fn explicit_until_end_of_turn_chapter_is_not_promoted() {
        let lines =
            vec!["IV — Dinosaurs you control gain double strike and trample until end of turn."];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Roar of the Fifth People");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().unwrap();
        // If the parser produced something other than a GenericEffect (e.g. a
        // direct PumpAll), that's also acceptable — the regression we care
        // about is "GenericEffect with the wrong duration".
        if let Effect::GenericEffect { duration, .. } = &*exec.effect {
            assert_eq!(
                duration.as_ref(),
                Some(&Duration::UntilEndOfTurn),
                "explicit duration must be preserved by the saga-chapter promoter"
            );
        }
    }

    /// One-shot effect chapters (Search/Create/Destroy/Damage/etc.) don't go
    /// through `GenericEffect` at all, so the promoter must be a no-op. This
    /// test asserts the absence of regression: chapter III (search library) on
    /// Urza's Saga retains its `SearchLibrary` shape.
    #[test]
    fn one_shot_chapters_are_unaffected_by_promoter() {
        let lines = vec![
            "III — Search your library for an artifact card with mana cost {0} or {1}, put it onto the battlefield, then shuffle.",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Urza's Saga");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().unwrap();
        let Effect::SearchLibrary { filter, .. } = &*exec.effect else {
            panic!("expected SearchLibrary, got {:?}", exec.effect);
        };
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected typed artifact filter, got {filter:?}");
        };
        assert!(typed
            .type_filters
            .contains(&crate::types::ability::TypeFilter::Artifact));
        assert!(typed.properties.iter().any(|property| matches!(
            property,
            crate::types::ability::FilterProp::ManaCostIn { costs }
                if costs == &vec![
                    crate::types::mana::ManaCost::zero(),
                    crate::types::mana::ManaCost::generic(1)
                ]
        )));
    }

    /// Duration of the first `GenericEffect` grant in `ability`'s chain.
    fn chain_grant_duration(ability: &AbilityDefinition) -> Option<Duration> {
        let mut node = Some(ability);
        while let Some(def) = node {
            if let Effect::GenericEffect { duration, .. } = &*def.effect {
                return duration.clone();
            }
            node = def.sub_ability.as_deref();
        }
        panic!("the chapter must lower to a GenericEffect grant somewhere in its chain")
    }

    fn one_chapter_grant_duration(body: &str) -> Option<Duration> {
        let line = format!("I \u{2014} {body}");
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            line.as_str(),
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
        chain_grant_duration(
            triggers[0]
                .execute
                .as_deref()
                .expect("chapter has an ability"),
        )
    }

    /// CR 611.2a: a grant keeps the duration its own clause states, whether the
    /// clause states it leading ("Until end of turn, …", Firja's Retribution II's
    /// shape) or trailing. A grant that states none lasts while the Saga is on
    /// the battlefield when it grants to the Saga (CR 400.7), and until the end
    /// of the game when it grants to other objects.
    #[test]
    fn chapter_grant_keeps_a_duration_stated_in_either_position() {
        for (body, expected) in [
            (
                "Dinosaurs you control gain trample until end of turn.",
                Duration::UntilEndOfTurn,
            ),
            (
                "Until end of turn, creatures you control gain \"{T}: Add {C}.\"",
                Duration::UntilEndOfTurn,
            ),
            (
                "This Saga gains \"{T}: Add {C}.\"",
                Duration::UntilHostLeavesPlay,
            ),
            (
                "Creatures you control gain flying.",
                Duration::Permanent,
            ),
            // The Bears of Littjara II's shape.
            (
                "Any number of target Shapeshifter creatures you control have base power and toughness 4/4.",
                Duration::Permanent,
            ),
        ] {
            assert_eq!(one_chapter_grant_duration(body), Some(expected), "{body}");
        }
    }

    /// CR 611.2a: a later duration-free grant is promoted on its own clause's
    /// provenance, whatever comes before it: an instruction with a stated
    /// duration, or one with none. A later grant with a stated duration keeps it.
    #[test]
    fn chapter_promotes_a_later_duration_free_grant() {
        for (body, expected) in [
            (
                "Target creature gets +1/+1 until end of turn. This Saga gains \"{T}: Add {C}.\"",
                Duration::UntilHostLeavesPlay,
            ),
            (
                "Draw a card. This Saga gains \"{T}: Add {C}.\"",
                Duration::UntilHostLeavesPlay,
            ),
            (
                "Draw a card. This Saga gains \"{T}: Add {C}.\" until end of turn.",
                Duration::UntilEndOfTurn,
            ),
            // Victory of the Pyrohammer I's shape.
            (
                "This Saga deals 4 damage to each creature and each planeswalker. This Saga gains \"Damage isn't removed from creatures during cleanup steps.\"",
                Duration::UntilHostLeavesPlay,
            ),
        ] {
            assert_eq!(one_chapter_grant_duration(body), Some(expected), "{body}");
        }
    }

    /// A later clause that isn't a duration-free grant to the Saga keeps exactly
    /// what the effect-chain parser produced. The Kang Dynasty III's "can't be
    /// blocked this turn" stays end-of-turn. World War Hulk III's "it gains
    /// trample" is the second conjunct of a leading "Until end of turn," — since
    /// #7962 the sentence's window is stamped onto that conjunct explicitly on BOTH
    /// carriers (`oracle_effect::assembly`), instead of the resolver's end-of-turn
    /// fallback supplying it; promoting it would make the trample outlast the turn
    /// either way, so this row pins the value the chapter actually carries.
    #[test]
    fn chapter_leaves_a_later_grant_to_another_object_as_parsed() {
        for (body, expected) in [
            (
                "Target creature you control gets +1/+1 until end of turn for each card in your hand and can't be blocked this turn.",
                Some(Duration::UntilEndOfTurn),
            ),
            (
                "Choose target creature you control. Until end of turn, double its power and toughness and it gains trample.",
                Some(Duration::UntilEndOfTurn),
            ),
        ] {
            let line = format!("III \u{2014} {body}");
            let lines = vec![
                "(As this Saga enters and after your draw step, add a lore counter.)",
                line.as_str(),
            ];
            let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
            let root = triggers[0]
                .execute
                .as_deref()
                .expect("chapter has an ability");
            let mut later = Vec::new();
            let mut node = root.sub_ability.as_deref();
            while let Some(def) = node {
                if let Effect::GenericEffect { duration, .. } = &*def.effect {
                    later.push(duration.clone());
                }
                node = def.sub_ability.as_deref();
            }
            assert!(!later.is_empty(), "reach: {body} has a later grant clause");
            assert_eq!(later, vec![expected], "{body}");
        }
    }

    /// CR 611.2a: a duration-free grant to the Saga is promoted only as its own
    /// instruction. Victory of the Pyrohammer I's separate sentence ("? Victory
    /// gains "?"") lasts while the Saga does. The same grant linked as a
    /// continuation of an earlier clause is ambiguous (a conjunct of a leading
    /// "Until end of turn, ? and ?", or a relinked dependent sentence), so it
    /// becomes an explicit gap either way, never a guessed lifetime.
    ///
    /// The parser doesn't produce the continuation-to-the-Saga shape today (a
    /// same-sentence grant after a P/T multiply fails its clause closed), so it is
    /// built from Victory's own parsed
    /// chain: the grant clause relinked as a continuation, as the parser links
    /// World War Hulk III's "? and it gains trample".
    #[test]
    fn a_continuation_grant_to_the_saga_is_a_gap_but_its_own_sentence_is_promoted() {
        let line = "I \u{2014} This Saga deals 4 damage to each creature and each planeswalker. This Saga gains \"Damage isn't removed from creatures during cleanup steps.\"";
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            line,
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
        let parsed = triggers[0]
            .execute
            .as_deref()
            .expect("chapter has an ability")
            .clone();
        let grant = parsed.sub_ability.as_deref().expect("the grant clause");
        assert_eq!(
            grant.sub_link,
            SubAbilityLink::SequentialSibling,
            "reach: the separate sentence is its own instruction"
        );
        assert!(
            matches!(&*grant.effect, Effect::GenericEffect { static_abilities, .. }
                if static_abilities.iter().all(|def| matches!(def.affected, Some(TargetFilter::SelfRef)))),
            "reach: the clause grants to the Saga"
        );

        let promoted_as = |link: SubAbilityLink, parent_duration: Option<Duration>| {
            let mut chain = parsed.clone();
            chain.duration = parent_duration;
            let sub = chain.sub_ability.as_deref_mut().expect("the grant clause");
            sub.sub_link = link;
            if let Effect::GenericEffect { duration, .. } = &mut *sub.effect {
                *duration = None;
            }
            promote_grant_duration_for_chapter(&mut chain);
            (*chain.sub_ability.expect("the grant clause").effect).clone()
        };
        assert!(
            matches!(
                promoted_as(SubAbilityLink::SequentialSibling, None),
                Effect::GenericEffect {
                    duration: Some(Duration::UntilHostLeavesPlay),
                    ..
                }
            ),
            "its own duration-free sentence lasts while the Saga does"
        );
        for parent_duration in [Some(Duration::UntilEndOfTurn), None] {
            let effect = promoted_as(SubAbilityLink::ContinuationStep, parent_duration.clone());
            assert!(
                effect.unimplemented_description().is_some(),
                "a continuation grant to the Saga is an explicit gap (parent {parent_duration:?}), got {effect:?}"
            );
        }
    }

    /// A duration-free grant to both the Saga and other objects has no single
    /// CR 611.2a lifetime here (the Saga's part ends with the Saga, the rest
    /// doesn't), so it is an explicit gap. No printed Saga has it; the shape is
    /// built from a parsed grant with a static to the Saga added.
    #[test]
    fn a_duration_free_grant_to_the_saga_and_other_objects_is_a_gap() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            "I \u{2014} Creatures you control gain flying.",
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
        let mut chain = triggers[0]
            .execute
            .as_deref()
            .expect("chapter has an ability")
            .clone();
        let Effect::GenericEffect {
            duration,
            static_abilities,
            ..
        } = &mut *chain.effect
        else {
            panic!("reach: the chapter is a grant, got {:?}", chain.effect);
        };
        assert_eq!(*duration, Some(Duration::Permanent), "reach: promoted");
        *duration = None;
        let mut to_the_saga = static_abilities[0].clone();
        to_the_saga.affected = Some(TargetFilter::SelfRef);
        static_abilities.push(to_the_saga);
        promote_grant_duration_for_chapter(&mut chain);
        assert!(
            chain.effect.unimplemented_description().is_some(),
            "a mixed grant is an explicit gap, got {:?}",
            chain.effect
        );
    }

    /// CR 611.2a: a continuation grant to other objects follows its governing
    /// clause. World War Hulk III's "… and it gains trample" continues a clause
    /// stating "Until end of turn" and is left as parsed (the end-of-turn
    /// fallback expires it); with no stated duration in the instruction it
    /// continues, the same grant lasts until the end of the game. A parsed
    /// continuation under a stated window now carries that window on BOTH carriers
    /// (#7962), so the second case is built from Hulk's own chain with the sentence
    /// window removed from the governing clause AND from the grant.
    #[test]
    fn a_continuation_grant_to_other_objects_follows_its_governing_duration() {
        let lines = vec![
            "(As this Saga enters and after your draw step, add a lore counter.)",
            "III \u{2014} Choose target creature you control. Until end of turn, double its power and toughness and it gains trample.",
        ];
        let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
        let parsed = triggers[0]
            .execute
            .as_deref()
            .expect("chapter has an ability")
            .clone();
        let governing = parsed.sub_ability.as_deref().expect("the doubling clause");
        assert_eq!(
            governing.duration,
            Some(Duration::UntilEndOfTurn),
            "reach: stated"
        );
        let grant = governing
            .sub_ability
            .as_deref()
            .expect("the trample conjunct");
        assert_eq!(
            grant.sub_link,
            SubAbilityLink::ContinuationStep,
            "reach: a continuation"
        );
        assert!(
            matches!(&*grant.effect, Effect::GenericEffect { duration: Some(Duration::UntilEndOfTurn), static_abilities, .. }
                if static_abilities.iter().all(|def| def.affected.is_some()
                    && !matches!(def.affected, Some(TargetFilter::SelfRef)))),
            "reach: a sentence-governed grant to another object, got {:?}",
            grant.effect
        );

        let mut ungoverned = parsed.clone();
        let governing = ungoverned
            .sub_ability
            .as_deref_mut()
            .expect("the doubling clause");
        governing.duration = None;
        // #7962: the sentence's window also reaches the GRANT's own carrier AND its
        // embedded effect field, so the "nothing states a duration" case this row
        // builds must clear both — otherwise the chapter promotion correctly reads a
        // state this row did not intend to build.
        if let Some(grant) = governing.sub_ability.as_deref_mut() {
            grant.duration = None;
            if let Effect::GenericEffect { duration, .. } = grant.effect.as_mut() {
                *duration = None;
            }
        }
        promote_grant_duration_for_chapter(&mut ungoverned);
        let grant = ungoverned
            .sub_ability
            .as_deref()
            .and_then(|def| def.sub_ability.as_deref())
            .expect("the trample conjunct");
        assert!(
            matches!(
                &*grant.effect,
                Effect::GenericEffect {
                    duration: Some(Duration::Permanent),
                    ..
                }
            ),
            "with no governing duration the grant lasts until the end of the game, got {:?}",
            grant.effect
        );
    }

    /// The same, inside a modal chapter's mode chain.
    #[test]
    fn modal_mode_promotes_a_later_duration_free_grant() {
        for (bullet, expected) in [
            (
                "\u{2022} Target creature gets +1/+1 until end of turn. This Saga gains \"{T}: Add {C}.\"",
                Duration::UntilHostLeavesPlay,
            ),
            (
                "\u{2022} Draw a card. This Saga gains \"{T}: Add {C}.\"",
                Duration::UntilHostLeavesPlay,
            ),
            // CR 611.2a: an independent later grant to other objects lasts until
            // the end of the game.
            (
                "\u{2022} Draw a card. Creatures you control gain flying.",
                Duration::Permanent,
            ),
        ] {
            let lines = vec![
                "(As this Saga enters and after your draw step, add a lore counter.)",
                "I \u{2014} Choose one \u{2014}",
                bullet,
                "\u{2022} You gain 2 life.",
            ];
            let (triggers, _, _) = saga_test_chapters(&lines, "Duration Saga");
            let execute = triggers[0]
                .execute
                .as_deref()
                .expect("chapter has an ability");
            assert!(execute.modal.is_some(), "chapter must be modal");
            assert_eq!(
                chain_grant_duration(&execute.mode_abilities[0]),
                Some(expected),
                "{bullet}"
            );
        }
    }

    /// Firja's Retribution II through the full parser: "Until end of turn, Angels
    /// you control gain …" keeps its stated end-of-turn duration.
    #[test]
    fn firjas_retribution_chapter_two_grant_lasts_until_end_of_turn() {
        let oracle = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\n\
            I \u{2014} Create a 4/4 white Angel Warrior creature token with flying and vigilance.\n\
            II \u{2014} Until end of turn, Angels you control gain \"{T}: Destroy target creature with power less than this creature's power.\"\n\
            III \u{2014} Angels you control gain double strike until end of turn.";
        let parsed = crate::parser::oracle::parse_oracle_text(
            oracle,
            "Firja's Retribution",
            &[],
            &["Enchantment".to_string()],
            &["Saga".to_string()],
        );
        let execute = parsed
            .triggers
            .iter()
            .find(|trigger| trigger.saga_chapter == Some(2))
            .and_then(|trigger| trigger.execute.as_deref())
            .expect("chapter II has an ability");
        assert_eq!(
            chain_grant_duration(execute),
            Some(Duration::UntilEndOfTurn)
        );
    }

    /// Fable of the Mirror-Breaker chapter III: exile then return transformed.
    #[test]
    fn fable_chapter_three_exiles_then_returns_transformed() {
        let lines = vec![
            "III — Exile this Saga, then return it to the battlefield transformed under your control.",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Fable of the Mirror-Breaker");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().expect("chapter III execute");
        match &*exec.effect {
            Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::SelfRef,
                ..
            } => {}
            other => panic!("expected exile SelfRef clause 1, got {other:?}"),
        }
        let sub = exec.sub_ability.as_ref().expect("return transformed sub");
        assert!(
            !matches!(&*sub.effect, Effect::ChangeZoneAll { .. }),
            "chapter III return must be single-object ChangeZone so enter_transformed propagates"
        );
        match &*sub.effect {
            Effect::ChangeZone {
                destination: Zone::Battlefield,
                target,
                enter_transformed,
                enters_under,
                ..
            } => {
                assert!(
                    matches!(
                        target,
                        TargetFilter::SelfRef
                            | TargetFilter::TrackedSet { .. }
                            | TargetFilter::ParentTarget
                    ),
                    "return target must refer to the exiled saga, got {target:?}"
                );
                assert!(*enter_transformed, "chapter III must return transformed");
                assert_eq!(
                    enters_under.as_ref(),
                    Some(&ControllerRef::You),
                    "chapter III must enter under your control"
                );
            }
            other => panic!("expected return transformed clause 2, got {other:?}"),
        }
    }

    /// CR 715.2 + CR 400.7i: The Legend of Roku chapter I (issue #1549) —
    /// exile top three, then grant play-from-exile until end of controller's
    /// next turn. The permission sub-ability must bind to `TrackedSet`, not
    /// the saga source.
    #[test]
    fn legend_of_roku_chapter_one_exiles_and_grants_play_permission() {
        use crate::types::ability::{
            CastingPermission, Duration, PlayerScope, QuantityExpr, TargetFilter,
        };
        use crate::types::identifiers::TrackedSetId;

        let lines = vec![
            "I — Exile the top three cards of your library. Until the end of your next turn, you may play those cards.",
        ];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "The Legend of Roku");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().expect("chapter I execute");
        match &*exec.effect {
            Effect::ExileTop {
                player: TargetFilter::Controller,
                count: QuantityExpr::Fixed { value: 3 },
                position: crate::types::ability::LibraryPosition::Top,
                face_down: false,
                actor: crate::types::ability::LibraryInstructionActor::Controller,
            } => {}
            other => panic!("expected ExileTop(controller, 3), got {other:?}"),
        }
        let sub = exec
            .sub_ability
            .as_ref()
            .expect("play permission sub-ability");
        match &*sub.effect {
            Effect::GrantCastingPermission {
                permission:
                    CastingPermission::PlayFromExile {
                        duration:
                            Duration::UntilEndOfNextTurnOf {
                                player: PlayerScope::Controller,
                            },
                        ..
                    },
                target:
                    TargetFilter::TrackedSet {
                        id: TrackedSetId(0),
                    },
                ..
            } => {}
            other => panic!("expected PlayFromExile grant on TrackedSet, got {other:?}"),
        }
    }

    /// Issue #588: Good King Mog XII chapter IV mass counter placement must
    /// lower to PutCounterAll scoped to other Moogles you control.
    #[test]
    fn good_king_mog_chapter_four_counters_other_moogles_issue_588() {
        use crate::types::ability::{ControllerRef, FilterProp, QuantityExpr, TypeFilter};
        use crate::types::counter::CounterType;

        let lines = vec!["IV — Put two +1/+1 counters on each other Moogle you control."];
        let (triggers, _etb, _consumed) = saga_test_chapters(&lines, "Summon: Good King Mog XII");
        assert_eq!(triggers.len(), 1);
        let exec = triggers[0].execute.as_ref().expect("chapter IV execute");
        match &*exec.effect {
            Effect::PutCounterAll {
                counter_type,
                count,
                target,
            } => {
                assert_eq!(*counter_type, CounterType::Plus1Plus1);
                assert_eq!(*count, QuantityExpr::Fixed { value: 2 });
                let TargetFilter::Typed(tf) = target else {
                    panic!("expected Typed target, got {target:?}");
                };
                assert!(
                    tf.type_filters
                        .iter()
                        .any(|f| matches!(f, TypeFilter::Subtype(s) if s == "Moogle")),
                    "Moogle subtype must survive saga chapter lowering, got {:?}",
                    tf.type_filters
                );
                assert_eq!(tf.controller, Some(ControllerRef::You));
                assert!(tf.properties.contains(&FilterProp::Another));
            }
            other => panic!("expected PutCounterAll, got {other:?}"),
        }
    }
}

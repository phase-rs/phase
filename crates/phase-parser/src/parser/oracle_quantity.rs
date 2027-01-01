//! Quantity expression parsing from Oracle text.
//!
//! This module consolidates semantic quantity interpretation — mapping Oracle text
//! phrases like "the number of creatures you control" or "your life total" into
//! typed `QuantityRef` / `QuantityExpr` values. This is distinct from `oracle_util`,
//! which provides raw text extraction primitives (number parsing, mana symbol
//! counting, phrase matching).
//!
//! **Frozen for new grammar.** New quantity-phrase recognition belongs in
//! `oracle_nom/quantity.rs` (the combinator grammar this module delegates
//! to), not here — this module's remaining surface is the legacy semantic
//! entry points (`parse_cda_quantity`, `parse_quantity_ref`,
//! `parse_event_context_quantity`, `parse_for_each_clause`) and their
//! context wiring. Adding a new phrase table or `tag()` alternative here
//! re-creates the parallel-grammar split that the oracle-parser skill's
//! "Where New Grammar Goes" section exists to prevent.

use std::str::FromStr;

use crate::parser::oracle_nom::error::{OracleError, OracleResult};
use nom::branch::alt;
use nom::bytes::complete::{tag, take_till1, take_until};
use nom::combinator::{all_consuming, eof, map, map_opt, not, opt, peek, recognize, rest, value};
use nom::multi::separated_list1;
use nom::sequence::{pair, preceded, terminated};
use nom::Parser;

use super::oracle_ir::context::{
    DemonstrativeObjectPin, DepartureSubjectNoun, ParseContext, PlayerAntecedents,
    TriggerConditionObjects,
};
use super::oracle_nom::bridge::nom_on_lower;
use super::oracle_nom::condition::{
    inject_controller_you, parse_life_total_comparator, parse_spell_history_filter,
};
use super::oracle_nom::duration::parse_cast_snapshot_suffix;
use super::oracle_nom::primitives as nom_primitives;
use super::oracle_nom::quantity as nom_quantity;
use super::oracle_nom::target as nom_target;
use crate::parser::oracle_effect::counter::normalize_counter_type;
use crate::parser::oracle_effect::{
    parse_controls_permanent_object, parse_player_relative_clause, resolve_it_pronoun,
};
use crate::parser::oracle_ir::ast::AnaphorNumber;
use crate::parser::oracle_target::{
    parse_target, parse_type_phrase_folding, parse_type_phrase_folding_with_ctx,
};
use crate::parser::oracle_util::{merge_or_filters, parse_count_multiplier};
use crate::types::ability::TurnWindow;
use crate::types::ability::{
    AggregateFunction, AttackSubject, CardTypeSetSource, CombatHistoryScope, Comparator,
    ControllerRef, CountScope, CrewRelation, DamageChannel, DamageKindFilter, DevotionColors,
    FilterProp, ObjectProperty, ObjectScope, PlayerFilter, PlayerRelation, PlayerScope,
    PossessionAxis, PropertyAggregate, QuantityExpr, QuantityRef, RoundingMode, TargetFilter,
    ThisWayCause, TrackedAnaphorSource, TypeFilter, TypedFilter, ZoneRef,
};
use crate::types::counter::CounterType;
use crate::types::event_kinds::PlayerActionKind;
#[cfg(test)]
use crate::types::keywords::KeywordKind;
use crate::types::mana::ManaColor;
use crate::types::zones::Zone;

/// Map a quantity phrase to a dynamic QuantityRef.
///
/// Delegates to `oracle_nom::quantity::parse_quantity_ref` for simple exact-match
/// patterns (life total, hand size, graveyard size, self P/T, life lost/gained,
/// starting life total), then falls through to complex patterns (counters,
/// aggregates, object counts, devotion, etc.) that nom doesn't yet cover.
pub fn parse_quantity_ref(text: &str) -> Option<QuantityRef> {
    let mut ctx = ParseContext::default();
    parse_quantity_ref_with_context(text, &mut ctx)
}

/// CR 122.1: Legacy quantity fallbacks receive the raw words before
/// "counter(s) on ..." after a suffix split. Keep counter-type canonicalization
/// local to that quantity seam: strip quantity lead-ins that are not part of the
/// counter name, but leave atomic counter parsing strict.
fn parse_counter_quantity_type(raw: &str) -> Option<Option<CounterType>> {
    let mut counter_text = raw.trim();
    let mut saw_quantity_lead_in = false;

    if let Some(after_where) = nom_on_lower(counter_text, counter_text, |i| {
        value(
            (),
            (
                take_until::<_, _, OracleError<'_>>("where x is "),
                tag("where x is "),
            ),
        )
        .parse(i)
    })
    .map(|((), rest)| rest.trim())
    {
        counter_text = after_where;
        saw_quantity_lead_in = true;
    }

    loop {
        let stripped = nom_on_lower(counter_text, counter_text, |i| {
            value(
                (),
                alt((
                    tag::<_, _, OracleError<'_>>("equal to "),
                    tag("the number of "),
                    tag("the number of"),
                    tag("number of "),
                    tag("number of"),
                )),
            )
            .parse(i)
        })
        .map(|((), rest)| rest.trim());

        let Some(next) = stripped else {
            break;
        };
        counter_text = next;
        saw_quantity_lead_in = true;
    }

    if counter_text.is_empty() {
        return saw_quantity_lead_in.then_some(None);
    }

    // CR 122.1: "[different] kind(s) of counter(s) on …" is a counter-kind
    // census, not a count of a counter named "kind of". Declined here so the
    // suffix-split callers fail closed instead of manufacturing that name.
    if names_counter_kind_quantifier(&counter_text.to_lowercase()) {
        return None;
    }

    Some(Some(normalize_counter_type(counter_text)))
}

/// CR 122.1: Whether a counter-name slice carries the counter-kind quantifier
/// ("kind of" / "kinds of") at any word boundary. No counter is named with it,
/// and the slice reaching the legacy funnel may still carry lead-in words the
/// strip loop above does not know, so the quantifier is scanned for at every
/// word boundary rather than only at the start. Lowercase input.
///
/// Also the decline guard of the open-ended object-count fallbacks (the
/// cost-modification "for each <type phrase>" reader): a counter-kind census
/// those fallbacks reach is one the census readers declined, never a type
/// phrase.
pub(crate) fn names_counter_kind_quantifier(lower: &str) -> bool {
    let mut remaining = lower;
    loop {
        if nom_primitives::not_counter_kind_quantifier(remaining).is_err() {
            return true;
        }
        match preceded(
            take_till1(|c: char| c == ' '),
            tag::<_, _, OracleError<'_>>(" "),
        )
        .parse(remaining)
        {
            Ok((rest, _)) => remaining = rest,
            Err(_) => return false,
        }
    }
}

/// CR 119.1 + CR 102.1: "the {highest|lowest} life total among {all players|
/// players|your opponents}" → LifeTotal{ AllPlayers|Opponent { aggregate } }.
/// Two independent nom axes (aggregate × population) — not full-string tags.
/// Life is CR 119 → routes to LifeTotal/PlayerScope, never the CR 208/202
/// object-property Aggregate (hence placed before that block).
fn parse_cross_player_life_extremum(input: &str) -> OracleResult<'_, QuantityRef> {
    let (rest, _) = tag("the ").parse(input)?;
    let (rest, aggregate) = alt((
        value(AggregateFunction::Max, tag("highest")),
        value(AggregateFunction::Min, tag("lowest")),
    ))
    .parse(rest)?;
    let (rest, _) = tag(" life total among ").parse(rest)?;
    let (rest, player) = alt((
        value(
            PlayerScope::AllPlayers {
                aggregate,
                exclude: None,
            },
            alt((tag("all players"), tag("players"))),
        ),
        value(PlayerScope::Opponent { aggregate }, tag("your opponents")),
    ))
    .parse(rest)?;
    Ok((rest, QuantityRef::LifeTotal { player }))
}

pub(crate) fn parse_departure_subject_noun(input: &str) -> OracleResult<'_, DepartureSubjectNoun> {
    alt((
        value(DepartureSubjectNoun::Creature, tag("creature")),
        value(DepartureSubjectNoun::Permanent, tag("permanent")),
    ))
    .parse(input)
}

/// CR 122.1 + CR 603.10a + CR 608.2h: bind a demonstrative counter count to
/// the departure when the trigger introduces the matching singular noun.
pub(crate) fn parse_demonstrative_counter_count<'a>(
    input: &'a str,
    antecedent: Option<DepartureSubjectNoun>,
) -> OracleResult<'a, QuantityRef> {
    fn subject(input: &str) -> OracleResult<'_, DepartureSubjectNoun> {
        preceded(
            (tag("counter"), opt(tag("s")), tag(" on that ")),
            parse_departure_subject_noun,
        )
        .parse(input)
    }

    let primary = preceded(
        opt(tag("the number of ")),
        alt((
            map(subject, |noun| (None, noun)),
            (
                map(
                    terminated(nom_primitives::parse_counter_type_typed, tag(" ")),
                    Some,
                ),
                subject,
            ),
        )),
    )
    .parse(input);
    let (tail, counter_type, scope) = match primary {
        Ok((tail, (counter_type, noun))) => (
            tail,
            counter_type,
            if Some(noun) == antecedent {
                ObjectScope::EventSource
            } else {
                ObjectScope::Target
            },
        ),
        Err(_) => {
            // Preserve the legacy exact-match quantity lead-ins and counter names.
            let (prefix, _, tail) =
                nom_primitives::scan_preceded(input, |input| all_consuming(subject).parse(input))
                    .ok_or_else(|| super::oracle_nom::error::oracle_err(input))?;
            let counter_type = parse_counter_quantity_type(prefix)
                .ok_or_else(|| super::oracle_nom::error::oracle_err(input))?;
            (tail, counter_type, ObjectScope::Target)
        }
    };
    Ok((
        tail,
        QuantityRef::CountersOn {
            scope,
            counter_type,
        },
    ))
}

pub(crate) fn parse_quantity_ref_with_context(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<QuantityRef> {
    let trimmed = text.trim().trim_end_matches('.');

    // Try nom combinator first for simple exact-match patterns.
    if let Ok((rest, qty)) = nom_quantity::parse_quantity_ref.parse(trimmed) {
        if rest.is_empty() {
            return Some(canonicalize_quantity_ref(qty));
        }
    }

    // Complex patterns requiring type phrase parsing or counter normalization.

    // CR 608.2c + CR 122.1: "the number of [kind] counter[s] removed this way"
    // is a dynamic amount from the preceding RemoveCounter effect, not an
    // object count over a battlefield type phrase.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the number of ").parse(trimmed) {
        if let Ok((_, qty)) = parse_counters_removed_this_way(rest) {
            return Some(qty);
        }
    }

    // CR 608.2c + CR 701.20b: "the number of [type] cards revealed this way" —
    // the same revealed-set count the "for each [type] card revealed this way"
    // form resolves, reached through the "the number of" lead-in (Goblin
    // Charbelcher: "damage equal to the number of nonland cards revealed this
    // way").
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the number of ").parse(trimmed) {
        if let Some(qty) = parse_filtered_revealed_this_way(&rest.to_lowercase()) {
            return Some(qty);
        }
    }

    if let Some(qty) = parse_milled_this_way_count(trimmed) {
        return Some(qty);
    }

    if let Some(qty) = parse_shuffled_this_way_count(trimmed) {
        return Some(qty);
    }

    if all_consuming(pair(
        tag::<_, _, OracleError<'_>>("the number of"),
        alt((tag(" counters on ~"), tag(" counters on it"))),
    ))
    .parse(trimmed)
    .is_ok()
    {
        return Some(QuantityRef::CountersOn {
            scope: ObjectScope::Source,
            counter_type: None,
        });
    }

    if let Ok(("", qty)) =
        all_consuming(|input| parse_demonstrative_counter_count(input, None)).parse(trimmed)
    {
        return Some(qty);
    }

    // "[counter type] counter(s) on ~" / "[counter type] counter(s) on it"
    // Handles both plural ("counters on ~") and singular ("counter on ~") forms.
    if let Some(rest) = trimmed
        .strip_suffix(" counters on ~")
        .or_else(|| trimmed.strip_suffix(" counters on it"))
        .or_else(|| trimmed.strip_suffix(" counter on ~"))
        .or_else(|| trimmed.strip_suffix(" counter on it"))
    {
        if let Some(counter_type) = parse_counter_quantity_type(rest) {
            return Some(QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type,
            });
        }
    }

    // CR 109.5 + CR 122.1: the context-aware entry for anaphoric populations;
    // grammar lives in parse_counters_on_population. The caller's context is
    // carried (subject, trigger, declared players, chain-bound qualifiers).
    // The shared controller binder selects the referent of "they control" /
    // "that player controls"; an optional actor is not an antecedent.
    // The read runs on a tentative clone committed back only on
    // success (the `ChosenColorQualifierScope` merge-back rule), so a pending
    // printed-colour choice it records reaches the chain.
    if let Ok((population, _)) = alt((
        tag::<_, _, OracleError<'_>>("the total number of "),
        tag("the number of "),
    ))
    .parse(trimmed)
    {
        let mut population_ctx = ctx.clone();
        if let Ok(("", qty)) =
            nom_quantity::parse_counters_on_population_with_ctx(population, &mut population_ctx)
        {
            *ctx = population_ctx;
            return Some(qty);
        }
    }

    // CR 119.1 + CR 102.1: cross-player life extremum ("the highest/lowest life
    // total among …"). Life is CR 119 → must route to LifeTotal/PlayerScope, not
    // the CR 208/202 object-property Aggregate below — wired first so the
    // aggregate block can't claim it.
    if let Ok((rest, qty)) = parse_cross_player_life_extremum(trimmed) {
        if rest.is_empty() {
            return Some(qty);
        }
    }

    // CR 608.2c + CR 603.2c: the POSSESSIVE set anaphor — "their total <prop>".
    // The pronoun IS the set reference (there is no trailing "of <set>" phrase),
    // so it cannot go through the "the total <prop> of " prefix arm below.
    //
    // Like the demonstrative arms, this emits the context-free BATCH reading and
    // lets the clause layer re-anchor it to the chain-published set when an
    // earlier clause published one. Both readings are live and byte-identical in
    // the leaf text — that is why the disambiguation cannot happen here:
    //   Witch-king, Sky Scourge  "Whenever you attack with one or more Wraiths,
    //     exile the top X cards …, where X is their total power."  -> the ATTACK
    //     BATCH (no earlier clause; "their" = the triggering Wraiths).
    //   Kylox, Visionary Inventor  "… sacrifice any number of other creatures,
    //     then exile the top X cards …, where X is their total power."  -> the
    //     CHAIN SET ("their" = the creatures the PRECEDING clause sacrificed).
    if let Ok((rest, (func, prop))) = parse_possessive_batch_aggregate(trimmed) {
        if rest.trim().is_empty() {
            return Some(QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    func,
                    prop,
                    crate::types::ability::CardTypeSetSource::TrackedSet {
                        set: TrackedAnaphorSource::TriggeringBatch,
                        caused_by: None,
                        filter: None,
                    },
                )
                .expect("statically valid property aggregate"),
            ));
        }
    }

    // Aggregate patterns: "the greatest X among" / "the total power of"
    if let Ok((rest, (func, prop))) = alt((
        parse_greatest_among_prefix,
        value(
            (AggregateFunction::Sum, ObjectProperty::Power),
            tag("the total power of "),
        ),
        // CR 208.1: total toughness sum for "the total toughness of <filter>"
        // phrasing. Building-block companion to the trigger-condition predicate
        // "<filter> have total toughness N or greater" added in
        // `oracle_nom::condition::parse_filter_have_total_property`.
        value(
            (AggregateFunction::Sum, ObjectProperty::Toughness),
            tag("the total toughness of "),
        ),
        // CR 202.3: total mana value sum, parallel building block to the
        // power and toughness aggregates above.
        value(
            (AggregateFunction::Sum, ObjectProperty::ManaValue),
            tag("the total mana value of "),
        ),
    ))
    .parse(trimmed)
    {
        // CR 608.2c + CR 107.3e: "the total <property> of those exiled
        // cards" is an aggregate over the most recent chain tracked set, not over live
        // battlefield objects — the anaphor "those exiled cards" refers to the set
        // the preceding effect published (e.g. Ensnared by the Mara's `ExileTop`).
        // Matched before `parse_type_phrase_folding_with_ctx` so the exile anaphor isn't
        // mis-read as a type phrase. Reuses the established exile-anaphor pair from
        // `oracle_effect::mod` (`those exiled cards` / `the exiled cards`).
        if let Ok((anaphor_rest, _)) = alt((
            tag::<_, _, OracleError<'_>>("those exiled cards"),
            tag("the exiled cards"),
        ))
        .parse(rest)
        {
            if anaphor_rest.trim().is_empty() {
                return Some(QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        func,
                        prop,
                        crate::types::ability::CardTypeSetSource::TrackedSet {
                            set: TrackedAnaphorSource::ChainSet,
                            caused_by: None,
                            filter: None,
                        },
                    )
                    .expect("statically valid property aggregate"),
                ));
            }
        }
        // CR 608.2c + CR 603.2c + CR 603.10a: batched-dies-trigger anaphor. In a
        // batched "whenever one or more creatures … die" trigger, "those
        // creatures" references the triggering event batch (its dying subjects),
        // NOT a live zone filter or a chain-published set. Matched before
        // `parse_type_phrase_folding_with_ctx` so the anaphor isn't mis-read as a type
        // phrase (bare "creatures" would otherwise parse as a filter).
        //
        // Scoped narrowly because this parser is context-free and cannot see
        // whether the enclosing ability is a batched trigger. The anaphor set is
        // limited to the two BATCH pronouns:
        //   * "those creatures" — the batch subjects (The Skullspore Nexus's
        //     dies batch; Shriekwood Devourer's attack batch).
        //   * "them" — the same referent in the "greatest <prop> AMONG them"
        //     idiom (Aloy, Savior of Meridian).
        // and deliberately EXCLUDES "those cards", which is overloaded — it also
        // names a mill set ("you mill three cards, then … the total mana value of
        // those cards": Combustible Gearhulk, Palantír of Orthanc) or a chosen
        // target set (Command the Dreadhorde), where TriggeringBatch resolves to
        // the wrong/empty event set.
        //
        // CR 508.1: the Max/Min ("greatest <prop> AMONG …") forms are now
        // admitted alongside Sum ("total <prop> OF …"). t78 gated them out
        // because the "greatest … among those creatures" idiom is an ATTACK
        // batch whose multi-attacker `AttackersDeclared` fan-out the SINGLETON
        // `extract_source_from_event` collapsed to `None` — binding it then
        // would have resolved to 0. The set-valued `extract_sources_from_event`
        // (game/targeting.rs) now reduces the full attacker batch, so the gate
        // is lifted and the aggregate computes over every attacker.
        //
        // The chain-published-set reading of these same pronouns is NOT decided
        // here — this combinator is context-free. It emits the batch reading and
        // the clause layer (`assembly.rs`) re-anchors it to `ChainSet` when an
        // EARLIER clause in the chain publishes a set. See
        // `rebind_tracked_aggregate_to_chain_set`.
        if let Ok((anaphor_rest, _)) =
            alt((tag::<_, _, OracleError<'_>>("those creatures"), tag("them"))).parse(rest)
        {
            if anaphor_rest.trim().is_empty() {
                return Some(QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        func,
                        prop,
                        crate::types::ability::CardTypeSetSource::TrackedSet {
                            set: TrackedAnaphorSource::TriggeringBatch,
                            caused_by: None,
                            filter: None,
                        },
                    )
                    .expect("statically valid property aggregate"),
                ));
            }
        }
        let (filter, remainder) = parse_type_phrase_folding_with_ctx(rest, ctx);
        // CR 608.2h: present-tense aggregate. Accept a bare empty remainder
        // (existing no-snapshot behavior) or a trailing cast/activation-time
        // snapshot suffix ("as you cast this spell") — the suffix is a pure
        // timing marker that the resolver honors, so it must not block the
        // filter check.
        let snapshot_ok = remainder.trim().is_empty()
            || parse_cast_snapshot_suffix(remainder)
                .map(|(r, _)| r.trim().is_empty())
                .unwrap_or(false);
        if snapshot_ok && !matches!(filter, TargetFilter::Any) && !is_empty_typed_filter(&filter) {
            return Some(QuantityRef::PropertyAggregate(
                PropertyAggregate::new(func, prop, CardTypeSetSource::Objects { filter })
                    .expect("object populations support every aggregate property"),
            ));
        }

        // CR 400.7 + CR 700.4: "the total power of <filter> that died [under your
        // control] this turn" aggregates over this turn's battlefield→graveyard
        // zone-change records, not live battlefield objects — the objects have
        // left play and carry their death-time P/T snapshot. Reuse the filter
        // parse_type_phrase_folding_with_ctx already produced (above) and run the shared
        // death-suffix combinator on its remainder. Placed before the past-tense
        // "you controlled" arm so it isn't shadowed, and after the present-tense
        // arm so plain "the total power of creatures you control" stays a live
        // `Aggregate`.
        if !matches!(filter, TargetFilter::Any) && !is_empty_typed_filter(&filter) {
            if let Ok((after, controller)) =
                nom_quantity::parse_died_this_turn_suffix(remainder.trim_start())
            {
                if after.trim().is_empty() {
                    // Only ControllerRef::You is producible by the suffix combinator.
                    let filter = if controller.is_some() {
                        inject_controller_you(filter)
                    } else {
                        filter
                    };
                    return Some(QuantityRef::ZoneChangeAggregateThisTurn {
                        from: Some(Zone::Battlefield),
                        to: Some(Zone::Graveyard),
                        filter,
                        function: func,
                        property: prop,
                    });
                }
            }
        }

        // CR 608.2i: past-tense "you controlled" look-back. Isolate the bare
        // head via take_until(" you controlled ") BEFORE parse_type_phrase_folding, then
        // re-inject ControllerRef::You. Reuses the inject_controller_you building
        // block; same strip-controller-before-type-phrase ordering as
        // parse_controller_controlled_as_cast_condition
        // (oracle_effect/conditions.rs:1444).
        if let Ok((after_head_tag, head_text)) =
            take_until::<_, _, OracleError<'_>>(" you controlled ").parse(rest)
        {
            let (head_filter, head_rem) =
                parse_type_phrase_folding_with_ctx(head_text, &mut ctx.clone_player_antecedents());
            if head_rem.trim().is_empty()
                && !matches!(head_filter, TargetFilter::Any)
                && !is_empty_typed_filter(&head_filter)
            {
                if let Ok((after_ctrl, _)) =
                    tag::<_, _, OracleError<'_>>(" you controlled ").parse(after_head_tag)
                {
                    if let Ok((rest2, _)) = parse_cast_snapshot_suffix(after_ctrl) {
                        if rest2.trim().is_empty() {
                            return Some(QuantityRef::PropertyAggregate(
                                crate::types::ability::PropertyAggregate::new(
                                    func,
                                    prop,
                                    crate::types::ability::CardTypeSetSource::Objects {
                                        filter: inject_controller_you(head_filter),
                                    },
                                )
                                .expect("statically valid property aggregate"),
                            ));
                        }
                    }
                }
            }
        }
    }

    // "the number of {type} you control" → ObjectCount { filter }
    // "the number of opponents you have" → PlayerCount { Opponent }
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the number of ").parse(trimmed) {
        if rest == "opponents you have" || rest == "opponent you have" {
            return Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::Opponent,
            });
        }
        // CR 120.1 + CR 510.1 + CR 120.2a/120.2b: "opponents that were dealt
        // [combat|noncombat] damage [this turn]". The trailing " this turn"
        // suffix is optional because upstream callers may strip durations before
        // this parser sees the phrase. PlayerCount{OpponentDealtDamage} is
        // inherently scoped to this turn through `state.damage_dealt_this_turn`.
        if let Ok((_, (kind, source))) = parse_opponent_dealt_damage_clause(rest) {
            return Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::OpponentDealtDamage {
                    window: crate::types::ability::HistoryWindow::ThisTurn,
                    kind,
                    source: source.map(Box::new),
                    // Count context ("for each opponent dealt …") has no
                    // "N or more distinct sources" restriction — default 1.
                    min_sources: 1,
                    // This grammar names an opponent explicitly — keep `Opponent`.
                    relation: PlayerRelation::Opponent,
                },
            });
        }
        // CR 508.6: "opponents you attacked [this turn]" (Militant Angel).
        if parse_opponents_attacked_clause(rest).is_ok() {
            return Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::OpponentAttacked {
                    subject: AttackSubject::You,
                    scope: CombatHistoryScope::ThisTurn,
                },
            });
        }
        // CR 109.4 + CR 109.5: "opponents who control <filter>" / "opponents who
        // don't control <filter>" / "players who control more <type> than you" →
        // PlayerCount over the population satisfying the shared control predicate.
        // Consume only the population word here (capturing its relation), then
        // hand the "who controls …" remainder to the shared
        // `parse_controls_permanent_object` core (DRY with the "each opponent who
        // controls …" subject path). Tried before the generic ObjectCount
        // fall-through so the player population — not battlefield permanents — is
        // counted. The population word also fixes the relation: "opponents"/
        // "opponent" → Opponent; "players"/"player" → All (so "the number of
        // players who control more lands than you", Oreskos Explorer, is covered,
        // not just the opponent cards). (Singular forms are accepted for the
        // grammatically-degenerate one-player phrasing.)
        if let Ok((predicate_input, relation)) = alt((
            value(
                PlayerRelation::Opponent,
                tag::<_, _, OracleError<'_>>("opponents "),
            ),
            value(PlayerRelation::Opponent, tag("opponent ")),
            value(PlayerRelation::All, tag("players ")),
            value(PlayerRelation::All, tag("player ")),
        ))
        .parse(rest)
        {
            if let Some((comparator, count, filter, remainder)) =
                parse_controls_permanent_object(predicate_input, ctx)
            {
                if remainder.trim().is_empty() {
                    return Some(QuantityRef::PlayerCount {
                        filter: PlayerFilter::ControlsCount {
                            relation,
                            filter,
                            comparator,
                            count: Box::new(count),
                        },
                    });
                }
            }
        }
        // CR 402.1 / 119.1 / 122.1f / 404.1: "opponents who have N or more
        // <kind> counters" (Glissa's Retriever) / "your opponents with N or
        // more cards in hand" (Wolfcaller's Howl) → PlayerCount over the
        // population whose per-candidate scalar attribute compares to N. Tried
        // before the generic ObjectCount fall-through so the player population —
        // not battlefield permanents — is counted.
        if let Ok((remainder, filter)) = parse_player_attribute_predicate(rest) {
            if remainder.trim().is_empty() {
                return Some(QuantityRef::PlayerCount { filter });
            }
        }
        // CR 608.2c + CR 109.5: "the number of [population] who [verb]ed … this
        // way" — the count of players who performed the preceding optional
        // action (Wernog's "the number of opponents who investigated this way").
        // Shares the verb-dispatched combinator with the for-each path above, so
        // search and investigate (and any future verb) stay one building block.
        // Tried before the generic ObjectCount fall-through so the player
        // population — not battlefield permanents — is counted.
        if let Ok((remainder, (relation, action))) = parse_action_this_way(rest) {
            if remainder.trim().is_empty() {
                return Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PerformedActionThisWay { relation, action },
                });
            }
        }
        if let Ok((remainder, (relation, action))) = parse_optional_offer_accepted_clause(rest) {
            if remainder.trim().is_empty() {
                return Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PerformedActionThisWay { relation, action },
                });
            }
        }
        // CR 608.2c + CR 400.7: "the number of [filter] destroyed/sacrificed
        // this way" — count from the tracked set populated by the preceding
        // destroy/sacrifice in the sub_ability chain. Must run BEFORE
        // `parse_type_phrase_folding`, which would consume "creatures you controlled"
        // and leave an unresolved "that were destroyed this way" tail.
        // Class: Kaya's Wrath (issue #2943), Ceaseless Conflict, and any
        // "equal to the number of … destroyed this way" lifegain phrasing.
        if let Some(qty) =
            parse_destroyed_or_sacrificed_this_way_quantity(&rest.to_ascii_lowercase())
        {
            return Some(qty);
        }
        // CR 608.2c + CR 400.7j + CR 701.8a: "the number of <type> {returned | put
        // into a graveyard} this way" — the bounce/destroy landing-zone sibling of
        // the destroyed/sacrificed path above. Barrel Down Sokenzan (returned) and
        // Volcanic Eruption (put into a graveyard) count the same tracked set.
        if let Some(qty) = parse_filtered_landing_zone_this_way(&rest.to_ascii_lowercase()) {
            return Some(qty);
        }
        // CR 301.5a + CR 303.4: "the number of <type> attached to <source>" counts
        // objects whose `attached_to` is the source ("him"/"her"/"~" all denote the
        // source — Whiplash's "where X is the number of Equipment attached to him";
        // "them" denotes the recipient (player-enchanting Auras — see
        // oracle_nom/quantity.rs parse_for_each_attached_to_source)). Delegate to the
        // shared for-each referent combinator so the source- and recipient-pronoun
        // authorities stay in one building block; require a full consume so the
        // generic type-phrase fall-through is unshadowed.
        if let Ok((rest_after, qty)) = nom_quantity::parse_for_each_clause_ref.parse(rest) {
            // trim() matches the sibling completeness checks (470/482/489/527) and
            // tolerates trailing whitespace.
            if rest_after.trim().is_empty() {
                // Counter populations already used the caller-aware census above.
                // A context-free retry must not invent a controller after it declined.
                if matches!(&qty, QuantityRef::CountersOnObjects { .. }) {
                    return None;
                }
                return Some(canonicalize_quantity_ref(qty));
            }
        }
        let (filter, remainder) = parse_type_phrase_folding_with_ctx(rest, ctx);
        // CR 109.1: `parse_type_phrase_folding_with_ctx` always returns `TargetFilter::Typed`,
        // including the empty-shaped form (no `type_filters`, no `controller`, no
        // `properties`) when the input has no recognized type word (e.g.
        // "opponents that were dealt combat damage this turn"). The empty shape
        // matches every battlefield object, so emitting an `ObjectCount` against
        // it would silently drain every permanent. Treat the empty shape as
        // "no type-phrase match" and fall through to the next pattern (or
        // surface `Unimplemented`) instead.
        if remainder.trim().is_empty()
            && !matches!(filter, TargetFilter::Any)
            && !is_empty_typed_filter(&filter)
            && !nom_quantity::has_opponents_zone_card_count_scope(rest)
        {
            return Some(QuantityRef::ObjectCount { filter });
        }
    }
    // "your devotion to that color" / "your devotion to {color}" /
    // "your devotion to {color} and {color}"
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("your devotion to ").parse(trimmed) {
        if tag::<_, _, OracleError<'_>>("that color")
            .parse(rest)
            .is_ok()
        {
            return Some(QuantityRef::Devotion {
                colors: DevotionColors::ChosenColor,
            });
        }
        let colors = parse_devotion_colors(rest);
        if !colors.is_empty() {
            return Some(QuantityRef::Devotion {
                colors: DevotionColors::Fixed(colors),
            });
        }
    }
    None
}

fn parse_milled_this_way_count(text: &str) -> Option<QuantityRef> {
    all_consuming((
        tag::<_, _, OracleError<'_>>("the number of "),
        opt(tag("nonland ")),
        alt((tag("cards"), tag("card"))),
        tag(" milled this way"),
    ))
    .parse(text)
    .is_ok()
    .then_some(QuantityRef::EventContextAmount)
}

/// CR 608.2c + CR 701.24: "the number of [nonland] cards shuffled into [a]
/// library this way" — the count of cards moved into a library by the preceding
/// shuffle/move instruction in this resolution (Elixir: "Shuffle all nonland
/// cards from your graveyard into your library. You gain life equal to the
/// number of cards shuffled into your library this way."). The preceding mass
/// `ChangeZone` (Graveyard → Library) stamps `last_effect_count`, which
/// `EventContextAmount` reads — mirroring `parse_milled_this_way_count`. The
/// possessive (`your` / `their` / `its owner's` / `a`) library is the same
/// library the move just populated, so the destination article is a leaf
/// variation that does not change the resolved count.
fn parse_shuffled_this_way_count(text: &str) -> Option<QuantityRef> {
    all_consuming((
        tag::<_, _, OracleError<'_>>("the number of "),
        opt(tag("nonland ")),
        alt((tag("cards"), tag("card"))),
        tag(" shuffled into "),
        alt((
            tag("your library"),
            tag("their library"),
            tag("its owner's library"),
            tag("a library"),
        )),
        tag(" this way"),
    ))
    .parse(text)
    .is_ok()
    .then_some(QuantityRef::EventContextAmount)
}

/// CR 109.1: `parse_type_phrase_folding` always returns `TargetFilter::Typed`, even
/// when no type word was matched — in that case all three of `type_filters`,
/// `controller`, and `properties` are empty. An empty-shaped `Typed` matches
/// *every* battlefield object, so callers that interpret a non-`Any` filter
/// as "type phrase recognized" must reject this shape explicitly. The
/// building-block guard lives here so every quantity parser that wraps
/// `parse_type_phrase_folding` shares one consistent rejection rule.
pub(crate) fn is_empty_typed_filter(filter: &TargetFilter) -> bool {
    matches!(
        filter,
        TargetFilter::Typed(typed)
            if typed.type_filters.is_empty()
                && typed.controller.is_none()
                && typed.properties.is_empty()
    )
}

pub(crate) fn canonicalize_quantity_ref(qty: QuantityRef) -> QuantityRef {
    match qty {
        QuantityRef::ZoneCardCount {
            zone: ZoneRef::Hand,
            card_types,
            filter: None,
            scope: CountScope::Controller,
        } if card_types.is_empty() => QuantityRef::HandSize {
            player: PlayerScope::Controller,
        },
        QuantityRef::ZoneCardCount {
            zone: ZoneRef::Graveyard,
            card_types,
            filter: None,
            scope: CountScope::Controller,
        } if card_types.is_empty() => QuantityRef::GraveyardSize {
            player: PlayerScope::Controller,
        },
        other => other,
    }
}

/// Parse color names from a devotion phrase like "black", "black and red".
fn parse_devotion_colors(text: &str) -> Vec<ManaColor> {
    text.split(" and ")
        .filter_map(|word| {
            let capitalized = capitalize_first(word.trim());
            ManaColor::from_str(&capitalized).ok()
        })
        .collect()
}

/// Capitalize the first letter of a word (for ManaColor::from_str).
pub(crate) fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Parse a CDA quantity phrase into a `QuantityExpr`.
/// Handles patterns like:
/// - "the number of creatures you control"
/// - "the number of cards in your hand"
/// - "your life total"
/// - "the number of creature cards in your graveyard"
/// - "the number of card types among cards in all graveyards"
/// - "the number of basic land types among lands you control"
/// - "N plus the number of X"
pub fn parse_cda_quantity(text: &str) -> Option<QuantityExpr> {
    let mut ctx = ParseContext::default();
    parse_cda_quantity_with_context(text, &mut ctx)
}

pub(crate) fn parse_cda_quantity_with_context(
    text: &str,
    ctx: &mut ParseContext,
) -> Option<QuantityExpr> {
    let text = text.trim().trim_end_matches('.');

    // CR 608.2k: owner-bound pronouns ("its power", "2 plus its power",
    // "half its toughness", "the number of counters on it"). When the context carries a
    // `characteristic_pronoun_owner` (set only by the where-X interpreters:
    // `parse_where_x_quantity_expression_with_owner` for boon-granted
    // "it"/"that" tails, and the antecedent rung for a trigger body whose "it"
    // names the trigger event's object — in both the pronoun names that
    // object), the
    // bare pronoun surface binds the owner STRUCTURALLY during
    // this shared parse — every recursive arm below (fractions, multipliers,
    // offsets, sums) re-enters through this same context, so composed and
    // nested forms bind the owner at every level with no post-hoc repair.
    // Explicit self-references ("~'s power") never match the pronoun grammar
    // and fall through to the `Source` arms below unchanged. `None` (every
    // other caller) skips this arm entirely: zero behavior change.
    if let Some(owner) = ctx.characteristic_pronoun_owner {
        if let Ok((_, qty)) = all_consuming(alt((
            |i| nom_quantity::parse_pronoun_characteristic_ref_with_scope(i, owner),
            |i| nom_quantity::parse_number_of_counters_on_pronoun_with_scope(i, owner),
        )))
        .parse(text)
        {
            return Some(QuantityExpr::Ref { qty });
        }
    }

    // CR 101.4 + CR 608.2d: "the highest number" / "the lowest number" — the
    // cross-player extremum of the numbers players secretly chose earlier in THIS
    // ability (Wheel of Misfortune, Menacing Ogre, Life at Stake).
    //
    // Gated on PROVENANCE, never on wording. The phrase is ambiguous in isolation:
    // Custodi Peacekeeper's "power less than or equal to the highest number you
    // noted for cards named Custodi Peacekeeper" is a draft-time noted value, and
    // reading it as a secretly-chosen number silently reinterpreted a card that
    // has no choice in it at all. `pending_choice_type` is the chunk-loop-threaded
    // record of the last `Effect::Choose` domain in this ability (set in
    // `imperative.rs`, carried across chunks by `chain_pending_choice_type`), so
    // requiring it to be a `NumberRange` binds the reference to an actual
    // preceding secret-number ledger. Same provenance gate `try_parse_guess_clause`
    // applies to "guesses which number you chose". Without a proven choice the arm
    // declines and the phrase falls through to the pre-existing grammar unchanged.
    if matches!(
        ctx.pending_choice_type,
        Some(crate::types::ability::ChoiceType::NumberRange { .. })
    ) {
        if let Ok((rest, qty)) = nom_quantity::parse_extreme_chosen_number_ref(text) {
            if rest.is_empty() {
                return Some(QuantityExpr::Ref { qty });
            }
        }
    }

    // CR 107.1a: "half/third/tenth <inner>, rounded up/down" fractional
    // quantities delivered via a "where X is …" binding or a CDA route through
    // here (Chainer's Torment, Endless Ranks of the Dead, Ghoulcaller's Harvest,
    // Imskir Iron-Eater). Delegate to the shared `parse_fraction_rounded`
    // combinator so every inner the general quantity grammar recognizes
    // (life totals, "the number of <type> you control", "<type> cards in your
    // graveyard", possessive refs, …) composes — without this arm the phrase
    // falls through to `Variable { name: "<whole phrase>" }`, which resolves to 0
    // at runtime (a silent no-op). Tried first so the leading "half " is consumed
    // before the single-ref / binary-arithmetic arms below.
    //
    // CR 608.2k exception: in owner mode the general nom grammar hardcodes
    // `Source` for possessive pronouns, so the CDA-recursive fraction arm
    // below (which re-enters with this context, binding the owner) runs
    // FIRST; the nom-direct attempt becomes the fallback after it. Default
    // mode keeps today's nom-first order exactly.
    let owner_mode = ctx.characteristic_pronoun_owner.is_some();
    let try_nom_fraction = || {
        if let Ok((rest, expr)) = nom_quantity::parse_fraction_rounded(text) {
            if rest.is_empty() {
                return Some(expr);
            }
        }
        None
    };
    if !owner_mode {
        if let Some(expr) = try_nom_fraction() {
            return Some(expr);
        }
    }

    // CR 107.1a: Fraction over a CDA-recursive inner — "half/third/tenth <inner>,
    // rounded up/down" where <inner> is any quantity THIS function recognizes but
    // the general nom grammar above does not (notably the cross-player aggregate
    // "the highest life total among your opponents" — Malignus). Reuse the shared
    // divisor / rounding combinators, then recurse on the inner so the fraction
    // composes over the full CDA quantity grammar (mirrors the "twice [inner]"
    // recursion below).
    if let Ok((after_divisor, divisor)) = nom_quantity::parse_fraction_divisor(text) {
        // Optional "of " ("half of ~"), consumed via the nom combinator per the
        // parser mandate.
        let (after_divisor, _) = opt(tag::<_, _, OracleError<'_>>("of "))
            .parse(after_divisor)
            .ok()?;

        // `parse_cda_quantity_with_context` returns an `Option` without a nom
        // remainder, so split the explicit rounding suffix first and recurse on
        // only the inner CDA grammar. With no suffix, keep the shared
        // parse_rounding_suffix default of Down.
        let rounded_inner = pair(
            take_until::<_, _, OracleError<'_>>(", round"),
            nom_quantity::parse_explicit_rounding_suffix,
        )
        .parse(after_divisor);
        let (inner_text, rounding) = match rounded_inner {
            Ok(("", (inner, rounding))) => (inner, rounding),
            _ => (after_divisor, RoundingMode::Down),
        };
        if let Some(inner) = parse_cda_quantity_with_context(inner_text.trim(), ctx) {
            return Some(QuantityExpr::DivideRounded {
                inner: Box::new(inner),
                divisor,
                rounding,
            });
        }
    }
    // CR 608.2k owner-mode fallback: the CDA-recursive fraction declined, so
    // retry the general nom grammar — today's result for tails only it
    // accepts (no owner benefit, but no owner-mode gap either).
    if owner_mode {
        if let Some(expr) = try_nom_fraction() {
            return Some(expr);
        }
    }

    // Multiplicative quantity prefixes share the nom authority used by effect
    // count positions, so `N times <quantity>` has one grammar across CDA and
    // imperative consumers.
    if let Ok((rest, factor)) = parse_count_multiplier(text) {
        if let Some(inner) = parse_cda_quantity_with_context(rest, ctx) {
            return Some(QuantityExpr::Multiply {
                factor,
                inner: Box::new(inner),
            });
        }
    }

    // CR 604.3: "N plus [inner]" / "N minus [inner]" generalized offset pattern.
    // Negative form uses Offset with a Multiply-by-(-1) inner, composing cleanly
    // over existing types without introducing new variants.
    if let Ok((rest, (n, sign))) = (
        nom_primitives::parse_number,
        alt((
            value(1i32, tag::<_, _, OracleError<'_>>(" plus ")),
            value(-1i32, tag(" minus ")),
        )),
    )
        .parse(text)
    {
        if let Some(inner) = parse_cda_quantity_with_context(rest, ctx) {
            let inner_expr = if sign < 0 {
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(inner),
                }
            } else {
                inner
            };
            return Some(QuantityExpr::Offset {
                inner: Box::new(inner_expr),
                offset: n as i32,
            });
        }
    }

    if let Ok((_, expr)) = all_consuming(nom_quantity::parse_recipient_pt_difference).parse(text) {
        return Some(expr);
    }

    // CR 208.1 / CR 107.1: General "the difference between A and B" over any
    // two independently parsed quantity expressions. The unsigned `.abs()`
    // resolution is an Oracle templating convention (cf. the P/T arm above).
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the difference between ").parse(text) {
        if let Ok((_, (left_text, right_text))) = nom_primitives::split_once_on(rest, " and ") {
            if let (Some(left), Some(right)) = (
                parse_cda_quantity_with_context(left_text.trim(), ctx),
                parse_cda_quantity_with_context(right_text.trim(), ctx),
            ) {
                return Some(QuantityExpr::Difference {
                    left: Box::new(left),
                    right: Box::new(right),
                });
            }
        }
    }

    if let Ok((rest, qty)) = nom_quantity::parse_quantity_ref.parse(text) {
        if rest.is_empty() {
            return Some(QuantityExpr::Ref {
                qty: canonicalize_quantity_ref(qty),
            });
        }
    }

    if let Some(qty) = parse_milled_this_way_count(text) {
        return Some(QuantityExpr::Ref { qty });
    }

    if let Ok((rest, expr)) = parse_owned_cards_in_zones_with_property_filter(text) {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    if let Ok((rest, expr)) = parse_owned_cards_in_zones_quantity(text) {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    if let Ok((rest, expr)) = parse_cards_put_into_graveyard_from_zones_quantity(text) {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    if let Ok((rest, expr)) = parse_cards_put_into_target_player_graveyard_from_zones_quantity(text)
    {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    // "the number of noncreature spells they've cast this turn"
    // "the number of spells they've cast this turn"
    // "the number of spells you've cast this turn from anywhere other than your hand"
    // CR 400.1 + CR 601.2a: the shared helper locates the verb phrase
    // mid-clause (via the shared word-boundary scanner) so a trailing
    // cast-origin qualifier survives;
    // "this turn" may already be stripped by strip_trailing_duration, so the bare
    // " they've cast" / " that player has cast" forms are also recognized.
    if let Ok((rest, _)) = tag::<_, _, OracleError<'_>>("the number of ").parse(text) {
        if let Some((scope, filter)) = parse_spell_history_clause(rest, CountScope::Controller) {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::SpellsCast {
                    scope,
                    filter,
                    window: TurnWindow::ThisTurn,
                },
            });
        }
    }

    // CR 107.1 + CR 120.4a/120.10: "A or B, whichever is greater" lives in the
    // nom quantity grammar; this legacy entry point only delegates so dynamic
    // quantity recognition has one authority.
    if let Ok((rest, expr)) = nom_quantity::parse_max_quantity(text) {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    // CR 107.x: Binary arithmetic over two dynamic quantities, e.g. "the number
    // of Caves you control plus the number of Cave cards in your graveyard"
    // (Calamitous Cave-In) or "the number of cards in their hand minus 4"
    // (Bant Charm class). Composes the existing Sum/Multiply/Offset variants
    // over recursively-parsed operands so the whole arithmetic class types
    // instead of falling through to an unresolved `Variable` (which resolves to
    // 0 at runtime — a silent no-op). Mirrors the leading-number "N plus inner"
    // arm above for the reversed operand order. Placed after the specific arms
    // and before the single-ref delegate; it only fires when the LEFT operand is
    // itself a dynamic quantity, so single refs and unparseable tails fall
    // through untouched. The runtime clamps a negative total to 0 (CR 107.1b),
    // matching the existing "N minus inner" handling.
    for (separator, negate) in [(" plus ", false), (" minus ", true)] {
        let Ok((_, (left_text, right_text))) = nom_primitives::split_once_on(text, separator)
        else {
            continue;
        };
        let Some(left) = parse_cda_quantity_with_context(left_text, ctx) else {
            continue;
        };
        // Right operand is either another dynamic quantity (→ Sum) or a bare
        // integer offset (→ Offset).
        if let Some(right) = parse_cda_quantity_with_context(right_text, ctx) {
            let right = if negate {
                QuantityExpr::Multiply {
                    factor: -1,
                    inner: Box::new(right),
                }
            } else {
                right
            };
            return Some(QuantityExpr::Sum {
                exprs: vec![left, right],
            });
        }
        if let Ok((rest, n)) = nom_primitives::parse_number(right_text.trim()) {
            if rest.trim().is_empty() {
                let offset = if negate { -(n as i32) } else { n as i32 };
                return Some(QuantityExpr::Offset {
                    inner: Box::new(left),
                    offset,
                });
            }
        }
    }

    // CR 202.3 + CR 208.2a: "the greatest <prop> among <A> and <B>" where A and B
    // are filters that may span distinct zones (Dragon Man, Reformed Robot:
    // noncreature permanents you control AND noncreature cards in your graveyard).
    // Each operand resolves as an independent single-zone Aggregate; the
    // cross-source extremum is their Max (empty → 0 per CR 208.2a). Mirrors the
    // " plus "/" minus " Sum
    // composition above: only fires when BOTH operands parse as non-empty typed
    // filters, so single-filter aggregates fall through to the QuantityRef
    // delegate below unchanged. Tried before the delegate so the conjunction is
    // recognized as a unit rather than the bare leading aggregate.
    if let Some(expr) = parse_greatest_among_conjunction(text, ctx) {
        return Some(expr);
    }

    // Delegate to existing parse_quantity_ref for patterns like
    // "the number of {type} you control", "your devotion to X"
    if let Some(qty) = parse_quantity_ref_with_context(text, ctx) {
        return Some(QuantityExpr::Ref { qty });
    }

    None
}

/// CR 608.2c + CR 208.1 + CR 202.3: the possessive set-anaphor aggregate —
/// "their total <property>".
///
/// Composed on its two axes (the possessive Sum marker × the reduced property)
/// rather than enumerated as one `tag()` per phrase, so a new property is one
/// `value()` arm. `Sum` is intrinsic to the surface form: "their total X" is
/// always a sum — the extremum reading has its own "the greatest X among …"
/// grammar (`parse_greatest_among_prefix`).
fn parse_possessive_batch_aggregate(
    input: &str,
) -> OracleResult<'_, (AggregateFunction, ObjectProperty)> {
    preceded(
        tag("their total "),
        alt((
            value(ObjectProperty::Power, tag("power")),
            value(ObjectProperty::Toughness, tag("toughness")),
            value(ObjectProperty::ManaValue, tag("mana value")),
        )),
    )
    .map(|property| (AggregateFunction::Sum, property))
    .parse(input)
}

/// CR 202.3: aggregate prefix for the cross-zone "greatest <prop> among"
/// extremum. Mirrors the single-aggregate prefix set in
/// `parse_quantity_ref_with_context` so both paths decode the same grammar.
fn parse_greatest_among_prefix(
    input: &str,
) -> OracleResult<'_, (AggregateFunction, ObjectProperty)> {
    alt((
        value(
            (AggregateFunction::Max, ObjectProperty::Power),
            tag("the greatest power among "),
        ),
        value(
            (AggregateFunction::Max, ObjectProperty::Toughness),
            tag("the greatest toughness among "),
        ),
        value(
            (AggregateFunction::Max, ObjectProperty::ManaValue),
            tag("the greatest mana value among "),
        ),
    ))
    .parse(input)
}

pub(crate) fn parse_toughness_cap(input: &str) -> OracleResult<'_, QuantityExpr> {
    let (input, (function, property)) =
        nom::combinator::verify(parse_greatest_among_prefix, |&(_, property)| {
            property == ObjectProperty::Toughness
        })
        .parse(input)?;
    let (input, population) = tag("creatures you control").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(population);
    if !remainder.is_empty() {
        return Err(super::oracle_nom::error::oracle_err(remainder));
    }
    let aggregate =
        PropertyAggregate::new(function, property, CardTypeSetSource::Objects { filter })
            .expect("statically valid toughness aggregate");
    Ok((
        input,
        QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(aggregate),
        },
    ))
}

/// CR 202.3 + CR 208.2a: "the greatest <prop> among <A> and <B>" → Max of two
/// single-zone Aggregates. Each operand is decoded through the shared
/// `parse_type_phrase_folding_with_ctx` filter grammar, so per-arm zone/controller
/// semantics (e.g. "noncreature cards in your graveyard" → InZone Graveyard) are
/// unambiguous. Returns None unless both operands parse to non-empty typed
/// filters with the conjunction fully consumed.
fn parse_greatest_among_conjunction(text: &str, ctx: &mut ParseContext) -> Option<QuantityExpr> {
    let (rest, (func, prop)) = parse_greatest_among_prefix(text).ok()?;

    let (filter_a, remainder) = parse_type_phrase_folding_with_ctx(rest, ctx);
    if matches!(filter_a, TargetFilter::Any) || is_empty_typed_filter(&filter_a) {
        return None;
    }

    let (after_and, _) = tag::<_, _, OracleError<'_>>(" and ")
        .parse(remainder.trim_end())
        .ok()?;

    let (filter_b, tail) = parse_type_phrase_folding_with_ctx(after_and, ctx);
    if !tail.trim().is_empty()
        || matches!(filter_b, TargetFilter::Any)
        || is_empty_typed_filter(&filter_b)
    {
        return None;
    }

    Some(QuantityExpr::Max {
        exprs: vec![
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        func,
                        prop,
                        crate::types::ability::CardTypeSetSource::Objects { filter: filter_a },
                    )
                    .expect("statically valid property aggregate"),
                ),
            },
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        func,
                        prop,
                        crate::types::ability::CardTypeSetSource::Objects { filter: filter_b },
                    )
                    .expect("statically valid property aggregate"),
                ),
            },
        ],
    })
}

// CR 604.3: "the total number of cards you own in exile and in your graveyard
// that are Oozes or are named Slime Against Humanity" — type/name filters trail
// the zone list rather than preceding "cards".
fn parse_zone_card_that_are_filter_list(input: &str) -> OracleResult<'_, TargetFilter> {
    fn parse_named_card_filter(input: &str) -> OracleResult<'_, TargetFilter> {
        let (rest, _) = tag("named ").parse(input)?;
        let (rest, name) = alt((
            terminated(take_until(" or are "), peek(tag(" or are "))),
            terminated(take_until(" or "), peek(tag(" or "))),
            take_till1(|c| c == '.' || c == ','),
        ))
        .parse(rest)?;
        Ok((
            rest,
            TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Named {
                name: name.trim().to_string(),
            }])),
        ))
    }

    fn parse_type_card_filter(input: &str) -> OracleResult<'_, TargetFilter> {
        let (rest, filter) = nom_target::parse_type_filter_word(input)?;
        Ok((rest, TargetFilter::Typed(TypedFilter::new(filter))))
    }

    let (mut rest, first) = alt((parse_named_card_filter, parse_type_card_filter)).parse(input)?;
    let mut filters = vec![first];
    loop {
        let Ok((next_rest, _)) =
            alt((tag::<_, _, OracleError<'_>>(" or are "), tag(" or "))).parse(rest)
        else {
            break;
        };
        let (after, next) =
            alt((parse_named_card_filter, parse_type_card_filter)).parse(next_rest)?;
        filters.push(next);
        rest = after;
    }
    let filter = if filters.len() == 1 {
        filters.remove(0)
    } else {
        TargetFilter::Or { filters }
    };
    Ok((rest, filter))
}

fn parse_owned_cards_in_zones_with_property_filter(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (rest, _) = alt((tag("the total number of "), tag("the number of "))).parse(input)?;
    let (rest, _) = alt((tag("cards"), tag("card"))).parse(rest)?;
    let (rest, _) = tag(" you own in ").parse(rest)?;
    let (rest, zones) = separated_list1(
        alt((tag(" and in "), tag(", and in "), tag(", in "))),
        preceded(opt(tag("your ")), nom_quantity::parse_zone_ref_singular),
    )
    .parse(rest)?;
    let (rest, _) = tag(" that are ").parse(rest)?;
    let (rest, filter) = parse_zone_card_that_are_filter_list(rest)?;
    let (rest, _) = opt(tag(".")).parse(rest)?;
    let (rest, _) = eof(rest)?;

    let mut exprs: Vec<QuantityExpr> = zones
        .into_iter()
        .map(|zone| QuantityExpr::Ref {
            qty: QuantityRef::ZoneCardCount {
                zone,
                card_types: Vec::new(),
                filter: Some(filter.clone()),
                scope: CountScope::Owner,
            },
        })
        .collect();

    let expr = if exprs.len() == 1 {
        exprs.remove(0)
    } else {
        QuantityExpr::Sum { exprs }
    };
    Ok((rest, expr))
}

// CR 604.3: Characteristic-defining abilities can define power/toughness using
// card-count quantities.
// CR 404.2: Cards in graveyards and exile are scoped by owner, not controller.
fn parse_owned_cards_in_zones_quantity(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (rest, _) = alt((tag("the total number of "), tag("the number of "))).parse(input)?;
    let (rest, card_types) = nom_quantity::parse_type_filter_list(rest)?;
    let (rest, _) = nom_quantity::parse_card_word(rest)?;
    let (rest, _) = tag(" you own in ").parse(rest)?;
    let (rest, zones) = separated_list1(
        alt((tag(" and in "), tag(", and in "), tag(", in "))),
        preceded(opt(tag("your ")), nom_quantity::parse_zone_ref_singular),
    )
    .parse(rest)?;
    let (rest, _) = eof(rest)?;

    let mut exprs: Vec<QuantityExpr> = zones
        .into_iter()
        .map(|zone| QuantityExpr::Ref {
            qty: QuantityRef::ZoneCardCount {
                zone,
                card_types: card_types.clone(),
                scope: CountScope::Owner,
                filter: None,
            },
        })
        .collect();

    let expr = if exprs.len() == 1 {
        exprs.remove(0)
    } else {
        QuantityExpr::Sum { exprs }
    };
    Ok((rest, expr))
}

/// CR 107.3c + CR 701.9a (discard = hand to graveyard) + CR 701.17a (mill =
/// library to graveyard) + CR 404.1 + CR 111.7 + CR 400.7: "the number of
/// [type] cards [that were] put into your graveyard from your hand or library
/// this turn" (Welcome the Dead). Sole owner of the zone-list forms (1..n origin
/// zones): a single origin collapses to a bare `Ref`, several build a `Sum` of
/// per-origin `ZoneChangeCountThisTurn` refs (disjoint, so exact). Anchored at
/// both ends: the leading "the number of " and `all_consuming` after
/// " this turn".
fn parse_cards_put_into_graveyard_from_zones_quantity(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (rest, refs) = all_consuming(preceded(
        tag("the number of "),
        nom_quantity::parse_cards_put_into_your_graveyard_from_zones,
    ))
    .parse(input)?;
    let mut exprs: Vec<QuantityExpr> = refs
        .into_iter()
        .map(|qty| QuantityExpr::Ref { qty })
        .collect();
    let expr = if exprs.len() == 1 {
        exprs.remove(0)
    } else {
        QuantityExpr::Sum { exprs }
    };
    Ok((rest, expr))
}

/// CR 107.3c + CR 701.17a (mill = library to graveyard) + CR 400.7 +
/// CR 404.1 + CR 111.7: "the number of [type] cards [that were] put into
/// target player's graveyard from their hand or library this turn" (Cruel
/// Calculations). Sole owner of the target-player zone-list forms (1..n origin
/// zones): a single origin collapses to a bare `Ref`, several build a `Sum`
/// of per-origin `ZoneChangeCountThisTurn` refs (disjoint, so exact).
/// Anchored at both ends: the leading "the number of " and `all_consuming`
/// after " this turn". Declines everything the your-form declines, plus mixed
/// possessives and a bare "their graveyard" without the "target player's"
/// head.
fn parse_cards_put_into_target_player_graveyard_from_zones_quantity(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (rest, refs) = all_consuming(preceded(
        tag("the number of "),
        nom_quantity::parse_cards_put_into_target_player_graveyard_from_zones,
    ))
    .parse(input)?;
    let mut exprs: Vec<QuantityExpr> = refs
        .into_iter()
        .map(|qty| QuantityExpr::Ref { qty })
        .collect();
    let expr = if exprs.len() == 1 {
        exprs.remove(0)
    } else {
        QuantityExpr::Sum { exprs }
    };
    Ok((rest, expr))
}

/// CR 608.2c + CR 120.10: "[the] <numeric result> this way", reporting
/// WHICH damage channel the phrase named.
///
/// The damage arm carries a channel because "excess" is an independent qualifier
/// axis over the same verb phrase; every other arm (life, counters) has no excess
/// reading and reports `Total`.
fn parse_previous_effect_amount_this_way(
    input: &str,
) -> nom::IResult<&str, DamageChannel, OracleError<'_>> {
    all_consuming(terminated(
        preceded(
            opt(tag("the ")),
            alt((
                value(DamageChannel::Total, parse_life_paid_or_lost_phrase),
                parse_damage_dealt_phrase,
                value(DamageChannel::Total, parse_dealt_damage_phrase),
                value(DamageChannel::Total, parse_counters_removed_phrase),
            )),
        ),
        tag(" this way"),
    ))
    .parse(input)
}

fn parse_life_paid_or_lost_phrase(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    let (input, _) = opt(take_until("life ")).parse(input)?;
    let (input, _) = tag("life ").parse(input)?;
    let (input, _) = alt((tag("lost"), tag("paid"))).parse(input)?;
    Ok((input, ()))
}

/// CR 120.6 / CR 120.10: "[the] [amount of] [excess] damage dealt this way",
/// reporting which channel the qualifier selected.
///
/// "excess" is a QUALIFIER on the damage, not part of the verb phrase. The prior
/// implementation scanned with a single `take_until("damage dealt")`, which
/// DISCARDS everything before the verb — including the word "excess" — so
/// "the amount of excess damage dealt this way" matched the generic arm and read
/// the TOTAL channel. Razor Rings gained the full 4 instead of the 3 excess; the
/// same silent overcount hit Cramped Vents // Access Maze, Windswift Slice,
/// Ravenous Pursuit, and Unleash the Inferno. An unanchored scan that swallows a
/// semantically load-bearing qualifier reads as supported and is simply wrong.
///
/// The fix is to make the scan STOP AT the qualifier instead of swallowing it.
/// The excess reading is tried first with a scan anchored on
/// `"excess damage dealt"`; only if that fails does the pre-existing permissive
/// total scan run, unchanged. Every phrase that matched before still matches —
/// this is a pure channel correction, not a narrowing.
fn parse_damage_dealt_phrase(input: &str) -> nom::IResult<&str, DamageChannel, OracleError<'_>> {
    if let Ok((rest, _)) = (
        opt(take_until::<_, _, OracleError<'_>>("excess damage dealt")),
        tag::<_, _, OracleError<'_>>("excess damage dealt"),
    )
        .parse(input)
    {
        return Ok((rest, DamageChannel::Excess));
    }
    let (input, _) = opt(take_until("damage dealt")).parse(input)?;
    let (input, _) = tag("damage dealt").parse(input)?;
    Ok((input, DamageChannel::Total))
}

fn parse_dealt_damage_phrase(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    let (input, _) = opt(take_until("dealt damage")).parse(input)?;
    let (input, _) = tag("dealt damage").parse(input)?;
    Ok((input, ()))
}

/// CR 122.1 + CR 608.2c: "[the number of] [<type>] counter[s] removed" — the
/// shared recognizer behind every "counters removed [this way]" reference.
///
/// Anchored at the phrase start: a skipped leading word (a group size, Sage of
/// Hours' "five counters removed this way") would silently drop the count, so
/// a leading group size declines here and is left to the for-each expression
/// grammar. The `not` guard is required because `parse_counter_type_typed`'s
/// open `Generic` arm would otherwise accept "five" as a counter type.
pub(super) fn parse_counters_removed_phrase(
    input: &str,
) -> nom::IResult<&str, Option<CounterType>, OracleError<'_>> {
    fn counter_noun(input: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        alt((tag("counters"), tag("counter"))).parse(input)
    }
    preceded(
        (
            opt(alt((tag("the number of "), tag("number of ")))),
            not(nom_quantity::parse_for_each_group_size),
        ),
        terminated(
            alt((
                map(
                    terminated(
                        nom_primitives::parse_counter_type_typed,
                        (tag(" "), counter_noun),
                    ),
                    Some,
                ),
                value(None, counter_noun),
            )),
            tag(" removed"),
        ),
    )
    .parse(input)
}

/// CR 120.1 + CR 510.1 + CR 120.9 + CR 608.2i + CR 120.2a/120.2b: Parse "[your]
/// opponents who were dealt [combat|noncombat] damage [by <source>] [this turn]"
/// into the `(DamageKindFilter, Option<TargetFilter>)` pair. The damage-kind
/// axis is parameterized: "combat damage" → `CombatOnly` (Tymna the Weaver),
/// "noncombat damage" → `NoncombatOnly`, bare "damage" → `Any` (Furious
/// Spinesplitter, You've Been Caught Stealing). Source `None` = unfiltered;
/// `Some(f)` = a `by <source>` restriction (Estinien Varlineau: "by ~ or a
/// Dragon" → `Or[SelfRef, Typed{Dragon}]`). `Err` means the clause did not
/// match. The whole clause must be consumed (explicit `eof`) so trailing
/// unrecognized text doesn't silently drop.
fn parse_opponent_dealt_damage_clause(
    input: &str,
) -> OracleResult<'_, (DamageKindFilter, Option<TargetFilter>)> {
    let (input, _) = opt(tag("your ")).parse(input)?;
    let (input, _) = alt((tag("opponents"), tag("opponent"))).parse(input)?;
    let (input, _) = tag(" ").parse(input)?;
    let (input, _) = alt((tag("that"), tag("who"))).parse(input)?;
    let (input, _) = tag(" ").parse(input)?;
    let (input, _) = alt((tag("were"), tag("was"))).parse(input)?;
    let (input, _) = tag(" dealt ").parse(input)?;
    let (input, kind) = parse_damage_kind_literal(input)?;
    // CR 120.9: optional "by <source>" restriction. The source phrase is
    // isolated from the optional trailing " this turn" with a combinator
    // (`take_until` / `eof`), then parsed via the `parse_target` + " or " +
    // `merge_or_filters` building block.
    let (input, source) = opt(preceded(tag(" by "), parse_damage_source_chain)).parse(input)?;
    let (input, _) = opt(tag(" this turn")).parse(input)?;
    let (input, _) = eof.parse(input)?;
    Ok((input, (kind, source)))
}

pub(super) fn parse_damage_kind_literal(input: &str) -> OracleResult<'_, DamageKindFilter> {
    alt((
        value(DamageKindFilter::CombatOnly, tag("combat damage")),
        value(DamageKindFilter::NoncombatOnly, tag("noncombat damage")),
        value(DamageKindFilter::Any, tag("damage")),
    ))
    .parse(input)
}

/// CR 120.9 + CR 608.2i: Parse a damage-source phrase ("~", "a Dragon", "~ or a
/// Dragon") into a `TargetFilter`, composing chained "or"-separated subjects via
/// `parse_target` + `merge_or_filters`. The source phrase ends at the optional
/// trailing " this turn" or at end-of-input. Isolating the phrase with
/// `take_until`/`eof` (not `.split`/`.rfind`/`.contains`) lets `parse_target`
/// consume the whole subject without swallowing the duration suffix.
fn parse_damage_source_chain(input: &str) -> OracleResult<'_, TargetFilter> {
    // Isolate the source phrase: everything up to " this turn", or the whole
    // remainder if no duration suffix is present.
    let (rest, phrase) = alt((take_until(" this turn"), nom::combinator::rest)).parse(input)?;
    if phrase.is_empty() {
        return Err(nom::Err::Error(nom::error::Error::new(
            input,
            nom::error::ErrorKind::Tag,
        )));
    }
    let (_, filter) = parse_source_chain_phrase(phrase)?;
    Ok((rest, filter))
}

/// Recursively parse "X or Y or ..." over a fully-isolated source phrase using
/// `parse_target` (which maps "~" → `SelfRef` and "a Dragon" → `Typed{Dragon}`)
/// and `merge_or_filters` to fold the disjunction.
fn parse_source_chain_phrase(phrase: &str) -> OracleResult<'_, TargetFilter> {
    let (rest, first) = parse_damage_source(phrase)?;
    let rest = rest.trim_start();
    if let Ok((after, _)) = tag::<_, _, OracleError<'_>>("or ").parse(rest) {
        let (rest, second) = parse_source_chain_phrase(after)?;
        return Ok((rest, merge_or_filters(first, second)));
    }
    let (rest, _) = eof.parse(rest)?;
    Ok((rest, first))
}

pub(super) fn parse_damage_source(phrase: &str) -> OracleResult<'_, TargetFilter> {
    let (source, rest) = parse_target(phrase);
    if source == TargetFilter::None {
        return Err(nom::Err::Error(OracleError::new(
            phrase,
            nom::error::ErrorKind::Tag,
        )));
    }
    Ok((rest, source))
}

/// CR 508.6: "opponents you attacked [this turn]". Trailing " this turn"
/// optional (durations may be stripped upstream). No collision with "creature
/// you attacked WITH this turn" (`AttackedThisTurn`) — different subject word,
/// no " with".
fn parse_opponents_attacked_clause(input: &str) -> nom::IResult<&str, (), OracleError<'_>> {
    all_consuming((
        alt((tag::<_, _, OracleError<'_>>("opponents"), tag("opponent"))),
        tag(" you attacked"),
        opt(tag(" this turn")),
    ))
    .parse(input)
    .map(|(rest, _)| (rest, ()))
}

/// CR 109.5: "opponent who [scalar predicate]" → `PlayerCount` over opponents
/// matching the per-candidate attribute threshold. The comparator is carried per
/// attribute clause: hand-size accepts both "N or fewer" (LE) and "N or more"
/// (GE); the count-style predicates (cards drawn, battlefield entries) are always
/// "N or more" (GE), so a `map` adapter tags them with `Comparator::GE`.
fn parse_for_each_opponent_player_attribute_clause(clause: &str) -> Option<QuantityRef> {
    let ((relation, attr, comparator, value_expr), rest) = nom_on_lower(clause, clause, |input| {
        let (input, relation) = parse_player_population(input)?;
        let (input, (attr, comparator, value_expr)) = alt((
            parse_life_total_who_attr_clause,
            map(parse_hand_size_who_attr_clause, |(a, c, n)| {
                (a, c, QuantityExpr::Fixed { value: n })
            }),
            parse_comparative_hand_size_who_clause,
            map(parse_cards_drawn_attr_clause, |(a, n)| {
                (a, Comparator::GE, QuantityExpr::Fixed { value: n })
            }),
            map(parse_battlefield_entries_attr_clause, |(a, n)| {
                (a, Comparator::GE, QuantityExpr::Fixed { value: n })
            }),
            // CR 122.1: "opponent who has / with N or more <kind> counters"
            // (Geth's Summons, Wurmquake) — the whole player-counter kind class.
            map(parse_player_counter_attr_clause, |(a, n)| {
                (a, Comparator::GE, QuantityExpr::Fixed { value: n })
            }),
        ))
        .parse(input)?;
        Ok((input, (relation, attr, comparator, value_expr)))
    })?;
    if !rest.is_empty() || relation != PlayerRelation::Opponent {
        return None;
    }
    Some(QuantityRef::PlayerCount {
        filter: PlayerFilter::PlayerAttribute {
            relation,
            attr: Box::new(attr),
            comparator,
            value: Box::new(value_expr),
        },
    })
}

/// CR 109.4 + CR 109.5 + CR 608.2h: "[opponent|player] who controls <more|fewer>
/// <type> than you", counted as the instruction is applied. Hand-size
/// comparisons are read by `parse_for_each_opponent_player_attribute_clause`
/// (opponents only). "who has <more|less> life than you" stays unsupported in
/// this position.
fn parse_for_each_player_comparison_clause(
    clause: &str,
    ctx: &ParseContext,
) -> Option<QuantityRef> {
    let lower = clause.to_ascii_lowercase();
    let (predicate, relation) = parse_player_population(&lower).ok()?;
    let (rest, filter) =
        parse_player_relative_clause(predicate, relation, &mut ctx.clone_throwaway()).ok()?;
    if !rest.is_empty() {
        return None;
    }
    // Comparisons only: presence ("who controls a creature") and thresholds
    // ("8 or more") are GE/EQ and stay unsupported in this position.
    let PlayerFilter::ControlsCount { comparator, .. } = &filter else {
        return None;
    };
    match comparator {
        Comparator::GT | Comparator::LT => Some(QuantityRef::PlayerCount { filter }),
        Comparator::GE | Comparator::LE | Comparator::EQ | Comparator::NE => None,
    }
}

/// CR 119: "whose life total is <comparator> <quantity>" → the candidate player's
/// own life total (CR 119.1), compared under <comparator> to a threshold quantity.
/// Anya, Merciless Angel: "for each opponent whose life total is less than half
/// their starting life total" → LifeTotal LT DivideRounded(StartingLifeTotal, 2,
/// Down). Reuses `parse_life_total_comparator` (the shared life-total ordering
/// grammar) and `nom_quantity::parse_quantity` (the shared threshold grammar) —
/// the exact pair the existential "an opponent's life total is <cmp> <qty>" static
/// condition uses, so this per-candidate predicate's RHS is AST-identical to
/// Anya's indestructible-ability condition RHS. The `PlayerScope` on the LHS ref
/// is inert at runtime (the `PlayerAttribute` resolver reads each candidate player
/// directly); `ScopedPlayer` documents the "each candidate's own life total" read.
fn parse_life_total_who_attr_clause(
    input: &str,
) -> OracleResult<'_, (QuantityRef, Comparator, QuantityExpr)> {
    let (input, _) = tag("whose life total is ").parse(input)?;
    let (input, comparator) = parse_life_total_comparator(input)?;
    let (input, value) = nom_quantity::parse_quantity(input)?;
    Ok((
        input,
        (
            QuantityRef::LifeTotal {
                player: PlayerScope::ScopedPlayer,
            },
            comparator,
            value,
        ),
    ))
}

/// CR 402.1: "who has/have N or fewer|more cards in hand" → the candidate's hand
/// size (CR 402.1, the hand zone), carrying the threshold comparator. "or fewer"
/// lowers to `LE` (Bandit's Talent: "draw an additional card for each opponent who
/// has one or fewer cards in hand"); "or more" lowers to `GE`. Both directions are
/// admitted so the whole "opponent who has N or fewer/more cards in hand" class is
/// covered, not a single card. This is the "who has/have"-anchored companion of
/// `parse_hand_size_attr_clause` (which anchors the "with N or more" GE-only
/// phrasing used by the "the number of …" population path).
fn parse_hand_size_who_attr_clause(
    input: &str,
) -> OracleResult<'_, (QuantityRef, Comparator, i32)> {
    let (input, _) = alt((tag("who has "), tag("who have "))).parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, comparator) = alt((
        value(Comparator::LE, tag(" or fewer cards in hand")),
        value(Comparator::GE, tag(" or more cards in hand")),
    ))
    .parse(input)?;
    Ok((
        input,
        (
            QuantityRef::HandSize {
                player: PlayerScope::ScopedPlayer,
            },
            comparator,
            n as i32,
        ),
    ))
}

/// CR 402.1 + CR 109.5: "who has/have {more|fewer} cards in [their] hand than you" /
/// "who has/have as many cards in hand as you" — the comparative-operand form of
/// the hand-size population predicate (CR 402.1, the hand zone). The reference
/// operand "you" (CR 109.5; for a triggered ability, the controller when it
/// triggered) reuses the SAME `HandSize` noun as the per-candidate attr, so both
/// sides read hand size (Wojek Investigator; Consuming Tide prints "in their
/// hand"). Composed by axis (comparator × noun ×
/// operand), not enumerated full-string tags.
fn parse_comparative_hand_size_who_clause(
    input: &str,
) -> OracleResult<'_, (QuantityRef, Comparator, QuantityExpr)> {
    let (input, _) = alt((tag("who has "), tag("who have "))).parse(input)?;
    let (input, (comparator, connector)) = alt((
        value((Comparator::GT, "than "), tag("more ")),
        value((Comparator::LT, "than "), tag("fewer ")),
        value((Comparator::EQ, "as "), tag("as many ")),
    ))
    .parse(input)?;
    let (input, _) = (tag("cards in "), opt(tag("their ")), tag("hand ")).parse(input)?;
    let (input, _) = tag(connector).parse(input)?;
    // Reference-operand axis; today only "you" → controller. `value`-ready for future refs.
    let (input, ref_scope) = value(PlayerScope::Controller, tag("you")).parse(input)?;
    Ok((
        input,
        (
            QuantityRef::HandSize {
                player: PlayerScope::ScopedPlayer,
            }, // per-candidate (inert scope)
            comparator,
            QuantityExpr::Ref {
                qty: QuantityRef::HandSize { player: ref_scope },
            }, // CR 109.5 operand
        ),
    ))
}

/// CR 402.1 / 119.1 / 122.1f / 404.1: Parse a player population whose scalar
/// attribute crosses a threshold, into `PlayerFilter::PlayerAttribute`. Reached
/// after `"the number of "` has been stripped.
///
/// Grammar (composed by prefix dispatch, not enumerated permutations):
///   `<population> <attr-clause>`
/// where `<population>` fixes the `PlayerRelation` and `<attr-clause>` is one of
/// the per-player-scalar shapes — currently:
///   - `who have <N> or more <kind> counters` → `PlayerCounter { kind }`
///     (Glissa's Retriever; `parse_player_counter_kind` covers poison / rad /
///     experience / ticket, so the whole counter class is handled, not one card).
///   - `with <N> or more cards in hand` → `HandSize` (Wolfcaller's Howl).
///
/// All shapes are `GE`-against-`Fixed(N)` ("N or more"). The embedded
/// `PlayerScope` / `CountScope` is inert at runtime (`candidate_player_scalar`
/// reads the candidate directly), so a neutral `ScopedPlayer` is emitted to
/// document "their" / "each player's own" semantics.
fn parse_player_attribute_predicate(input: &str) -> OracleResult<'_, PlayerFilter> {
    let (input, relation) = parse_player_population(input)?;
    let (input, (attr, count)) = parse_player_attribute_attr_clause(input)?;
    Ok((
        input,
        PlayerFilter::PlayerAttribute {
            relation,
            attr: Box::new(attr),
            comparator: Comparator::GE,
            value: Box::new(QuantityExpr::Fixed { value: count }),
        },
    ))
}

/// CR 102.2 + CR 109.5: Population word fixing the `PlayerRelation`. The
/// optional `"your "` possessive and singular forms are accepted for the
/// grammatically-degenerate phrasings. "opponents"/"opponent" → Opponent;
/// "players"/"player" → All.
fn parse_player_population(input: &str) -> OracleResult<'_, PlayerRelation> {
    let (input, _) = opt(tag("your ")).parse(input)?;
    alt((
        value(PlayerRelation::Opponent, tag("opponents ")),
        value(PlayerRelation::Opponent, tag("opponent ")),
        value(PlayerRelation::All, tag("players ")),
        value(PlayerRelation::All, tag("player ")),
    ))
    .parse(input)
}

/// CR 122.1: "who have/has N or more <kind> counters" or
/// "with N or more <kind> counters" → the candidate's named player-counter total.
/// Delegates kind recognition to the shared `parse_player_counter_kind` grammar so
/// poison / rad / experience / ticket are all covered.
fn parse_player_counter_attr_clause(input: &str) -> OracleResult<'_, (QuantityRef, i32)> {
    let (input, _) = alt((tag("who have "), tag("who has "), tag("with "))).parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more ").parse(input)?;
    let (input, kind) = nom_quantity::parse_player_counter_kind(input)?;
    let (input, _) = tag(" counter").parse(input)?;
    let (input, _) = opt(tag("s")).parse(input)?;
    Ok((
        input,
        (
            QuantityRef::PlayerCounter {
                kind,
                scope: CountScope::ScopedPlayer,
            },
            n as i32,
        ),
    ))
}

/// CR 402.1: "with N or more cards in hand" → the candidate's hand size.
fn parse_hand_size_attr_clause(input: &str) -> OracleResult<'_, (QuantityRef, i32)> {
    let (input, _) = tag("with ").parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more cards in hand").parse(input)?;
    Ok((
        input,
        (
            QuantityRef::HandSize {
                player: PlayerScope::ScopedPlayer,
            },
            n as i32,
        ),
    ))
}

/// CR 404.1: "graveyard with <N> or more cards in it" → a census of every
/// player's graveyard meeting the size threshold (Master's Councillors class:
/// "This creature gets +2/+0 for each graveyard with seven or more cards in
/// it"). Unlike the "opponent(s) with N or more cards in hand" attribute
/// clauses above, the subject noun here IS the zone itself rather than a
/// possessive population word — the implicit population is every player in
/// the game (CR 102.1), since each player owns exactly one graveyard (CR
/// 404.1). Reuses the exact same `PlayerFilter::PlayerAttribute` +
/// `QuantityRef::GraveyardSize` building blocks the hand-size class already
/// uses, just with `PlayerRelation::All` and no leading population word — a
/// sibling zone noun ("hand", "library") would extend this the same way if a
/// future card needs it.
fn parse_for_each_graveyard_size_clause(clause: &str) -> Option<QuantityRef> {
    let (n, rest) = nom_on_lower(clause, clause, |input| {
        let (input, _) = tag("graveyard with ").parse(input)?;
        let (input, n) = nom_primitives::parse_number(input)?;
        let (input, _) = tag(" or more cards in it").parse(input)?;
        Ok((input, n))
    })?;
    if !rest.is_empty() {
        return None;
    }
    Some(QuantityRef::PlayerCount {
        filter: PlayerFilter::PlayerAttribute {
            relation: PlayerRelation::All,
            attr: Box::new(QuantityRef::GraveyardSize {
                player: PlayerScope::ScopedPlayer,
            }),
            comparator: Comparator::GE,
            // A raw `n as i32` would wrap values above `i32::MAX` (e.g.
            // `2_147_483_648` → `i32::MIN`), making the `GE` threshold vacuous
            // — reject rather than silently wrap.
            value: Box::new(QuantityExpr::Fixed {
                value: i32::try_from(n).ok()?,
            }),
        },
    })
}

/// CR 121.1: "who drew N or more cards this turn" → the candidate's draw count.
fn parse_cards_drawn_attr_clause(input: &str) -> OracleResult<'_, (QuantityRef, i32)> {
    let (input, _) = tag("who drew ").parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more cards this turn").parse(input)?;
    Ok((
        input,
        (
            QuantityRef::CardsDrawnThisTurn {
                player: PlayerScope::ScopedPlayer,
            },
            n as i32,
        ),
    ))
}

/// CR 403.3: "who had N or more [type] enter the battlefield under their control
/// this turn" → battlefield-entry count for the candidate.
fn parse_battlefield_entries_attr_clause(input: &str) -> OracleResult<'_, (QuantityRef, i32)> {
    let (input, _) = tag("who had ").parse(input)?;
    let (input, n) = nom_primitives::parse_number(input)?;
    let (input, _) = tag(" or more ").parse(input)?;
    let (input, type_text) =
        take_until(" enter the battlefield under their control this turn").parse(input)?;
    let (input, _) = tag(" enter the battlefield under their control this turn").parse(input)?;
    let (filter, remainder) = parse_type_phrase_folding(type_text.trim());
    if matches!(filter, TargetFilter::Any) || !remainder.trim().is_empty() {
        return Err(nom::Err::Error(OracleError::new(
            input,
            nom::error::ErrorKind::Fail,
        )));
    }
    Ok((
        input,
        (
            QuantityRef::BattlefieldEntriesThisTurn {
                player: PlayerScope::ScopedPlayer,
                filter,
            },
            n as i32,
        ),
    ))
}

/// CR 122.1 + CR 402.1 + CR 121.1 + CR 403.3: Shared attribute-clause tail
/// after an "each player"/"each opponent" subject. Covers counter, hand-size,
/// cards-drawn, and battlefield-entry predicates — the same class as
/// `parse_player_attribute_predicate` without the leading population word.
pub(crate) fn parse_player_attribute_attr_clause(
    input: &str,
) -> OracleResult<'_, (QuantityRef, i32)> {
    alt((
        parse_player_counter_attr_clause,
        parse_hand_size_attr_clause,
        parse_cards_drawn_attr_clause,
        parse_battlefield_entries_attr_clause,
    ))
    .parse(input)
}

fn anaphoric_power_expr() -> QuantityExpr {
    QuantityExpr::Ref {
        qty: QuantityRef::Power {
            scope: ObjectScope::Anaphoric,
            target_slot: crate::types::ability::PowerTargetSlot::Derived,
        },
    }
}

fn anaphoric_toughness_expr() -> QuantityExpr {
    QuantityExpr::Ref {
        qty: QuantityRef::Toughness {
            scope: ObjectScope::Anaphoric,
        },
    }
}

fn parse_anaphoric_power_or_toughness_property(
    input: &str,
) -> nom::IResult<&str, ObjectProperty, OracleError<'_>> {
    alt((
        value(ObjectProperty::Power, tag("its power")),
        value(ObjectProperty::Toughness, tag("its toughness")),
    ))
    .parse(input)
}

fn parse_anaphoric_power_toughness_sum(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (rest, first) = parse_anaphoric_power_or_toughness_property(input)?;
    let (rest, _) = tag(" plus ").parse(rest)?;
    let (rest, second) = parse_anaphoric_power_or_toughness_property(rest)?;

    if matches!(
        (first, second),
        (ObjectProperty::Power, ObjectProperty::Toughness)
            | (ObjectProperty::Toughness, ObjectProperty::Power)
    ) {
        Ok((
            rest,
            QuantityExpr::Sum {
                exprs: vec![anaphoric_power_expr(), anaphoric_toughness_expr()],
            },
        ))
    } else {
        Err(nom::Err::Error(nom::error::Error::new(
            rest,
            nom::error::ErrorKind::Tag,
        )))
    }
}

/// Bind the mana-value grammar to the trigger's demonstrative pin if the
/// current instruction has no nearer object antecedent.
pub(crate) fn parse_event_context_mana_value<'a>(
    input: &'a str,
    ctx: &ParseContext,
) -> OracleResult<'a, (QuantityRef, Option<ObjectProperty>)> {
    let Some(DemonstrativeObjectPin::EventManaValue(subject_types)) = ctx.event_mana_value_pin()
    else {
        return Err(super::oracle_nom::error::oracle_err(input));
    };
    nom_quantity::parse_event_subject_mana_value(input, subject_types)
}

/// Parse event-context quantity references from Oracle text fragments.
/// Returns None for unrecognized patterns (caller falls back to Variable).
pub(crate) fn parse_event_context_quantity(text: &str) -> Option<QuantityExpr> {
    parse_event_context_quantity_with_context(text, &ParseContext::default())
}

/// `parse_event_context_quantity` under the caller's player antecedents and
/// singular event mana-value pin. The composite and named-quantity fallbacks
/// parse under an antecedent-only clone so relative player pronouns can bind
/// (CR 608.2c). The clone's diagnostics are dropped with it.
pub(crate) fn parse_event_context_quantity_with_context(
    text: &str,
    ctx: &ParseContext,
) -> Option<QuantityExpr> {
    let lower = text.to_lowercase();
    let lower = lower.trim();
    if let Ok((_, expr)) =
        all_consuming(nom_quantity::parse_demonstrative_pt_difference).parse(lower)
    {
        return Some(expr);
    }
    if let Ok((_, qty)) = nom_quantity::parse_event_context_mana_produced_by_self(lower) {
        return Some(QuantityExpr::Ref { qty });
    }
    // CR 120.1 + CR 603.2c + CR 608.2c: "opponents dealt damage this way" in
    // trigger-context effects counts the damaged opponents, not the numeric
    // damage amount. Must precede the passive-voice "dealt damage" numeric
    // parser below.
    if let Ok(("", qty)) = nom_quantity::parse_event_context_opponent_dealt_damage(lower) {
        return Some(QuantityExpr::Ref { qty });
    }
    // CR 608.2c + CR 608.2h: "the X <verb>ed/<verb> this way" — numeric result from the
    // preceding effect (or trigger event) in the same resolution. Must check
    // before "that much" to avoid false match on "this way" vs. "this turn".
    // Verb-phrase combinators cover:
    //   - life-payment/loss: "life lost", "life paid"
    //   - combat-damage triggers: "damage dealt" (active voice),
    //     "dealt damage" (passive voice)
    //   - counter-removal chains: "counters removed", "counter removed"
    //     (Sensational Spider-Man's "stun counters removed this way";
    //     `state.last_effect_amount` is stamped by the preceding RemoveCounter).
    // PreviousEffectAmount reads `state.last_effect_amount` or
    // `state.last_effect_excess_amount` (CR 120.10), whichever channel the phrase
    // named — the combinator reports it rather than the caller assuming `Total`.
    // Assuming Total here is precisely what made "the excess damage dealt this
    // way" gain the FULL damage instead of the overkill (Razor Rings).
    if let Ok((_, channel)) = parse_previous_effect_amount_this_way(lower) {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::PreviousEffectAmount {
                channel,
                aggregate: AggregateFunction::Sum,
            },
        });
    }

    // CR 615.5 + CR 609.7: "[the] damage prevented this way" — same shape as
    // the bare form already recognized by `parse_quantity_ref`, but as a
    // complete quantity expression (e.g. "draws cards equal to the damage
    // prevented this way" — Swans of Bryn Argoll). Resolves via
    // `EventContextAmount`, which the prevention applier stamps into
    // `last_effect_count`. Single combinator: optional "the " determiner
    // composed via `nom::combinator::opt` over the bare phrase tag.
    if nom::combinator::all_consuming(nom::sequence::preceded(
        nom::combinator::opt(tag::<_, _, OracleError<'_>>("the ")),
        tag::<_, _, OracleError<'_>>("damage prevented this way"),
    ))
    .parse(lower)
    .is_ok()
    {
        return Some(QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        });
    }

    // CR 608.2c + CR 608.2i: "the greatest number of cards a player discarded
    // this way" — the superlative IS the aggregate axis and is REPORTED by the
    // combinator, never matched and discarded. Grammar lives in
    // `oracle_nom/quantity.rs` per the parser skill's single-authority
    // doctrine; `Ok(("", …))` is the same full-consumption requirement the
    // deleted `all_consuming` tuple expressed.
    if let Ok(("", qty)) = nom_quantity::parse_greatest_discarded_this_way(lower) {
        return Some(QuantityExpr::Ref { qty });
    }

    // CR 614.1a: "that much/many [noun] (plus|minus) N" — Offset over the
    // event-context amount. Composed from independent dimensions:
    //   - quantifier: "that much" | "that many"
    //   - noun (optional): " cards" | " life" | "" (bare quantifier)
    //   - sign: "plus" → +N | "minus" → -N
    //   - N: integer literal
    // Used by Heron of Hope / Angel of Vitality / Leyline of Hope / Pest
    // Rescuer ("you gain that much life plus 1 instead"); Honor Troll, Bilbo,
    // Knight of Dawn's Light, Cleric Class siblings; and the existing draw /
    // mill / scry "that many [cards] plus N" patterns.
    if let Ok((_, (_quantifier, _noun, sign, n))) = nom::combinator::all_consuming((
        alt((tag::<_, _, OracleError<'_>>("that much"), tag("that many"))),
        alt((
            tag::<_, _, OracleError<'_>>(" cards"),
            tag(" life"),
            tag(""),
        )),
        alt((
            value(1i32, tag::<_, _, OracleError<'_>>(" plus ")),
            value(-1i32, tag(" minus ")),
        )),
        nom_primitives::parse_number,
    ))
    .parse(lower)
    {
        return Some(QuantityExpr::Offset {
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            }),
            offset: sign * (n as i32),
        });
    }

    // CR 119.3 + CR 208.1: "its power plus its toughness" / "its toughness
    // plus its power" — sum of Anaphoric power and toughness refs. Both
    // operands use Anaphoric scope so the enclosing clause's subject-injection
    // and the runtime resolver apply identically to the individual "its power"
    // / "its toughness" single-value forms.
    if let Ok(("", expr)) = all_consuming(parse_anaphoric_power_toughness_sum).parse(lower) {
        return Some(expr);
    }

    // CR 706.2: "the result" of a coin flip / die roll — the result amount
    // is exposed via the same EventContextAmount channel that "that much" /
    // "that many" use (Adorable Kitten "You gain life equal to the result"
    // after roll-a-die). Both compile to the same runtime resolver. The whole
    // phrase only: a remainder falls through to the `Offset` arms.
    if let Ok(("", qty)) = nom_quantity::parse_die_result_ref(lower) {
        return Some(QuantityExpr::Ref { qty });
    }

    match lower {
        // allow-noncombinator: dispatching on already-classified pre-trimmed phrase
        "that much" | "that many" | "that many cards" => {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount,
            })
        }
        // CR 608.2k: bare anaphoric "its" — referent bound at parse time by the
        // enclosing clause's subject/target. Emits `Anaphoric` so context
        // remaps (subject-injection -> Source, "itself" -> Target) touch only
        // the pronoun, never an explicit possessive ("the sacrificed
        // creature's power" -> `CostPaidObject`, handled below).
        "its power" => {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Anaphoric,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            })
        }
        "its toughness" => {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Anaphoric,
                },
            })
        }
        "its mana value" | "its converted mana cost" => {
            return Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Anaphoric,
                },
            })
        }
        _ => {}
    }

    // CR 601.2h: "the amount of mana spent to cast <subject>" — dynamic amount
    // referring to the actual paid cost of a spell. `this spell` / `it` / `~`
    // resolve against the ability's source object (Molten Note); `that spell`
    // resolves against the triggering event's source (Adamant family,
    // Expressive Firedancer conditional rider).
    if let Some(qty) = parse_mana_spent_to_cast_amount(lower) {
        return Some(QuantityExpr::Ref { qty });
    }

    if let Ok((_, (qty, Some(_)))) =
        all_consuming(|i| parse_event_context_mana_value(i, ctx)).parse(lower)
    {
        return Some(QuantityExpr::Ref { qty });
    }

    // CR 608.2k / CR 608.2c: Decompose possessive noun phrases: "{referent}'s {property}".
    // The prefix classifier (`classify_possessive_referent`) picks the
    // ObjectScope per the prefix's grammatical role:
    //   - participle adjective + type ("the sacrificed creature's power",
    //     "the destroyed creature's power", "the revealed card's mana value")
    //     → `CostPaidObject` (CR 608.2k cost / trigger-condition referent).
    //   - bare demonstrative ("that card's mana value", "that creature's
    //     power", "that spell's mana value", "the creature's toughness") →
    //     `Demonstrative` (CR 608.2c earlier-instruction referent — Yuriko /
    //     Dark Confidant issue #511 class).
    // Neither the participle nor the demonstrative form is ever rewritten by
    // the subject-injection / "itself" remaps — unlike the bare pronoun "its"
    // arms above, which emit `Anaphoric` precisely so they can be remapped.
    if let Some((prefix, suffix)) = lower.split_once("'s ") {
        let suffix = suffix.trim();
        if let Some(scope) = classify_possessive_referent(prefix.trim()) {
            // CR 608.2k / 608.2c: the trailing property word maps to the
            // referenced object's characteristic. Nom `alt` over the property
            // keywords (longest-match first for "mana value" variants).
            let qty = alt((
                value(
                    QuantityRef::ObjectManaValue { scope },
                    alt((
                        tag::<_, _, OracleError<'_>>("mana value"),
                        tag("converted mana cost"),
                    )),
                ),
                value(
                    QuantityRef::Power {
                        scope,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                    tag("power"),
                ),
                value(QuantityRef::Toughness { scope }, tag("toughness")),
            ))
            .parse(suffix)
            .ok()
            .filter(|(rest, _): &(&str, QuantityRef)| rest.is_empty())
            .map(|(_, qty)| qty);
            if let Some(qty) = qty {
                return Some(QuantityExpr::Ref { qty });
            }
        }
    }

    // CR 604.3: Composite quantity expressions ("N plus/minus [inner]", "twice [inner]")
    // delegate to parse_cda_quantity — the single authority for offset/multiply grammar.
    // Limited to composite variants so atomic refs still flow through the
    // TargetPower/TargetLifeTotal exclusion in the fallback below.
    match parse_cda_quantity_with_context(lower, &mut ctx.clone_player_antecedents()) {
        Some(qty @ (QuantityExpr::Offset { .. } | QuantityExpr::Multiply { .. })) => {
            return Some(qty);
        }
        // CR 608.2c + CR 400.7j: a bare "the number of <type> {returned | put into
        // a graveyard} this way" — no arithmetic wrapper — still resolves against
        // the tracked set. The fallback below strips the leading "the " and would
        // break the "the number of" guard, so admit the tracked-set refs here
        // (Volcanic Eruption's no-multiplier count). Other atomic refs still fall
        // through to the TargetPower/TargetLifeTotal exclusion.
        Some(
            qty @ QuantityExpr::Ref {
                qty: QuantityRef::FilteredTrackedSetSize { .. } | QuantityRef::TrackedSetSize,
            },
        ) => {
            return Some(qty);
        }
        _ => {}
    }

    // Fall back to parse_quantity_ref for named quantity patterns
    // (e.g., "the life you've lost this turn" → LifeLost).
    // Strip leading "the " article before matching. If that fails, try the full
    // phrase only for CommanderManaValue — that grammar requires the leading
    // article (Stinging Study's "where X is the mana value of a commander…").
    // Keep broader object-count phrases on the stripped path so context-aware
    // callers can still bind "they control" through parse_cda_quantity_with_context.
    // Exclude target-referent variants (TargetPower, TargetLifeTotal) — these
    // reference a targeting selection, not an event-context source object.
    let stripped = tag::<_, _, OracleError<'_>>("the ")
        .parse(lower)
        .map_or(lower, |(r, _)| r);
    if let Some(qty) =
        parse_quantity_ref_with_context(stripped, &mut ctx.clone_player_antecedents())
    {
        if !matches!(
            qty,
            QuantityRef::Power {
                scope: crate::types::ability::ObjectScope::Target,
                ..
            } | QuantityRef::LifeTotal {
                player: PlayerScope::Target
            }
        ) {
            return Some(QuantityExpr::Ref { qty });
        }
    }
    if let Some(qty @ QuantityRef::CommanderManaValue { .. }) =
        parse_quantity_ref_with_context(lower, &mut ctx.clone_player_antecedents())
    {
        return Some(QuantityExpr::Ref { qty });
    }

    None
}

/// CR 601.2h: Recognize "the amount of mana [you] spent to cast <subject>" /
/// "the amount of mana spent to cast <subject>" and map the subject phrase to
/// the correct `QuantityRef`.
///
/// - `this spell` / `it` / `~` / `this creature` → self-scoped spent-mana ref (spell
///   resolution reading its own cost; Molten Note).
/// - `that spell` / `that creature` → triggering-spell spent-mana ref (trigger
///   effect reading the triggering spell's cost; Wildgrowth Archaic,
///   Expressive Firedancer rider, Mana Sculpt rider).
fn parse_mana_spent_to_cast_amount(input: &str) -> Option<QuantityRef> {
    // Consume optional leading "the ", then the shared "amount of " head.
    let rest = tag::<_, _, OracleError<'_>>("the ")
        .parse(input)
        .map_or(input, |(r, _)| r);
    let rest = tag::<_, _, OracleError<'_>>("amount of ")
        .parse(rest)
        .ok()?
        .0;

    // CR 107.4h: "{S} spent to cast <subject>" — the snow mana symbol refers to
    // mana produced by a snow source. `FromSource` counts exactly the spent-mana
    // snapshots whose PRODUCING source matches the filter (game/quantity.rs).
    // Graven Lore, Blessing of Frost, Blood on the Snow.
    if let Ok((subject, _)) = nom_quantity::parse_snow_mana_symbol(rest) {
        let subject = tag::<_, _, OracleError<'_>>(" spent to cast ")
            .parse(subject)
            .ok()?
            .0;
        let (_, scope) = nom_quantity::parse_mana_spent_self_subject(subject).ok()?;
        return Some(QuantityRef::ManaSpentToCast {
            scope,
            metric: crate::types::ability::CastManaSpentMetric::FromSource {
                source_filter: nom_quantity::snow_source_filter(),
            },
        });
    }

    // "mana [you] spent to cast <subject>" — total mana paid.
    let subject = alt((
        value((), tag::<_, _, OracleError<'_>>("mana you spent to cast ")),
        value((), tag("mana spent to cast ")),
    ))
    .parse(rest)
    .ok()?
    .0;

    // The subject anaphora IS the scope signal (CR 400.7d). Delegate to the
    // shared `parse_mana_spent_self_subject` combinator — the single authority —
    // instead of re-listing the pronouns here. That duplicate list is why Toph,
    // Greatest Earthbender ("...spent to cast her") fell through to a raw-text
    // `QuantityRef::Variable` and resolved to 0.
    let (_, scope) = nom_quantity::parse_mana_spent_self_subject(subject).ok()?;
    Some(QuantityRef::ManaSpentToCast {
        scope,
        metric: crate::types::ability::CastManaSpentMetric::Total,
    })
}

/// CR 608.2k / CR 608.2c: Classify the prefix of a `"<referent>'s <property>"` possessive
/// noun phrase and return the appropriate `ObjectScope` for the property's
/// owning object — or `None` if the prefix is not a recognized referent.
///
/// Two distinct classes share the same possessive grammar but differ in the CR
/// rule that licenses the reference and therefore in the runtime fallback order
/// (`game/quantity.rs`):
///
/// - **Participle adjective + type** ("the sacrificed creature", "the exiled
///   card", "the revealed creature") → [`ObjectScope::CostPaidObject`].
///   CR 608.2k authorizes references to "a specific untargeted object that has
///   been previously referred to by [the] ability's cost or trigger
///   condition." The participle names which earlier event introduced the
///   referent (sacrificed = cost, destroyed = trigger condition, etc.), so
///   slot 1 (`cost_paid_object`) is the canonical first slot, with the trigger
///   source and `effect_context_object` as later fallbacks. Greater Good
///   (issue #338) and the cost-referent class depend on this priority.
///
/// - **Bare demonstrative** ("that creature", "that card", "that spell", "the
///   creature") → [`ObjectScope::Demonstrative`]. CR 608.2c (the "follow
///   instructions in the order written / apply the rules of English to the
///   text" anaphora rule) makes the antecedent the *most recent earlier
///   effect instruction* in the same ability. The runtime `Demonstrative` arm
///   (shared with `Anaphoric`) inverts the slot order accordingly: slot 1 is
///   `effect_context_object` (the revealed / moved / effect-sacrificed
///   object), then the trigger source (CR 608.2k trigger-condition referent),
///   then `cost_paid_object`. This is the Yuriko, the Tiger's Shadow / Dark
///   Confidant class (issue #511): a reveal earlier in the same ability binds
///   "that card's" to the revealed card, not to the trigger source. The
///   dedicated variant (vs. the pronoun `Anaphoric`) is what keeps the
///   subject-injection rewrite from clobbering this fixed antecedent.
///
/// Picking the scope at parse time (rather than always emitting one or the
/// other) lets the runtime consult the right slot priority for each
/// grammatical form without per-card resolution rules.
fn classify_possessive_referent(prefix: &str) -> Option<ObjectScope> {
    // Consume the determiner ("that " or "the ") via nom `alt(tag(...))`.
    // Anything that doesn't begin with one of these determiners is not an
    // anaphoric possessive — return None.
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("that "),
        tag::<_, _, OracleError<'_>>("the "),
    ))
    .parse(prefix)
    .ok()?;

    // CR 608.2k: a participle-possessive adjective ("the destroyed creature",
    // "the revealed card") binds the referent to the cost-paid /
    // trigger-condition object. Each adjective names an earlier cost
    // (sacrifice/exile/discard) or trigger-condition (destroy, counter,
    // return, target, reveal, draw, copy) event in the same ability. The
    // adjective MUST be followed by a full object type phrase — otherwise
    // `"the targeted player"` would match the `targeted` participle even
    // though CR 608.2k object references do not apply to players.
    if all_consuming((
        parse_possessive_participle,
        tag(" "),
        parse_possessive_object_type,
    ))
    .parse(rest)
    .is_ok()
    {
        return Some(ObjectScope::CostPaidObject);
    }

    // CR 608.2c: bare demonstrative / definite possessive — "that <type>" /
    // "the <type>" with no participle adjective in between. The type word must
    // be the entire remainder (no trailing modifiers), which `all_consuming`
    // enforces. Emits `Demonstrative` (NOT the pronoun `Anaphoric`): the
    // antecedent is a full noun phrase fixed by the Oracle text, so the
    // subject-injection rewrite must never rebind it (Creature Bond, Erratic
    // Explosion). At runtime it resolves identically to `Anaphoric`.
    if nom::combinator::all_consuming(parse_possessive_object_type)
        .parse(rest)
        .is_ok()
    {
        return Some(ObjectScope::Demonstrative);
    }

    None
}

/// CR 608.2k: Recognize a participle adjective that names an earlier cost or
/// trigger-condition event in the same ability. The participle binds the
/// possessive referent to the cost-paid / event-condition object:
///
/// - cost participles: `sacrificed`, `exiled`, `discarded`, `milled`, `targeted`
/// - trigger-condition participles: `destroyed`, `countered`, `returned`,
///   `revealed`, `drawn`, `copied`, `discovered`
///
/// The combinator only consumes the participle word; callers MUST follow with
/// a whitespace boundary + an object type (via [`parse_possessive_object_type`])
/// to avoid matching prefixes like `"targeter"` or `"revealed cards face down"`.
fn parse_possessive_participle(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        alt((
            // alt() has an arity limit; group cost vs. trigger-condition forms.
            alt((
                tag("sacrificed"),
                tag("exiled"),
                tag("discarded"),
                tag("milled"),
                tag("targeted"),
            )),
            alt((
                tag("destroyed"),
                tag("countered"),
                tag("returned"),
                tag("revealed"),
                tag("drawn"),
                tag("copied"),
                tag("discovered"),
            )),
        )),
    )
    .parse(input)
}

/// CR 205: Recognize the object-type phrase that follows the
/// determiner (and optional participle) in a possessive prefix.
///
/// Decomposes as `opt(supertype) + type_word`, reusing the shared
/// `oracle_nom::target::parse_supertype_prefix` building block (CR 205.4a
/// supertypes) for the optional adjective. This covers both bare single-word
/// forms (`"creature"`, `"artifact"`, `"permanent"`) and composed forms
/// (`"legendary creature"`, `"snow land"`, `"basic land"`) without
/// enumerating verbatim multi-word strings.
///
/// The bare type word is a *singular* card type or the `token` referent:
///
/// - Card types per CR 205.2/205.3: `creature`, `artifact`, `enchantment`,
///   `card`, `spell`, `permanent`, `planeswalker`, `land`, `battle`,
///   `instant`, `sorcery`.
/// - Token referent per CR 109.1 / CR 110.5: a non-card object that can still
///   anchor a possessive reference. Not a CR 205 type, so listed explicitly.
///
/// Plural forms (`creatures'`) are rejected — Oracle text possessives are
/// always singular (`the sacrificed creature's`). Plurals also cannot reach
/// this combinator through `parse_event_context_quantity` because the caller
/// splits on `"'s "` (apostrophe + s + space), and `creatures' power` has
/// `s' ` (no `'s ` substring) — but listing only singular forms here pins the
/// invariant at the parser layer, not the caller.
fn parse_possessive_object_type(input: &str) -> OracleResult<'_, ()> {
    // Optional supertype prefix consumes a trailing space.
    let (rest, _) = opt(nom_target::parse_supertype_prefix).parse(input)?;
    // Singular object-type words. Order matters where one is a prefix of
    // another: none of these share a prefix, so any order works.
    value(
        (),
        alt((
            tag("creature"),
            tag("artifact"),
            tag("enchantment"),
            tag("planeswalker"),
            tag("permanent"),
            tag("battle"),
            tag("instant"),
            tag("sorcery"),
            tag("land"),
            tag("spell"),
            tag("card"),
            tag("token"),
        )),
    )
    .parse(rest)
}

/// CR 400.7 + CR 608.2c: Match "<noun> exiled from <possessive> hand this way"
/// — used by Deadly Cover-Up's "draws a card for each card exiled from their
/// hand this way." Tries the `exiled from <possessive> hand` combinator at
/// every word boundary and returns `Some(())` on the first match.
fn try_parse_exiled_from_hand_this_way(lower: &str) -> Option<()> {
    crate::parser::oracle_nom::primitives::scan_at_word_boundaries(lower, |input| {
        let (rest, _) = tag::<_, _, OracleError<'_>>("exiled from ").parse(input)?;
        let (rest, _) = alt((
            value((), tag::<_, _, OracleError<'_>>("their hand")),
            value((), tag("your hand")),
            value((), tag("its owner's hand")),
            value((), tag("that player's hand")),
        ))
        .parse(rest)?;
        Ok((rest, ()))
    })
}

/// CR 608.2c + CR 122.1: Detect "counter[s] removed this way" — the for-each
/// quantifier shape produced by cards that drain self-counters and reference
/// the count in a downstream effect (Coalition Relic, Storage Counter cycle).
///
/// We accept the singular and plural forms with or without a leading
/// counter-type word. The combinator is anchored at the phrase start (a
/// skipped leading group size would drop the count) and accepts
/// "counter removed this way", "counters removed this way", or
/// "<type> counter[s] removed this way".
/// The counter-type word, when present, is intentionally NOT extracted —
/// the resolved quantity is whatever the parent `Effect::RemoveCounter`
/// removed, and the parent already restricts by counter type.
/// Returns true when the filter carries information that can restrict the
/// tracked set beyond the default (all objects moved by the preceding effect).
/// Only `Any` is trivial; even a plain type/subtype filter can matter when the
/// parent effect moved a wider set.
fn filter_is_nontrivial_for_tracked_set(filter: &crate::types::ability::TargetFilter) -> bool {
    !matches!(filter, crate::types::ability::TargetFilter::Any)
}

/// CR 608.2c + CR 614.6: Try to parse a "for each <filter> [that was/were]
/// <verb> this way" clause, where `<verb>` is one of the producer keyword
/// actions. Returns the optional restricting filter (`None` = trivial → fall
/// through to plain `TrackedSetSize`) PAIRED with the producer action the verb
/// names (`caused_by`):
///
///   - destroyed this way → `Destroyed` (CR 701.8a).
///   - sacrificed this way → `Sacrificed` (CR 701.21a).
///   - milled this way → `Milled` (CR 701.17a).
///   - discarded this way → `Discarded` (CR 701.9a).
///   - exiled this way → `Exiled` (CR 701.13a).
///   - tapped this way → `Tapped` (CR 701.26a). Its suffixes all keep the
///     leading space, so "untapped this way" is never read as a tap.
///
/// Uses `terminated(take_until(suffix), tag(suffix))` to split at each
/// recognized suffix, then delegates the prefix to `parse_type_phrase_folding`. The
/// `caused_by` action lets the resulting `FilteredTrackedSetSize` count only the
/// members the matching verb produced within a merged chain set — disjoint from
/// same-destination actions and stable under replacement redirection (#2932).
fn parse_destroyed_or_sacrificed_this_way_filter(
    lower: &str,
) -> Option<(Option<TargetFilter>, ThisWayCause)> {
    // Each (suffix, producer action) is tried in order; the first complete match
    // wins. Longer/more-specific suffixes precede shorter ones so "that was
    // destroyed this way" is preferred over "destroyed this way".
    let suffixes: &[(&str, ThisWayCause)] = &[
        (" that was destroyed this way", ThisWayCause::Destroyed),
        (" that were destroyed this way", ThisWayCause::Destroyed),
        (" destroyed this way", ThisWayCause::Destroyed),
        ("destroyed this way", ThisWayCause::Destroyed),
        (" that was sacrificed this way", ThisWayCause::Sacrificed),
        (" that were sacrificed this way", ThisWayCause::Sacrificed),
        (" sacrificed this way", ThisWayCause::Sacrificed),
        ("sacrificed this way", ThisWayCause::Sacrificed),
        (" that was milled this way", ThisWayCause::Milled),
        (" that were milled this way", ThisWayCause::Milled),
        (" milled this way", ThisWayCause::Milled),
        ("milled this way", ThisWayCause::Milled),
        (" that was discarded this way", ThisWayCause::Discarded),
        (" that were discarded this way", ThisWayCause::Discarded),
        (" discarded this way", ThisWayCause::Discarded),
        ("discarded this way", ThisWayCause::Discarded),
        (" that was exiled this way", ThisWayCause::Exiled),
        (" that were exiled this way", ThisWayCause::Exiled),
        (" exiled this way", ThisWayCause::Exiled),
        ("exiled this way", ThisWayCause::Exiled),
        (" that was tapped this way", ThisWayCause::Tapped),
        (" that were tapped this way", ThisWayCause::Tapped),
        (" tapped this way", ThisWayCause::Tapped),
    ];
    for &(suffix, cause) in suffixes {
        // terminated(take_until(suffix), tag(suffix)) parses the noun-phrase
        // prefix, then consumes the suffix exactly, leaving an empty remainder.
        let result: OracleResult<'_, &str> =
            terminated(take_until(suffix), tag(suffix)).parse(lower);
        if let Ok(("", filter_phrase)) = result {
            // CR 700.1: "card" is the zone-agnostic head noun for the discarded
            // members ("nonland card discarded this way"). parse_type_phrase_folding maps
            // it to TypeFilter::Card (matches every card type), so "nonland card"
            // yields [Card, Non(Land)] — counting nonland instants/sorceries too.
            // It must NOT be narrowed to TypeFilter::Permanent: a nonland instant
            // discarded by Seasoned Pyromancer is still counted (CR 701.9a).
            let (filter, remainder) =
                crate::parser::oracle_target::parse_type_phrase_folding(filter_phrase.trim());
            if remainder.trim().is_empty() {
                return Some((Some(filter), cause));
            }
            // A suffix matched but the filter is trivial or the phrase
            // didn't fully consume — fall through to TrackedSetSize.
            return Some((None, cause));
        }
    }
    None
}

/// CR 608.2c + CR 400.7j + CR 701.8a: "the number of <type> {returned | put into
/// a graveyard} this way" — count from the tracked set populated by the preceding
/// bounce/destroy in the sub_ability chain. Mirrors
/// `parse_destroyed_or_sacrificed_this_way_filter` but with a LANDING-ZONE suffix
/// table (return-to-hand and put-into-graveyard) and `caused_by: None` — the
/// tracked-set publication for these zone changes is not action-discriminated.
///
/// - "returned this way": Barrel Down Sokenzan ("twice the number of Mountains
///   returned this way", via the "twice " recursion).
/// - "put into a graveyard this way": Volcanic Eruption ("the number of Mountains
///   put into a graveyard this way"). CR 701.8a: destroy moves the permanent to
///   its owner's graveyard; CR 400.7j: the same effect can find those objects.
///
/// The type filter must be SPECIFIC and controller-agnostic to qualify (mirrors
/// `parse_filtered_tracked_set_this_way`'s triviality rule, with an added
/// controller guard):
///
/// - a generic/typeless "card" (`TypeFilter::Card` / empty) is the unfiltered
///   count — return `None` so it stays unsupported (Builder's Bane's bare-card
///   phrasings never silently count the whole set);
/// - a controller-bearing prefix ("artifacts they controlled") expresses a
///   per-recipient scope that a fixed tracked-set filter cannot represent, so it
///   is rejected — Builder's Bane stays `Unimplemented` rather than mis-resolving.
fn parse_filtered_landing_zone_this_way(lower: &str) -> Option<QuantityRef> {
    // Composed landing-zone tail grammar (one nom production, not a string-table
    // loop): `<type phrase> [that was|that were]? (returned | put into a
    // graveyard) this way`. `parse_type_phrase_folding` consumes the noun phrase; the
    // tail is a shared optional relative clause (`opt(alt(..))`) plus an `alt()`
    // over the landing-zone verb phrases, terminated by "this way".
    let (filter, remainder) = crate::parser::oracle_target::parse_type_phrase_folding(lower);

    // Require a specific, controller-agnostic type filter. A typeless or generic
    // "card" filter is the unfiltered count; a controller-bearing filter is
    // per-recipient (Builder's Bane) — both stay unsupported.
    match &filter {
        TargetFilter::Typed(typed)
            if typed.controller.is_none()
                && !typed.type_filters.is_empty()
                && !typed
                    .type_filters
                    .iter()
                    .all(|t| matches!(t, TypeFilter::Card)) => {}
        _ => return None,
    }

    // Parse the composed landing-zone tail off the type phrase's remainder.
    let rest = remainder.trim_start();
    let (rest, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("that was "),
        tag::<_, _, OracleError<'_>>("that were "),
    )))
    .parse(rest)
    .ok()?;
    // CR 614.6: "put into a graveyard" names the destination the member must
    // have actually reached; "returned" prints for both bounce destinations and
    // so names none.
    let (rest, destination) = alt((
        value(None, tag::<_, _, OracleError<'_>>("returned")),
        map(
            preceded(tag("put into "), parse_graveyard_destination_phrase),
            Some,
        ),
    ))
    .parse(rest)
    .ok()?;
    let (rest, _) = tag::<_, _, OracleError<'_>>(" this way").parse(rest).ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(QuantityRef::FilteredTrackedSetSize {
        filter: Box::new(filter),
        caused_by: None,
        destination,
    })
}

/// CR 608.2c + CR 613.1b: "one <they | that player> gained control of this way" — the members of the chain tracked set whose control the instruction changed.
fn parse_control_gained_this_way(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::FilteredTrackedSetSize {
            filter: Box::new(TargetFilter::Any),
            caused_by: Some(ThisWayCause::ControlGained),
            destination: None,
        },
        (
            tag("one "),
            alt((tag("they "), tag("that player "))),
            tag("gained control of this way"),
        ),
    )
    .parse(input)
}

fn parse_filtered_revealed_this_way(lower: &str) -> Option<QuantityRef> {
    for suffix in [" revealed this way", "revealed this way"] {
        let result: OracleResult<'_, &str> =
            terminated(take_until(suffix), tag(suffix)).parse(lower);
        if let Ok(("", filter_phrase)) = result {
            let (filter, remainder) =
                crate::parser::oracle_target::parse_type_phrase_folding(filter_phrase.trim());
            if !remainder.trim().is_empty() {
                continue;
            }
            if filter_is_nontrivial_for_tracked_set(&filter) {
                return Some(QuantityRef::FilteredTrackedSetSize {
                    filter: Box::new(filter),
                    caused_by: None,
                    destination: None,
                });
            }
            return Some(QuantityRef::TrackedSetSize);
        }
    }
    None
}

fn parse_filtered_destroyed_this_way(lower: &str) -> Option<QuantityRef> {
    match parse_destroyed_or_sacrificed_this_way_filter(lower)? {
        (Some(filter), cause) if filter_is_nontrivial_for_tracked_set(&filter) => {
            Some(QuantityRef::FilteredTrackedSetSize {
                filter: Box::new(filter),
                caused_by: Some(cause),
                destination: None,
            })
        }
        _ => None,
    }
}

fn parse_destroyed_or_sacrificed_this_way_quantity(lower: &str) -> Option<QuantityRef> {
    match parse_destroyed_or_sacrificed_this_way_filter(lower)? {
        (Some(filter), cause) if filter_is_nontrivial_for_tracked_set(&filter) => {
            Some(QuantityRef::FilteredTrackedSetSize {
                filter: Box::new(filter),
                caused_by: Some(cause),
                destination: None,
            })
        }
        // CR 608.2c: a bare "<verb> this way" with no restricting filter counts
        // the whole tracked set; `TrackedSetSize` reads it id-only (no action
        // discrimination), matching legacy behavior.
        _ => Some(QuantityRef::TrackedSetSize),
    }
}

/// CR 122.1 + CR 608.2c: "[<type>] counter[s] removed this way", anchored at
/// the phrase start (see [`parse_counters_removed_phrase`]).
pub(crate) fn parse_counters_removed_this_way(input: &str) -> OracleResult<'_, QuantityRef> {
    value(
        QuantityRef::PreviousEffectAmount {
            channel: DamageChannel::Total,
            aggregate: AggregateFunction::Sum,
        },
        terminated(parse_counters_removed_phrase, tag(" this way")),
    )
    .parse(input)
}

/// Parse the clause after "for each" into a `QuantityExpr`, supporting
/// the conjunction form "X and each Y" by emitting `QuantityExpr::Sum`.
/// A single-segment clause delegates to `parse_for_each_clause` and
/// returns a bare `Ref` to avoid a degenerate `Sum` with one element.
///
/// Class: A-Alrund ("+1/+1 for each card in your hand and each foretold
/// card you own in exile") and ~21 similar cards in the database.
pub(crate) fn parse_for_each_clause_expr(clause: &str) -> Option<QuantityExpr> {
    parse_for_each_clause_expr_with_parser(clause, parse_for_each_clause)
}

/// CR 611.3a: The provenance-preserving entry, for the one caller that CAN bind
/// the anaphor — `oracle_static`, whose `lower_static_ir` knows the affected set
/// and so knows whether "it" names the source or each affected object.
/// `subject_number` is the static subject's verb-agreement number (see
/// `parse_for_each_clause_deferred`).
pub(crate) fn parse_for_each_clause_expr_deferred(
    clause: &str,
    subject_number: Option<AnaphorNumber>,
) -> Option<QuantityExpr> {
    parse_for_each_clause_expr_with_parser(clause, move |segment| {
        parse_for_each_clause_deferred(segment, subject_number)
    })
}

/// "Other spell(s) cast this turn" (Storm Entity class): all spells cast this
/// turn by any player, excluding the resolving spell. Composes
/// `SpellsCast { scope: All }` with offset −1, clamped at zero.
/// Uses `All` (not `Controller`) because Oracle text counts every other
/// spell, including opponents'.
fn parse_other_spells_cast_this_turn_for_each(clause: &str) -> Option<QuantityExpr> {
    let (rest, _) = (
        tag::<_, _, OracleError<'_>>("other "),
        alt((tag("spell"), tag("spells"))),
        tag(" cast this turn"),
    )
        .parse(clause.trim())
        .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }
    Some(QuantityExpr::ClampMin {
        inner: Box::new(QuantityExpr::Offset {
            inner: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::SpellsCast {
                    scope: CountScope::All,
                    filter: None,
                    window: TurnWindow::ThisTurn,
                },
            }),
            offset: -1,
        }),
        minimum: 0,
    })
}

pub(crate) fn parse_for_each_clause_expr_with_context(
    clause: &str,
    ctx: &ParseContext,
) -> Option<QuantityExpr> {
    parse_for_each_clause_expr_with_parser(clause, |segment| {
        parse_for_each_clause_with_context(segment, ctx)
    })
}

fn parse_for_each_clause_expr_with_parser(
    clause: &str,
    parse_clause: impl Fn(&str) -> Option<QuantityRef> + Copy,
) -> Option<QuantityExpr> {
    use nom::branch::alt;
    use nom::bytes::complete::{tag, take_until};
    use nom::combinator::rest;
    use nom::multi::separated_list1;

    let clause = clause.trim().trim_end_matches('.');

    if let Some(expr) = parse_other_spells_cast_this_turn_for_each(clause) {
        return Some(expr);
    }

    if let Ok((rest, expr)) = parse_target_hand_type_or_color_clause(clause) {
        if rest.is_empty() {
            return Some(expr);
        }
    }

    if let Some((rest, expr)) =
        parse_for_each_beyond_first_clause_expr_with_parser(clause, parse_clause)
    {
        return rest.is_empty().then_some(expr);
    }

    if let Some(expr) = parse_for_each_short_of_clause_expr_with_parser(clause, parse_clause) {
        return Some(expr);
    }

    if let Some(expr) = parse_for_each_grouped_clause_expr_with_parser(clause, parse_clause) {
        return Some(expr);
    }

    fn segment(i: &str) -> nom::IResult<&str, &str, OracleError<'_>> {
        alt((take_until(" and each "), rest)).parse(i)
    }
    let mut split = separated_list1(tag::<_, _, OracleError<'_>>(" and each "), segment);
    let segments: Vec<&str> = split
        .parse(clause)
        .map(|(_, v)| v)
        .unwrap_or_else(|_| vec![clause]);

    let refs: Option<Vec<QuantityRef>> = segments.iter().map(|s| parse_clause(s.trim())).collect();
    let mut exprs: Vec<QuantityExpr> = refs?
        .into_iter()
        .map(|qty| QuantityExpr::Ref { qty })
        .collect();
    if exprs.len() == 1 {
        return exprs.pop();
    }
    Some(QuantityExpr::Sum { exprs })
}

/// CR 702.23a + CR 107.1b: "for each [object] beyond the first" composes a
/// normal object-count quantity with an offset of -1, clamped at zero. This
/// preserves the shared `for each` grammar and keeps "beyond the first" as an
/// expression modifier rather than adding a leaf-level `QuantityRef` variant.
fn parse_for_each_beyond_first_clause_expr_with_parser(
    input: &str,
    parse_clause: impl Fn(&str) -> Option<QuantityRef>,
) -> Option<(&str, QuantityExpr)> {
    let (input, base_clause) = terminated::<_, _, OracleError<'_>, _, _>(
        take_until(" beyond the first"),
        tag(" beyond the first"),
    )
    .parse(input)
    .ok()?;
    let qty = parse_clause(base_clause)?;
    let count_minus_one = QuantityExpr::Offset {
        inner: Box::new(QuantityExpr::Ref { qty }),
        offset: -1,
    };
    Some((
        input,
        QuantityExpr::ClampMin {
            inner: Box::new(count_minus_one),
            minimum: 0,
        },
    ))
}

/// CR 107.1b + CR 608.2c: "for each <noun> less than N <qualifier>" (or
/// "fewer than N") counts how far the qualified count of `<noun>` falls short of
/// N: N minus the count of "<noun> <qualifier>", clamped at zero because a
/// calculation that yields a negative number uses zero. Truce: "for each card
/// less than two a player draws this way". The noun is a single type word, so a
/// property comparison ("creature with power less than 0") never matches here.
fn parse_for_each_short_of_clause_expr_with_parser(
    input: &str,
    parse_clause: impl Fn(&str) -> Option<QuantityRef>,
) -> Option<QuantityExpr> {
    let (qualifier, (noun, _, ceiling, _)) = (
        recognize(nom_target::parse_type_filter_word),
        alt((
            tag::<_, _, OracleError<'_>>(" less than "),
            tag(" fewer than "),
        )),
        nom_primitives::parse_number,
        tag(" "),
    )
        .parse(input)
        .ok()?;
    let qty = parse_clause(&format!("{noun} {qualifier}"))?;
    Some(QuantityExpr::ClampMin {
        inner: Box::new(QuantityExpr::Offset {
            inner: Box::new(QuantityExpr::Multiply {
                factor: -1,
                inner: Box::new(QuantityExpr::Ref { qty }),
            }),
            offset: i32::try_from(ceiling).ok()?,
        }),
        minimum: 0,
    })
}

/// CR 107.1b + CR 608.2c: the leading-prefix entry for
/// [`parse_for_each_short_of_clause_expr_with_parser`].
pub(crate) fn parse_for_each_short_of_clause_expr(clause: &str) -> Option<QuantityExpr> {
    parse_for_each_short_of_clause_expr_with_parser(clause, parse_for_each_clause)
}

/// CR 107.1 + CR 608.2c: "for each N <things>" counts complete groups of N —
/// floor(count / N). Sage of Hours: "For each five counters removed this way,
/// take an extra turn after this one." The group size is the shared
/// [`nom_quantity::parse_for_each_group_size`]; the counted clause is parsed by
/// the caller's reference parser, which itself declines a leading group size,
/// so "for each N M …" is not accepted. No partial acceptance: if the counted
/// clause does not parse, this returns `None` and the reference level declines
/// the whole clause too.
fn parse_for_each_grouped_clause_expr_with_parser(
    input: &str,
    parse_clause: impl Fn(&str) -> Option<QuantityRef>,
) -> Option<QuantityExpr> {
    let (counted, group) = nom_quantity::parse_for_each_group_size(input).ok()?;
    let qty = parse_clause(counted)?;
    Some(QuantityExpr::DivideRounded {
        inner: Box::new(QuantityExpr::Ref { qty }),
        divisor: group,
        rounding: RoundingMode::Down,
    })
}

/// CR 107.1 + CR 608.2c: the leading-prefix entry for
/// [`parse_for_each_grouped_clause_expr_with_parser`].
pub(crate) fn parse_for_each_grouped_clause_expr(clause: &str) -> Option<QuantityExpr> {
    parse_for_each_grouped_clause_expr_with_parser(clause, parse_for_each_clause)
}

/// CR 109.4 + CR 400.1 + CR 608.2c: Parse an anaphoric hand-card union like
/// "Mountain and red card in it" after "target opponent reveals their hand".
/// The pronoun "it" refers to the targeted player's hand; the two filter atoms
/// are a disjunction, so a red Mountain is counted once.
fn parse_target_hand_type_or_color_clause(
    input: &str,
) -> nom::IResult<&str, QuantityExpr, OracleError<'_>> {
    let (input, type_filter) = nom_target::parse_type_filter_word(input)?;
    let (input, _) = tag(" and ").parse(input)?;
    let (input, color) = nom_primitives::parse_color(input)?;
    let (input, _) = tag(" card").parse(input)?;
    let (input, _) = nom::combinator::opt(tag("s")).parse(input)?;
    let (input, _) = tag(" in it").parse(input)?;

    Ok((
        input,
        QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount {
                filter: TargetFilter::Or {
                    filters: vec![
                        target_hand_card_filter(vec![type_filter], Vec::new()),
                        target_hand_card_filter(
                            vec![TypeFilter::Card],
                            vec![FilterProp::HasColor { color }],
                        ),
                    ],
                },
            },
        },
    ))
}

fn target_hand_card_filter(
    type_filters: Vec<TypeFilter>,
    mut properties: Vec<FilterProp>,
) -> TargetFilter {
    properties.push(FilterProp::InZone { zone: Zone::Hand });
    properties.push(FilterProp::Owned {
        controller: ControllerRef::TargetPlayer,
    });
    TargetFilter::Typed(TypedFilter {
        type_filters,
        controller: None,
        properties,
    })
}

/// CR 608.2c + CR 109.5: Recognize "[population] who [verb]ed [this way]" as a
/// player-action quantity, returning the player relation and the action that
/// keys the runtime accumulator. The runtime accumulator is keyed by
/// `GameEvent::PlayerPerformedAction`, not by zone changes, so it still counts
/// a player who performed the action without an observable board result (e.g.
/// searched and failed to find).
///
/// Nesting: the population word ("opponent(s)"/"player(s)") fixes the relation,
/// then the shared `"who … this way"` tail (`parse_who_action_this_way`)
/// dispatches on the verb arm. Composed entirely from `alt`/`value`/`tag` — no
/// permutation enumeration.
fn parse_action_this_way(
    input: &str,
) -> nom::IResult<&str, (PlayerRelation, PlayerActionKind), OracleError<'_>> {
    let (input, relation) = alt((
        value(PlayerRelation::Opponent, tag("opponents ")),
        value(PlayerRelation::Opponent, tag("opponent ")),
        value(PlayerRelation::All, tag("players ")),
        value(PlayerRelation::All, tag("player ")),
    ))
    .parse(input)?;
    let (input, action) = parse_who_action_this_way(input)?;
    Ok((input, (relation, action)))
}

/// CR 608.2c + CR 109.5: The population-agnostic `"who [verb] this way"`
/// relative-clause tail shared by both this-way callers. Matches the `"who "`
/// prefix, the verb arm (search carries an object-noun "searched their library";
/// investigate is object-less; draw carries "drew a card"), and the `" this way"`
/// anaphor terminator, returning the performed action and the residual after the
/// terminator. Composed entirely from `alt`/`value`/`tag`.
///
/// Single authority for the this-way verb table across two scopes:
/// - `parse_action_this_way` (this module) prepends the population relation for
///   the QUANTITY path ("the number of opponents who drew a card this way").
/// - `strip_performed_action_this_way_clause` (oracle_effect/lower.rs) supplies
///   the relation from the already-stripped "each player "/"each opponent "
///   subject prefix for the player-SCOPE SUBJECT path (Kwain, Itinerant Meddler:
///   "each player who drew a card this way gains 1 life").
pub(crate) fn parse_who_action_this_way(
    input: &str,
) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = tag("who ").parse(input)?;
    let (input, action) = alt((
        parse_searched_arm,
        parse_investigated_arm,
        parse_drew_arm,
        parse_discarded_arm,
    ))
    .parse(input)?;
    let (input, _) = tag(" this way").parse(input)?;
    Ok((input, action))
}

/// CR 608.2c + CR 109.5: the controller-subject `"you [verb] this way"` counterpart of
/// [`parse_who_action_this_way`], reading the same `PlayerActionKind` table in the active voice
/// ("If you search your library this way, shuffle."): the `"you "` subject, the verb arm and the
/// `" this way"` anaphor terminator. The subject is the ability's controller, so the caller
/// supplies `PlayerRelation::Controller`. Composed from `tag` over the verb arm.
pub(crate) fn parse_you_action_this_way(
    input: &str,
) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = tag("you ").parse(input)?;
    let (input, action) = parse_you_searched_arm(input)?;
    let (input, _) = tag(" this way").parse(input)?;
    Ok((input, action))
}

/// "searches/searched a/their library" → `SearchedLibrary` (Tempting Offer cycle).
fn parse_searched_arm(input: &str) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = alt((tag("searches"), tag("searched"))).parse(input)?;
    let (input, _) = tag(" ").parse(input)?;
    let (input, _) = alt((tag("a "), tag("their "))).parse(input)?;
    let (input, _) = tag("library").parse(input)?;
    Ok((input, PlayerActionKind::SearchedLibrary))
}

/// "search your library" → `SearchedLibrary`: the active-voice, controller-subject form of
/// [`parse_searched_arm`] ("If you search your library this way, shuffle.").
fn parse_you_searched_arm(input: &str) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = tag("search ").parse(input)?;
    let (input, _) = tag("your ").parse(input)?;
    let (input, _) = tag("library").parse(input)?;
    Ok((input, PlayerActionKind::SearchedLibrary))
}

/// "investigates/investigated" → `Investigate` (Wernog, Rider's Chaplain).
fn parse_investigated_arm(input: &str) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    value(
        PlayerActionKind::Investigate,
        alt((tag("investigates"), tag("investigated"))),
    )
    .parse(input)
}

/// "draws/drew/draw a card" → `Draw`. The tense axis is one `alt`; the
/// object noun "a card" is fixed. The `" this way"` terminator is consumed by
/// `parse_who_action_this_way`, so "drew a card this turn" cannot reach this arm.
///
/// Reached from both this-way callers via that shared tail: the QUANTITY path
/// (Cut a Deal: "for each opponent who drew a card this way") through
/// `parse_action_this_way`, and the player-SCOPE SUBJECT path (Kwain, Itinerant
/// Meddler: "each player who drew a card this way gains 1 life") through
/// `strip_performed_action_this_way_clause` in oracle_effect/lower.rs.
fn parse_drew_arm(input: &str) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = alt((tag("draws"), tag("drew"), tag("draw"))).parse(input)?;
    let (input, _) = tag(" a card").parse(input)?;
    Ok((input, PlayerActionKind::Draw))
}

fn parse_discarded_arm(input: &str) -> nom::IResult<&str, PlayerActionKind, OracleError<'_>> {
    let (input, _) = tag("discarded ").parse(input)?;
    value(PlayerActionKind::Discard, tag("a card")).parse(input)
}

/// Normalize the two existing "<object phrase> <verb> this way" tails to a
/// common `(filter, cause)` pair. This CALLS them; it does not restate either
/// verb table, so both keep their single authority over their own verbs.
///
/// - `parse_filtered_landing_zone_this_way` — the returned / put-into-a-graveyard
///   table. Its only return shape is `FilteredTrackedSetSize { filter,
///   caused_by: None }`; the `if let` asserts that structurally rather than
///   assuming it. `caused_by` stays `None` because the cause is derived from the
///   producing effect's DESTINATION (`this_way_cause_for_effect` maps
///   `Battlefield ⇒ Returned`, `Hand ⇒ Bounced`) while the parser sees only the
///   English verb "returned", which both destinations print.
/// - `parse_destroyed_or_sacrificed_this_way_filter` — the destroyed /
///   sacrificed / milled / discarded / exiled table, which is
///   action-discriminated and so carries a real cause.
///
/// A `(None, cause)` result is REJECTED rather than mapped to a permissive
/// filter: that delegate returns it for two different reasons — the type phrase
/// was trivial, OR it did not fully consume. Mapping either to "no restriction"
/// would conflate "unrestricted" with "not understood" and silently mis-filter.
/// Rejecting lets the clause fall through to the existing `TrackedSetSize`
/// fallback, i.e. exactly today's behaviour, keeping the gap visible.
fn parse_this_way_filter_and_cause(lower: &str) -> Option<(TargetFilter, Option<ThisWayCause>)> {
    if let Some(QuantityRef::FilteredTrackedSetSize {
        filter, caused_by, ..
    }) = parse_filtered_landing_zone_this_way(lower)
    {
        return Some((*filter, caused_by));
    }
    match parse_destroyed_or_sacrificed_this_way_filter(lower)? {
        (Some(filter), cause) => Some((filter, Some(cause))),
        (None, _) => None,
    }
}

/// CR 608.2c + CR 608.2h + CR 109.4: "[population] who controlled|owned
/// [article] <object tail> this way" → a player count over the possessors of
/// the preceding effect's tracked object set (Faerie Slumber Party: "for each
/// opponent who controlled a creature returned this way").
///
/// Distinct from `parse_action_this_way`, its sibling one function up: that one
/// recognizes what a player DID (a CR 701.x keyword action, keyed on the
/// `player_actions_this_way` ledger); this one recognizes what a player
/// POSSESSED (a CR 108.3/109.4 relation, keyed on the published tracked set).
///
/// Nested by prefix — population → `"who "` → possession verb → article — and
/// the OBJECT TAIL is delegated whole to the two existing this-way filter
/// helpers, so no verb table is restated here. Every axis is exactly one
/// `alt()`; there is no permutation enumeration.
fn parse_tracked_set_possessor_this_way(
    input: &str,
) -> OracleResult<
    '_,
    (
        PlayerRelation,
        PossessionAxis,
        TargetFilter,
        Option<ThisWayCause>,
    ),
> {
    let (input, relation) = parse_player_population(input)?;
    let (input, _) = tag("who ").parse(input)?;
    // CR 108.3 / CR 109.4: one `alt()` on the possession axis. Both tenses are
    // the same relation ("controls" on Sudden Salvation, "owns" on Kefka); they
    // cost one `tag` each and are not reachable from this dispatch site today
    // because neither card carries the "this way" anaphor — noted, not hidden.
    let (input, possession) = alt((
        value(
            PossessionAxis::Controller,
            alt((tag("controlled "), tag("controls "))),
        ),
        value(PossessionAxis::Owner, alt((tag("owned "), tag("owns ")))),
    ))
    .parse(input)?;
    // Leading article, stripped with a local `alt()` of `tag()`s exactly as
    // `parse_searched_arm` does. ("one of those " is the demonstrative-anaphor
    // form Guff/Sudden Salvation use.)
    let (input, _) = opt(alt((tag("a "), tag("an "), tag("one of those ")))).parse(input)?;
    // The tail — including its own " this way" terminator — is consumed whole by
    // the delegated verb tables.
    let (input, (filter, caused_by)) =
        map_opt(rest, parse_this_way_filter_and_cause).parse(input)?;
    Ok((input, (relation, possession, filter, caused_by)))
}

/// "opponent who does" / "players who do" → accepted the optional offer.
fn parse_optional_offer_accepted_clause(
    input: &str,
) -> nom::IResult<&str, (PlayerRelation, PlayerActionKind), OracleError<'_>> {
    let (input, relation) = alt((
        value(PlayerRelation::Opponent, tag("opponents ")),
        value(PlayerRelation::Opponent, tag("opponent ")),
        value(PlayerRelation::All, tag("players ")),
        value(PlayerRelation::All, tag("player ")),
    ))
    .parse(input)?;
    let (input, _) = tag("who ").parse(input)?;
    let (input, _) = alt((tag("does"), tag("do"), tag("did"))).parse(input)?;
    Ok((input, (relation, PlayerActionKind::AcceptedOptionalEffect)))
}

/// CR 702.62b: A suspended card is a card in the exile zone that has suspend and
/// has a time counter on it. This building block composes those observable axes
/// (`InZone{Exile}` + `HasKeywordKind{Suspend}` + `Counters{Time ≥ 1}`) with an
/// optional ownership qualifier into a typed card filter — the canonical filter for
/// both the `for each suspended card you own` count clause (`parse_suspended_card_clause`)
/// and the "choose a suspended card you own" interactive selection (Amy Pond's
/// combat-damage trigger). When `owner` is `None` the filter covers any player's
/// suspended cards (no ownership restriction). Never a one-off `Suspended` tag or a
/// verbatim string match.
pub(crate) fn suspended_card_filter(owner: Option<ControllerRef>) -> TargetFilter {
    TargetFilter::suspended_card(owner)
}

/// Parse the clause after "for each" into a QuantityRef.
/// CR 702.62b: A suspended card is a card in the exile zone with the suspend
/// keyword and a time counter on it. Counting clauses (`for each suspended card
/// you own`) compose those observable axes with the ownership qualifier via the
/// shared `suspended_card_filter` building block.
fn parse_suspended_card_clause(clause: &str) -> Option<QuantityRef> {
    let (rest, _) = tag::<_, _, OracleError<'_>>("suspended ")
        .parse(clause)
        .ok()?;
    let (rest, _) = alt((
        tag::<_, _, OracleError<'_>>("cards"),
        tag::<_, _, OracleError<'_>>("card"),
    ))
    .parse(rest)
    .ok()?;
    // CR 108.3: only the "you own" ownership form is exercised by suspended-card
    // count clauses (the cards are exiled face up under their owner).
    let (rest, _) = preceded(tag::<_, _, OracleError<'_>>(" "), tag("you own"))
        .parse(rest)
        .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    Some(QuantityRef::ObjectCount {
        filter: suspended_card_filter(Some(ControllerRef::You)),
    })
}

/// CR 122.1: the counter-kind noun, spelled to match the CANONICAL head in
/// `oracle_nom::quantity::parse_distinct_counter_kinds_among_tail`.
///
/// The plural sits on KIND, not only on COUNTER: the printed form is "different
/// kinds of counters among …" (Perrie, the Pulverizer — Oracle text verified
/// against Scryfall, not paraphrased). Composing `tag("kind of counter")` with a
/// trailing `opt(tag("s"))`, as this guard used to, recognizes "kind of
/// counters" — a form no card prints — and fails to recognize the one that is
/// printed.
///
/// The trailing "s" of "counters" is left to the caller's shared `opt(tag("s"))`
/// so every characteristic arm pluralizes through one place.
fn parse_counter_kind_noun(input: &str) -> OracleResult<'_, &str> {
    recognize((
        nom_primitives::parse_counter_kind_quantifier,
        tag(" counter"),
    ))
    .parse(input)
}

/// CR 105.1 + CR 205.2 + CR 205.3 + CR 122.1: the distinct-characteristic
/// aggregation heads ("colors among …", "card types among …", …).
///
/// A typed combinator over the already-enumerated characteristic vocabulary, not
/// a string blocklist: each axis is one `alt` arm and the "different" determiner,
/// plural, rider and "among" separators are composed, so a new characteristic is
/// one arm rather than a table of full phrases.
///
/// DUPLICATION, ACKNOWLEDGED: the canonical heads live in
/// `oracle_nom::quantity`. This is a DETECTION-only restatement — it answers
/// "does a head start here", where the canonical combinators also consume the
/// population — and it has already drifted once, which is how the counter-kind
/// plural came to be wrong. Extracting a shared head-only combinator is the real
/// fix and is deliberately left as follow-up rather than done mid review cycle;
/// until then, a vocabulary change here must be mirrored there.
///
/// Anchored at position 0 by design. Both production callers hand this a clause
/// whose determiner is already gone — the "the number of " arm strips that
/// prefix before calling, and the "for each " arm never carries one.
fn parse_characteristic_head(input: &str) -> OracleResult<'_, ()> {
    value(
        (),
        (
            // Shared determiner: "different subtypes among", "different kinds of
            // counters among". Hoisted out of the arms so it cannot be baked into
            // one noun and forgotten on the next.
            opt(tag("different ")),
            alt((
                // Longest-first: "colors" must win over "color".
                tag("colors"),
                tag("color"),
                tag("card type"),
                tag("permanent type"),
                tag("subtype"),
                parse_counter_kind_noun,
            )),
            opt(tag("s")),
            // CR 205.3m: the subtype head's exclusion rider sits between the noun
            // and "among".
            opt(tag(" other than creature types")),
            tag(" among "),
        ),
    )
    .parse(input)
}

/// CR 400.1 + CR 601.2a: Parse a spell-history count clause into its
/// player scope and an optional characteristic/cast-origin filter.
///
/// Single authority shared by both the `for each <spell> you've cast this turn …`
/// arm and the `the number of <spell> you've cast this turn …` (CDA) arm. The
/// verb phrase (`you've cast this turn`, `they've cast`, …) can appear *mid-clause*
/// when a cast-origin qualifier follows (`spell you've cast this turn from
/// anywhere other than your hand`), so the shared word-boundary scanner returns
/// the first match's offset and remainder. The noun before the verb and the
/// `from …` tail after it
/// are reattached into the verb-phrase-free noun phrase
/// (`spell from anywhere other than your hand`) that `parse_spell_history_filter`
/// accepts, which yields the `FilterProp::InAnyZone` cast-origin filter.
///
/// Returns `None` only when no verb phrase matches (so callers fall through to
/// other arms). `default_controller` supplies the scope for the `you`/`you've`
/// forms; `they`/`that player` forms resolve to `CountScope::ScopedPlayer`, which
/// binds to the player named by the surrounding event or iteration context.
fn parse_spell_history_clause(
    clause: &str,
    default_controller: CountScope,
) -> Option<(CountScope, Option<TargetFilter>)> {
    // Subject alternates share one optional time suffix. The shared scanner owns
    // the word-boundary traversal; this parser only describes the typed subject
    // alternatives that may occur at each cursor position.
    let (noun_end, scope, tail) =
        nom_primitives::scan_at_word_boundaries_with_offset(clause, |input| {
            let (input, scope) = alt((
                value(
                    CountScope::ScopedPlayer,
                    alt((tag("they've cast"), tag("that player has cast"))),
                ),
                value(
                    default_controller.clone(),
                    alt((tag("you've cast"), tag("you cast"))),
                ),
            ))
            .parse(input)?;
            let (input, _) = opt(tag(" this turn")).parse(input)?;
            Ok((input, scope))
        })?;
    let noun = clause[..noun_end].trim();
    let tail = tail.trim();

    // Reconstruct the verb-phrase-free noun phrase: noun + trailing `from …`
    // qualifier. For "spell" + "from anywhere other than your hand" this is
    // exactly the string `parse_spell_history_filter` consumes.
    let noun_phrase = if tail.is_empty() {
        noun.to_string()
    } else {
        format!("{noun} {tail}")
    };

    // Bare spell/time forms with no qualifier keep the historical
    // `filter: None` behavior.
    let bare = matches!(noun, "spells" | "spell" | "time" | "") && tail.is_empty();
    if bare {
        return Some((scope, None));
    }

    // Cast-origin / type / color qualifiers route through the shared
    // spell-history filter grammar (which emits FilterProp::InAnyZone for
    // "from anywhere other than …").
    if let Some(filter) = parse_spell_history_filter(&noun_phrase) {
        return Some((scope, Some(filter)));
    }

    // A non-empty `tail` means trailing text followed the verb phrase
    // (`… you've cast this turn <tail>`). The only `tail` shape this helper
    // recognizes is the cast-origin qualifier consumed by
    // `parse_spell_history_filter` above. If that did not match, the tail is
    // unrelated trailing text (e.g. a compound `… and <something else>`
    // clause): return `None` so later arms can try, rather than swallowing
    // the tail and mis-quantifying as `filter: None`.
    if !tail.is_empty() {
        return None;
    }

    // Fallback for type-only phrasings the spell-history grammar may reject
    // (e.g. "instant", "noncreature spell"): strip the trailing spell noun and
    // run the context-free type-phrase parser. Cast-origin clauses never
    // reach here (they parse above), so this only recovers legacy type forms.
    // Strip the trailing spell noun via nom (mirrors
    // `strip_spell_history_noun`) before the context-free type-phrase
    // parse: "noncreature spell" → "noncreature", "instant" unchanged.
    let qualifier = terminated(
        take_until::<_, _, OracleError<'_>>(" spell"),
        alt((tag(" spells"), tag(" spell"))),
    )
    .parse(noun)
    .map(|(_, before)| before.trim())
    .unwrap_or(noun);
    let (filter, remainder) = parse_type_phrase_folding(qualifier);
    if remainder.trim().is_empty() && !matches!(filter, TargetFilter::Any) {
        return Some((scope, Some(filter)));
    }

    // CR 608.2c: a noun that still carries an unconsumed aggregation head
    // ("colors among …", "card types among …") is NOT a spell-history noun —
    // the head belongs to a characteristic-count grammar that owns the whole
    // clause. Returning a bare spell count here would silently discard it and
    // report a confident count of SPELLS where the card asks for a count of
    // COLORS or CARD TYPES (First Family, April O'Neil, Hurkyl). Decline so
    // later arms can try.
    if parse_characteristic_head(noun).is_ok() {
        return None;
    }

    // Suffix-anchored noun with no recognized qualifier (e.g. an unknown
    // spell noun that ended the clause): mirror the original arms' contract
    // of returning the spell-history scope with no filter.
    Some((scope, None))
}

/// CR 614.6 + CR 400.3: the graveyard phrase of a "put into <graveyard> this
/// way" destination — "a graveyard", a possessive singular ("your", "their",
/// "its owner's", "that player's", …) or the plural owners' form. Every
/// spelling names the graveyard zone; whose graveyard is fixed by the cards'
/// owners (CR 400.3), so the possessive carries no extra restriction.
/// Shared by every "put into <graveyard> this way" consumer.
pub(crate) fn parse_graveyard_destination_phrase(input: &str) -> OracleResult<'_, Zone> {
    value(
        Zone::Graveyard,
        alt((
            preceded(
                alt((
                    tag("a "),
                    tag("your "),
                    tag("their "),
                    tag("its owner's "),
                    tag("their owner's "),
                    tag("that player's "),
                    tag("target player's "),
                    tag("an opponent's "),
                    tag("each player's "),
                )),
                tag("graveyard"),
            ),
            tag("their owners' graveyards"),
        )),
    )
    .parse(input)
}

/// CR 608.2c + CR 614.6: the "<verb phrase> this way" tail of a tracked-set
/// consumer, as the destination the verb phrase names. "put into <a graveyard>
/// this way" names the graveyard (`Some(Zone::Graveyard)`): only members that
/// arrived there count. Any other verb phrase ("milled", "exiled", …) names an
/// action, not a destination (`None`): the member counts wherever it is. A
/// relative-clause lead-in ("that was/were") is optional. `None` overall when
/// the tail is not a "this way" phrase or has trailing text.
fn parse_this_way_destination_tail(input: &str) -> Option<Option<Zone>> {
    let (rest, _) = opt(alt((
        tag::<_, _, OracleError<'_>>("that was "),
        tag("that were "),
    )))
    .parse(input.trim_start())
    .ok()?;
    let (rest, destination) = alt((
        map(
            preceded(tag("put into "), parse_graveyard_destination_phrase),
            Some,
        ),
        value(None, take_until("this way")),
    ))
    .parse(rest)
    .ok()?;
    let (rest, _) = (opt(tag(" ")), tag::<_, _, OracleError<'_>>("this way"))
        .parse(rest)
        .ok()?;
    rest.trim().is_empty().then_some(destination)
}

/// CR 608.2c + CR 400.7: "<TYPE> card <verb> this way" → count only the
/// tracked-set members matching <TYPE> (`FilteredTrackedSetSize`), so
/// "for each creature card put into a graveyard this way" makes a token per
/// creature milled, not per card (Dread Summons, #4678-adjacent #4697). A bare
/// "card" or a typeless clause is the unfiltered count and returns `None`, so
/// the caller keeps `TrackedSetSize` — EXCEPT when the verb phrase names a
/// destination ([`parse_this_way_destination_tail`]): "for each card put into a
/// graveyard this way" counts only the cards that actually arrived in a
/// graveyard (CR 614.6), so it keeps the card filter and carries the
/// destination. Building block for the whole "for each <filter> card <verb> this
/// way" class (creature / land / artifact / … milled / exiled / destroyed / put
/// into a graveyard). `caused_by: None` counts every filtered member of the most
/// recent tracked set (the cards moved "this way").
fn parse_filtered_tracked_set_this_way(clause: &str) -> Option<QuantityRef> {
    let (filter, rest) = parse_type_phrase_folding(clause);
    let TargetFilter::Typed(ref typed) = filter else {
        return None;
    };
    let destination = parse_this_way_destination_tail(rest)?;
    // Only a SPECIFIC card type narrows the set by type. A typeless clause is
    // the unfiltered count; the generic "card" (`TypeFilter::Card`) is too, but
    // it still counts only the cards that reached a named destination.
    let names_specific_type = typed
        .type_filters
        .iter()
        .any(|t| !matches!(t, TypeFilter::Card));
    let names_cards = !typed.type_filters.is_empty();
    if !(names_specific_type || (names_cards && destination.is_some())) {
        return None;
    }
    Some(QuantityRef::FilteredTrackedSetSize {
        filter: Box::new(filter),
        caused_by: None,
        destination,
    })
}

/// The context-free entry: a caller reaching it has no clause context, so it
/// cannot tell which object a pronoun names.
pub(crate) fn parse_for_each_clause(clause: &str) -> Option<QuantityRef> {
    // The counter-kind census of a pronoun ("kind of counter on it") gets no
    // reading here — its antecedent is the clause context's to decide, and this
    // entry has none (a parser-scope decision). Declined up front: the nom
    // grammar declines it, but the legacy `parse_quantity_ref` fallback would
    // otherwise misread "kind of" as a counter name.
    if counter_kinds_pronoun_number(clause).is_some() {
        return None;
    }
    let mut qty = parse_for_each_clause_with_they_controller(
        clause,
        PlayerAntecedents::for_each_iteration_unscoped(),
        &ParseContext::default(),
    )?;
    // CR 608.2k: settle a deferred counter-COUNT anaphor for every caller that
    // has no antecedent to bind it to. Only `oracle_static`'s lowering knows the
    // affected set, so it takes the `_deferred` entry below; for everyone else
    // the pronoun names the ability's own object — exactly what `Source` meant
    // before the scope started carrying provenance, so the AST is unchanged.
    settle_deferred_counter_anaphor_ref(&mut qty, ObjectScope::Source);
    Some(qty)
}

/// CR 611.3a: The provenance-preserving entry, for the one caller that CAN bind
/// the anaphor — `oracle_static`, whose `lower_static_ir` knows the affected set
/// and so knows whether "it" names the source or each affected object.
///
/// `subject_number` is the grammatical number of the static's subject as its
/// verb agreement states it ("Each creature you control gets" / "Creatures you
/// control get"); `None` when the caller saw no agreeing verb.
///
/// CR 608.2k + CR 611.3a: the counter-kind census of a pronoun is returned as
/// the `DistinctCounterKindsAmong { filter: SelfRef }` placeholder that the
/// static binder (`bind_counter_anaphor_to_recipient`) keeps for a self-scoped
/// static and rebinds to each affected object for a per-recipient one — but
/// only when the pronoun agrees in number with that subject, which is when it
/// names the subject's object(s). A singular "it" after a plural subject
/// ("Other creatures you control get … on it") names some other object, and a
/// plural "them" after a singular subject names no affected object; both
/// decline, as does a census whose subject number is unknown.
pub(crate) fn parse_for_each_clause_deferred(
    clause: &str,
    subject_number: Option<AnaphorNumber>,
) -> Option<QuantityRef> {
    if let Some(pronoun_number) = counter_kinds_pronoun_number(clause) {
        return (subject_number == Some(pronoun_number)).then_some(
            QuantityRef::DistinctCounterKindsAmong {
                filter: TargetFilter::SelfRef,
            },
        );
    }
    parse_for_each_clause_with_they_controller(
        clause,
        PlayerAntecedents::for_each_iteration_unscoped(),
        &ParseContext::default(),
    )
}

/// CR 122.1 + CR 608.2k: The grammatical number of the pronoun when the whole
/// clause is a counter-kind census of a bare object pronoun
/// ("kind of counter on it" / "… among them"); `None` for any other clause.
pub(crate) fn counter_kinds_pronoun_number(clause: &str) -> Option<AnaphorNumber> {
    all_consuming(nom_quantity::parse_counter_kinds_on_object_pronoun)
        .parse(clause.trim().trim_end_matches('.'))
        .ok()
        .map(|(_, number)| number)
}

/// CR 608.2k + CR 608.2h: The single antecedent an effect clause's
/// counter-kind census of "it" may bind to — the ability's own object — and
/// only when the context POSITIVELY establishes that object as the antecedent:
/// a triggered ability whose condition names its own object and no other
/// object ("Whenever this creature deals combat damage to a player", "When
/// this creature dies"), with no nearer object reference anywhere in the
/// chain. CR 608.2h reads the source's current or last-known counters, which
/// the per-object counter authority provides for exactly this object.
///
/// Every other antecedent fails closed (`None`): a typed or attached trigger
/// subject (the event's object), a condition that also names a second object
/// ("blocks a creature", "becomes attached to a creature" — "it" could be
/// either), a pinned pronoun (a cast spell, an event recipient, a parent
/// target), an earlier instruction's target or created token, a prior mass
/// population, exile set, or chosen object, and any non-triggered ability (a
/// cost-paid object such as a sacrificed or exiled card is the nearer
/// antecedent there). The census reads none of those. Nor does it read inside
/// a delayed-trigger body (CR 603.7): that body resolves later, and the engine
/// freezes a delayed trigger's counter COUNT at creation but takes no census
/// snapshot, so by then a source that left the battlefield would read its new
/// object's empty counters (CR 400.7 + CR 122.2) —
/// `ParseContext::enter_delayed_trigger_body` resets the condition
/// classification there, so `SourceOnly` never holds.
pub(crate) fn kinds_census_pronoun_self_antecedent(ctx: &ParseContext) -> Option<TargetFilter> {
    let names_own_object = ctx.in_trigger
        && ctx.subject == Some(TargetFilter::SelfRef)
        // CR 603.1 + CR 608.2k: the condition names no object besides the
        // source, so "it" cannot name a second one.
        && ctx.trigger_condition_objects == TriggerConditionObjects::SourceOnly
        // A condition that pins "it" may pin it only to the source itself
        // (CR 509.3a: "~ blocks" names no other object), never to another one.
        && matches!(ctx.object_pronoun_ref, None | Some(TargetFilter::SelfRef))
        && resolve_it_pronoun(ctx) == TargetFilter::SelfRef;
    let chain_names_no_nearer_object = !ctx.parent_target_available
        && ctx.chain_declared_object_target.is_none()
        && !ctx.token_created_in_chain
        && ctx.chain_prior_mass_population.is_none()
        && !ctx.chain_prior_publishers.includes_exile()
        && ctx.chain_prior_chosen_target.is_none();
    (names_own_object && chain_names_no_nearer_object).then_some(TargetFilter::SelfRef)
}

/// CR 122.1 + CR 608.2k: Does the clause carry a "for each kind of counter
/// on it/them" quantifier anywhere in its own grammar? Scans word boundaries
/// with the shared census-pronoun combinator, after masking quoted ability
/// text (a granted trigger's own census belongs to that trigger's parse, not
/// to the granting clause). "double the number of each kind of counter on it"
/// is not a "for each" quantifier and does not match.
pub(crate) fn has_kinds_pronoun_census_tail(text: &str) -> bool {
    let lower = text.to_lowercase();
    let unquoted = nom_primitives::strip_double_quoted_spans(&lower);
    nom_primitives::scan_at_word_boundaries(&unquoted, |input| {
        preceded(
            tag::<_, _, OracleError<'_>>("for each "),
            nom_quantity::parse_counter_kinds_on_object_pronoun,
        )
        .parse(input)
    })
    .is_some()
}

/// CR 608.2k: bind a deferred counter anaphor to `referent`.
fn settle_deferred_counter_anaphor_ref(qty: &mut QuantityRef, referent: ObjectScope) {
    if let QuantityRef::CountersOn { scope, .. } = qty {
        if *scope == ObjectScope::Anaphoric {
            *scope = referent;
        }
    }
}

pub(crate) fn parse_for_each_clause_with_context(
    clause: &str,
    ctx: &ParseContext,
) -> Option<QuantityRef> {
    // CR 608.2k: the counter-kind census of a pronoun gets no reading on this
    // shared quantity entry — its pump, object-filter, and repeat callers cannot
    // tell which object the pronoun names. The effect-clause dispatch
    // (`try_parse_for_each_effect`) binds it only when the antecedent is
    // positively the ability's own object
    // (`kinds_census_pronoun_self_antecedent`) and fails closed otherwise.
    // Declined up front so it never falls through to a counter-name read.
    if counter_kinds_pronoun_number(clause).is_some() {
        return None;
    }
    let clause = clause.trim().trim_end_matches('.');
    if let Ok((
        "",
        qty @ QuantityRef::CountersOn {
            scope: ObjectScope::EventSource,
            ..
        },
    )) = parse_demonstrative_counter_count(clause, ctx.departure_subject_noun())
    {
        return Some(qty);
    }
    let mut qty = parse_for_each_clause_with_they_controller(
        clause,
        PlayerAntecedents::for_each_iteration(ctx),
        ctx,
    )?;
    // CR 608.2k: "it" is the object the trigger is about, else the ability's own object.
    let referent = ctx
        .player_antecedents()
        .characteristic_pronoun_owner
        .unwrap_or(ObjectScope::Source);
    settle_deferred_counter_anaphor_ref(&mut qty, referent);
    Some(qty)
}

fn parse_for_each_clause_with_they_controller(
    clause: &str,
    antecedents: PlayerAntecedents,
    ctx: &ParseContext,
) -> Option<QuantityRef> {
    let clause = clause.trim().trim_end_matches('.');
    let lower = clause.to_ascii_lowercase();

    // CR 107.1: a QuantityRef cannot express "complete groups of N"; a leading
    // group size belongs to the for-each expression grammar, so ref-only
    // consumers decline it.
    if nom_quantity::parse_for_each_group_size(&lower).is_ok() {
        return None;
    }

    if let Some(qty) = parse_for_each_kicker_count(clause) {
        return Some(qty);
    }

    if let Ok((rest, qty)) =
        nom_quantity::parse_for_each_clause_ref_with_antecedents(clause, ctx, &antecedents)
    {
        if rest.is_empty() {
            return Some(qty);
        }
    }

    // CR 608.2c + CR 122.1: bare "counter[s] removed" (Blademane Baku) — an
    // activated ability whose cost removed counters scales the effect without
    // an explicit "this way". Dispatches to `PreviousEffectAmount`, same runtime
    // channel as "counter removed this way" (Coalition Relic class).
    if all_consuming(parse_counters_removed_phrase)
        .parse(lower.as_str())
        .is_ok()
    {
        return Some(QuantityRef::PreviousEffectAmount {
            channel: crate::types::ability::DamageChannel::Total,
            aggregate: AggregateFunction::Sum,
        });
    }

    // CR 406.6 + CR 607.1 + CR 614.1c: "[type phrase] card(s) exiled with it/~"
    // -- a count of the linked-exile set (cards exiled with this source, e.g.
    // via Delve) restricted to a type phrase. Murktide Regent's ETB counter
    // "for each instant and sorcery card exiled with it". `ExiledBySource`
    // reports `extract_in_zone() == Exile`, so the resulting `ObjectCount` scans
    // the exile zone and `matches_target_filter` intersects the type phrase with
    // the linked-exile set. Runs after the `nom_quantity` attempt so the bare
    // "card exiled with it" form keeps its existing `CardsExiledBySource` lower.
    for exiled_suffix in [" exiled with it", " exiled with ~"] {
        if let Ok((after, prefix)) = terminated(
            take_until::<_, _, OracleError<'_>>(exiled_suffix),
            tag::<_, _, OracleError<'_>>(exiled_suffix),
        )
        .parse(clause)
        {
            if after.trim().is_empty() {
                let (type_filter, type_rest) = parse_type_phrase_folding_with_ctx(
                    prefix,
                    &mut for_each_anaphor_context(ctx, &antecedents).clone_player_antecedents(),
                );
                if type_rest.trim().is_empty() && !matches!(type_filter, TargetFilter::Any) {
                    return Some(QuantityRef::ObjectCount {
                        filter: TargetFilter::And {
                            filters: vec![type_filter, TargetFilter::ExiledBySource],
                        },
                    });
                }
            }
        }
    }

    if let Ok((rest, (relation, action))) = parse_optional_offer_accepted_clause(clause) {
        if rest.is_empty() {
            return Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay { relation, action },
            });
        }
    }

    // CR 120.1 + CR 603.2c + CR 608.2c: "opponent(s) dealt damage this way"
    // in a trigger effect counts damaged players from the current trigger
    // event batch. It must not fall through to `TrackedSetSize` (object-set
    // anaphor) or `PreviousEffectAmount` (numeric producer amount).
    if let Ok(("", qty)) = nom_quantity::parse_event_context_opponent_dealt_damage(clause) {
        return Some(qty);
    }

    // "card put into a graveyard this way" / "creature card exiled this way" / etc.
    // "this way" references objects from the preceding effect's tracked set.
    if clause.contains("this way") {
        // CR 400.7 + CR 608.2c: "card exiled from [possessive] hand this way" —
        // hand-origin exiles only (Deadly Cover-Up). Resolves against the
        // dedicated per-resolution counter populated by `ChangeZoneAll`.
        let lower = clause.to_ascii_lowercase();
        if try_parse_exiled_from_hand_this_way(&lower).is_some() {
            return Some(QuantityRef::ExiledFromHandThisResolution);
        }
        // CR 615.5: "1 damage prevented this way" — the post-replacement
        // follow-up references the prevented amount. The prevention applier
        // emits `GameEvent::DamagePrevented` and stamps `last_effect_count`
        // with the prevented amount; both feed `EventContextAmount`. Class:
        // Phyrexian Hydra, Vigor, Stormwild Capridor, Hostility.
        if lower == "1 damage prevented this way" || lower == "damage prevented this way" {
            return Some(QuantityRef::EventContextAmount);
        }
        // CR 608.2c + CR 109.5: "[population] who [verb]ed … this way" — the
        // Tempting Offer cycle's bonus-tutor-per-accepting-opponent step and
        // Wernog's bonus-investigate-per-investigating-opponent step. A single
        // verb-dispatched combinator handles every (population × verb tense ×
        // article) permutation OF A KEYWORD-ACTION VERB, returning a player-count
        // quantity rather than the object-count `TrackedSetSize` fallback below.
        // Possession verbs ("controlled"/"owned") are a different relation and
        // are handled by the sibling arm immediately below, not here. Both must
        // be tried before that fallback because every "[population] who … this
        // way" clause does contain "this way".
        if let Ok((rest, (relation, action))) = parse_action_this_way(lower.as_str()) {
            if rest.is_empty() {
                return Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PerformedActionThisWay { relation, action },
                });
            }
        }
        // CR 608.2c + CR 608.2h + CR 109.4: "[population] who controlled a
        // <type> <verb> this way" counts PLAYERS who possessed a member of the
        // preceding effect's tracked set — a different axis from the
        // object-count `TrackedSetSize` fallback below, which would count the
        // returned creatures themselves (Faerie Slumber Party #6943). Placed
        // AFTER `parse_action_this_way` so the Tempting Offer cycle still
        // matches its action arm first, and BEFORE the fallback because every
        // such clause contains "this way".
        if let Ok(("", (relation, possession, filter, caused_by))) =
            parse_tracked_set_possessor_this_way(lower.as_str())
        {
            return Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::TrackedSetPossessor {
                    relation,
                    possession,
                    filter,
                    caused_by,
                },
            });
        }
        // CR 608.2c + CR 122.1: "[counter-type] counter[s] removed this way" — the
        // numeric amount of counters removed by the preceding `Effect::RemoveCounter`
        // in the sub-ability chain. The parent-effect-aware scan in
        // `effects/mod.rs` reads `GameEvent::CounterRemoved` for RemoveCounter
        // parents and stamps `state.last_effect_amount`, which
        // `PreviousEffectAmount` reads.
        //
        // Class: Coalition Relic ("you may remove all charge counters from ~. If
        // you do, add one mana of any color for each charge counter removed this
        // way."), the Ice Age Storage Counter cycle (Saprazzan Cove, Dwarven
        // Hold, Hollow Trees, Mercadian Bazaar), and any future card that
        // references the count of counters removed by a preceding effect.
        //
        // We intentionally do NOT extract the counter-type word: `last_effect_amount`
        // is the count of whatever counter type the parent removed. The English
        // restatement of the type is a redundant gloss, not a quantity-shape
        // distinction. If a future card needs type-discriminated "removed this
        // way" quantities, this is the right place to extend.
        if let Ok((_, qty)) = parse_counters_removed_this_way(&lower) {
            return Some(qty);
        }
        // CR 608.2c + CR 400.7: "nontoken creature you controlled that was
        // destroyed this way" — tracked set members matching the filter prefix.
        // Use terminated(take_until(suffix), tag(suffix)) to split the clause
        // at each recognized suffix and parse the prefix as a type filter.
        // Only emit `FilteredTrackedSetSize` when the filter restricts the
        // tracked set. Bare "destroyed this way" still falls through to the
        // unfiltered `TrackedSetSize`.
        if let Some(qty) = parse_filtered_revealed_this_way(&lower) {
            return Some(qty);
        }
        if let Some(qty) = parse_filtered_destroyed_this_way(&lower) {
            return Some(qty);
        }
        // CR 608.2c + CR 205.2a: "card type[s] among cards <verb> this way" —
        // distinct card types among the cause-filtered chain tracked set (Occult
        // Epiphany #3307). Must precede the bare `TrackedSetSize` fallback.
        if let Ok(("", qty)) =
            crate::parser::oracle_nom::quantity::parse_distinct_card_types_among_tracked_set(&lower)
        {
            return Some(qty);
        }
        // CR 608.2c + CR 400.7: "<TYPE> card <verb> this way" for the remaining
        // zone-move verbs (put into a graveyard / milled / exiled …) — count only
        // the members of that card type (Dread Summons #4697). Mirrors the
        // revealed/destroyed helpers above; a bare "card" returns `None` and keeps
        // the unfiltered `TrackedSetSize` fallback below.
        if let Some(qty) = parse_filtered_tracked_set_this_way(&lower) {
            return Some(qty);
        }
        if let Ok(("", qty)) = parse_control_gained_this_way(&lower) {
            return Some(qty);
        }
        return Some(QuantityRef::TrackedSetSize);
    }

    // CR 121.1 / CR 403.3: "opponent who drew N or more cards this turn" and
    // "opponent who had N or more [type] enter the battlefield under their
    // control this turn" (Smuggler's Share class).
    if let Some(qty) = parse_for_each_opponent_player_attribute_clause(clause) {
        return Some(qty);
    }

    // CR 109.4 + CR 109.5: "opponent who controls fewer creatures than you"
    // (Voice of Many).
    if let Some(qty) = parse_for_each_player_comparison_clause(clause, ctx) {
        return Some(qty);
    }

    // CR 404.1: "graveyard with N or more cards in it" (Master's Councillors
    // class) — a census of every player's graveyard meeting the size
    // threshold. Tried alongside the opponent/player population-attribute
    // arm above since it is the same `PlayerAttribute` predicate family, just
    // headed by the zone noun instead of a population word.
    if let Some(qty) = parse_for_each_graveyard_size_clause(clause) {
        return Some(qty);
    }

    // CR 120.1 + CR 510.1 + CR 120.2a/120.2b: "opponent that was dealt
    // [combat|noncombat] damage this turn" / "opponent who was dealt ... damage
    // this turn". Mirrors the lost-life / gained-life arms above, but consumes
    // the full clause instead of doing substring dispatch.
    if let Ok((_, (kind, source))) = parse_opponent_dealt_damage_clause(clause) {
        return Some(QuantityRef::PlayerCount {
            filter: PlayerFilter::OpponentDealtDamage {
                window: crate::types::ability::HistoryWindow::ThisTurn,
                kind,
                source: source.map(Box::new),
                // Count context has no "N or more distinct sources" restriction — default 1.
                min_sources: 1,
                // This grammar names an opponent explicitly — keep `Opponent`.
                relation: PlayerRelation::Opponent,
            },
        });
    }

    // CR 120.1 + CR 603.2c + CR 608.2c: Malcolm-style trigger-context count
    // ("for each opponent dealt damage") has no "this turn" duration and must
    // read the resolving trigger event batch, not the turn damage ledger.
    if let Ok(("", qty)) = nom_quantity::parse_event_context_opponent_dealt_damage(clause) {
        return Some(qty);
    }

    // CR 508.6: "opponent you attacked this turn".
    if parse_opponents_attacked_clause(clause).is_ok() {
        return Some(QuantityRef::PlayerCount {
            filter: PlayerFilter::OpponentAttacked {
                subject: AttackSubject::You,
                scope: CombatHistoryScope::ThisTurn,
            },
        });
    }

    // "opponent"
    if clause == "opponent" || clause == "opponent you have" {
        return Some(QuantityRef::PlayerCount {
            filter: PlayerFilter::Opponent,
        });
    }

    // "[counter type] counter(s) on that creature/permanent" — anaphoric.
    // CR 122.1: counter counts bind to the object the text names; the nom
    // source/target/population arms are the authority. An unrecognized object
    // returns None — callers must surface it (the DynamicQty swallow detector
    // does on effect/replacement routes; the cost-modification route's ObjectCount
    // fallback does not — see phase-rs/phase#9513).
    if clause.contains("counter on that") {
        if let Some(qty) = parse_quantity_ref_with_context(
            clause,
            &mut for_each_anaphor_context(ctx, &antecedents).clone_player_antecedents(),
        ) {
            return Some(qty);
        }
    }

    // CR 109.1 + CR 122.1: "[type] you control with a [counter] counter on it" —
    // objects matching a type filter AND bearing at least one counter of the given
    // type. The filter is the type-phrase plus a
    // `FilterProp::Counters { OfType(t), GE, Fixed(1) }` (Inspiring Call:
    // "creature you control with a +1/+1 counter on it").
    if let Ok((_, type_part)) = take_until::<_, _, OracleError<'_>>(" with ").parse(clause) {
        let suffix_part = &clause[type_part.len() + 1..]; // starts at "with "
        if let Some((counter_prop, consumed)) =
            crate::parser::oracle_target::parse_counter_suffix(suffix_part)
        {
            // The counter suffix must consume the rest of the clause (possibly with
            // trailing whitespace / punctuation already stripped by trim_end_matches).
            if suffix_part[consumed..].trim().is_empty() {
                let (filter, type_rest) = parse_type_phrase_folding_with_ctx(
                    type_part,
                    &mut for_each_anaphor_context(ctx, &antecedents).clone_player_antecedents(),
                );
                if type_rest.trim().is_empty() {
                    // Compose: attach the counter property onto the typed filter.
                    // parse_type_phrase_folding always emits TargetFilter::Typed for non-Any
                    // returns, so the other branch is defensive.
                    if let TargetFilter::Typed(typed) = filter {
                        let mut props = typed.properties.clone();
                        props.push(counter_prop);
                        return Some(QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(typed.properties(props)),
                        });
                    }
                }
            }
        }
    }

    // Delegate to the nom for-each clause parser for patterns it covers
    // (e.g. "counter on this equipment" — any-counter source form).
    if let Ok((rest, qty)) = nom_quantity::parse_for_each_clause_ref.parse(clause) {
        if rest.is_empty() {
            return Some(qty);
        }
    }

    // Compose with parse_quantity_ref for named quantity patterns like
    // "card in your hand" (→ HandSize), "life you gained this turn", etc.
    // "for each" strips the quantifier, so the clause may be singular or have
    // slightly different phrasing. Try both as-is and with "s" appended.
    if let Some(qty) = parse_quantity_ref_with_context(
        clause,
        &mut for_each_anaphor_context(ctx, &antecedents).clone_player_antecedents(),
    ) {
        return Some(qty);
    }
    // Handle singular → plural: "card in your hand" → "cards in your hand".
    // CR 122.1: a counter-kind census head is not a noun to pluralize — the
    // retry would turn "kinds of" into "kindss of", a slice the counter-name
    // funnel no longer recognizes as the quantifier.
    let pluralizable_head =
        nom_primitives::not_counter_kind_quantifier(&clause.to_lowercase()).is_ok();
    if let Some((first_word, rest)) = clause.split_once(' ') {
        let pluralized = format!("{first_word}s {rest}");
        if let Some(qty) = parse_quantity_ref_with_context(
            &pluralized,
            &mut for_each_anaphor_context(ctx, &antecedents).clone_player_antecedents(),
        )
        .filter(|_| pluralizable_head)
        {
            return Some(qty);
        }
    }

    // "spell you've cast this turn" / "spells you've cast this turn" /
    // "spell you've cast this turn from anywhere other than your hand".
    // Direct dispatch before type-phrase fallback to handle spell-casting quantity
    // patterns; the shared helper locates the verb phrase mid-clause so a trailing
    // cast-origin qualifier survives. CR 400.1 + CR 601.2a.
    if let Some((scope, filter)) = parse_spell_history_clause(clause, CountScope::Controller) {
        return Some(QuantityRef::SpellsCast {
            scope,
            filter,
            window: TurnWindow::ThisTurn,
        });
    }

    if let Some(qty) = parse_suspended_card_clause(clause) {
        return Some(qty);
    }

    // CR 603.10a + CR 603.6e: "[Aura|Equipment] you controlled that was attached to it"
    // — look-back count on a leaving object's attachment snapshot. Used by
    // Hateful Eidolon's "draw a card for each Aura you controlled that was attached
    // to it". Recognize only this specific non-compositional pattern; controller is
    // "you" (the clause past-tense "controlled" with "you" — parallel to Oracle's
    // convention that the dying enchanted creature's Auras are yours).
    {
        use crate::types::ability::{AttachmentKind, ControllerRef};
        let lower_clause = clause.to_ascii_lowercase();
        let attach_pairs: &[(&str, AttachmentKind)] = &[
            (
                "aura you controlled that was attached to it",
                AttachmentKind::Aura,
            ),
            (
                "equipment you controlled that was attached to it",
                AttachmentKind::Equipment,
            ),
        ];
        for (pat, kind) in attach_pairs {
            if lower_clause == *pat {
                return Some(QuantityRef::AttachmentsOnLeavingObject {
                    kind: kind.clone(),
                    controller: Some(ControllerRef::You),
                });
            }
        }
    }

    if let Some(qty) = parse_for_each_target_controlled_type(clause) {
        return Some(qty);
    }

    if let Ok((rest, _)) = terminated(
        alt((tag::<_, _, OracleError<'_>>("creature"), tag("creatures"))),
        alt((
            tag(" you attacked with this turn"),
            tag(" you attacked with"),
        )),
    )
    .parse(clause)
    {
        if rest.is_empty() {
            return Some(QuantityRef::AttackedThisTurn {
                scope: CountScope::Controller,
                filter: None,
            });
        }
    }

    // "creature you control", "artifact you control", etc.
    // Use parse_type_phrase_folding_with_ctx (not parse_target) to avoid generating
    // spurious target-fallback warnings for quantity text that isn't a target
    // clause.
    //
    // CR 109.5 + CR 109.4: thread the relative player scope so "they control"
    // binds to the iterating/targeted/chosen player rather than collapsing to the
    // caster. "you control" still resolves to ControllerRef::You inside
    // parse_type_phrase_folding_with_ctx (its suffix arm is ctx-independent), so The Scarab
    // God and other caster-relative counts are unchanged. CR 608.2c: the controller
    // follows instructions in order, so a per-player-scoped count reads the
    // iterating player.
    let mut tp_ctx = for_each_anaphor_context(ctx, &antecedents);
    let (filter, remainder) = parse_type_phrase_folding_with_ctx(clause, &mut tp_ctx);
    if !matches!(filter, TargetFilter::Any) && remainder.trim().is_empty() {
        // CR 702.122c + CR 400.7: "each creature that crewed it this turn" counts the
        // crew ledger, which keeps crewers that have since left; every other
        // crew-history shape stays a filter count for the demotion post-pass.
        if let TargetFilter::Typed(TypedFilter {
            type_filters,
            controller: None,
            properties,
        }) = &filter
        {
            if let (
                [TypeFilter::Creature],
                [FilterProp::CrewedThisTurn {
                    relation: CrewRelation::CrewedSource,
                }],
            ) = (type_filters.as_slice(), properties.as_slice())
            {
                return Some(QuantityRef::CrewHistoryCount {
                    relation: CrewRelation::CrewedSource,
                });
            }
        }
        return Some(QuantityRef::ObjectCount { filter });
    }

    None
}

fn for_each_anaphor_context(ctx: &ParseContext, antecedents: &PlayerAntecedents) -> ParseContext {
    ParseContext {
        relative_player_scope: antecedents.third_person.clone(),
        declared_player_scope: None,
        prior_player_declaration: false,
        ..ctx.clone_throwaway()
    }
}

/// CR 608.2c: Parse the object set named by a "for each [object]"
/// clause when the following instruction acts on each object itself rather than
/// only needing the count. This preserves object identity for patterns such as
/// "for each token you control that entered this turn, create a token that's a
/// copy of it".
#[allow(dead_code)]
pub(crate) fn parse_for_each_object_filter_clause(clause: &str) -> Option<TargetFilter> {
    parse_for_each_object_filter_clause_with_context(clause, &ParseContext::default())
}

pub(crate) fn parse_for_each_object_filter_clause_with_context(
    clause: &str,
    ctx: &ParseContext,
) -> Option<TargetFilter> {
    match parse_for_each_clause_with_context(clause, ctx)? {
        QuantityRef::ObjectCount { filter } => Some(filter),
        QuantityRef::EnteredThisTurn { filter } => {
            Some(add_filter_property(filter, FilterProp::EnteredThisTurn))
        }
        qty @ QuantityRef::ZoneCardCount {
            zone: ZoneRef::Graveyard,
            scope: CountScope::Controller,
            ..
        } => {
            // CR 108.2b + CR 608.2c: Use the controller's graveyard population
            // as the copy sources. Keep its zone, holder, and qualifier predicates,
            // and require each source object to be represented by a card.
            let population = nom_quantity::population_count_filter(&qty)?;
            let represented =
                TypedFilter::default().properties(vec![FilterProp::RepresentedByCard]);
            Some(TargetFilter::And {
                filters: vec![population, TargetFilter::Typed(represented)],
            })
        }
        _ => None,
    }
}

fn add_filter_property(filter: TargetFilter, property: FilterProp) -> TargetFilter {
    match filter {
        TargetFilter::Typed(mut typed) => {
            if !typed
                .properties
                .iter()
                .any(|existing| existing == &property)
            {
                typed.properties.push(property);
            }
            TargetFilter::Typed(typed)
        }
        TargetFilter::Or { filters } => TargetFilter::Or {
            filters: filters
                .into_iter()
                .map(|filter| add_filter_property(filter, property.clone()))
                .collect(),
        },
        TargetFilter::And { filters } => TargetFilter::And {
            filters: filters
                .into_iter()
                .map(|filter| add_filter_property(filter, property.clone()))
                .collect(),
        },
        TargetFilter::Not { filter } => TargetFilter::Not {
            filter: Box::new(add_filter_property(*filter, property)),
        },
        other => other,
    }
}

fn parse_for_each_kicker_count(clause: &str) -> Option<QuantityRef> {
    nom_quantity::parse_kicker_count_time_clause(clause)
        .ok()
        .map(|(_, quantity)| quantity)
}

fn parse_for_each_target_controlled_type(clause: &str) -> Option<QuantityRef> {
    let (rest, (type_text, controller)) = alt((
        terminated(
            take_until::<_, _, OracleError<'_>>(" target opponent controls"),
            tag(" target opponent controls"),
        )
        .map(|text| (text, ControllerRef::TargetOpponent)),
        terminated(
            take_until::<_, _, OracleError<'_>>(" target player controls"),
            tag(" target player controls"),
        )
        .map(|text| (text, ControllerRef::TargetPlayer)),
    ))
    .parse(clause)
    .ok()?;
    if !rest.trim().is_empty() {
        return None;
    }

    let (filter, remainder) = parse_type_phrase_folding(type_text);
    if remainder.trim().is_empty() {
        with_target_controller(filter, controller).map(|filter| QuantityRef::ObjectCount { filter })
    } else {
        None
    }
}

fn with_target_controller(filter: TargetFilter, controller: ControllerRef) -> Option<TargetFilter> {
    match filter {
        TargetFilter::Typed(mut typed) => {
            typed.controller = Some(controller);
            Some(TargetFilter::Typed(typed))
        }
        TargetFilter::Or { filters } => filters
            .into_iter()
            .map(|filter| with_target_controller(filter, controller.clone()))
            .collect::<Option<Vec<_>>>()
            .map(|filters| TargetFilter::Or { filters }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::oracle_ir::context::{ChainPriorPublishers, ChosenColorQualifierScope};
    use crate::types::ability::AttackRelationReading;
    use crate::types::ability::ChoiceType;
    use crate::types::ability::{
        CardTypeSetSource, Comparator, ControllerRef, FilterProp, PtStat, PtValueScope,
        RoundingMode, SubtypeExclusion, TypeFilter, TypedFilter,
    };
    use crate::types::mana::ManaColor;
    use crate::types::player::PlayerCounterKind;

    #[test]
    fn event_context_mana_produced_by_self() {
        for subject in ["~", "this creature"] {
            let phrase = format!("the amount of mana {subject} produced");
            assert_eq!(
                parse_event_context_quantity(&phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount
                })
            );
        }
        for phrase in [
            "the amount of mana another creature produced",
            "the amount of mana this creature produced last turn",
        ] {
            assert_ne!(
                parse_event_context_quantity(phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount
                })
            );
        }
    }

    // -----------------------------------------------------------------------
    // CR 608.2c — the spell-history swallow guard, and the narrow contract of
    // the retained tracked-set entry.
    // -----------------------------------------------------------------------

    /// Row 9. `parse_spell_history_clause`'s terminal fallback used to claim ANY
    /// clause containing a cast verb phrase, discarding whatever aggregation
    /// head preceded it and returning a confident bare spell count. That is the
    /// exact mechanism that made First Family, April O'Neil and Hurkyl silently
    /// wrong. This test drives the helper DIRECTLY, so it verifies the GUARD and
    /// not merely the combinator ordering that now claims those phrases earlier.
    #[test]
    fn spell_history_clause_declines_an_unconsumed_characteristic_head() {
        for clause in [
            "colors among permanents you control and spells you've cast this turn",
            "card type among spells you've cast this turn",
            "card types among noncreature spells you've cast this turn",
            "different subtypes among spells you've cast this turn",
            "different subtypes other than creature types among spells you've cast this turn",
            // The counter-kind head in its PRINTED form. This row read "kind of
            // counter among …" — a spelling no card uses, which the old
            // `tag("kind of counter") + opt("s")` composition happened to accept
            // while rejecting the real one. The test agreed with the bug and so
            // could not catch it; both are now spelled the way Perrie, the
            // Pulverizer prints it (verified against Scryfall).
            "different kinds of counters among spells you've cast this turn",
            // Plural-tolerant siblings of the same head, so the arm cannot
            // regress to matching exactly one hard-coded spelling.
            "different kind of counter among spells you've cast this turn",
            "kinds of counters among spells you've cast this turn",
        ] {
            assert_eq!(
                parse_spell_history_clause(clause, CountScope::Controller),
                None,
                "an aggregation head must NOT be swallowed as a bare spell count: {clause:?}"
            );
        }
    }

    /// Row 10. The guard is narrow: every bare and qualified spell-history form
    /// the 20+ cards in this class rely on keeps its pre-change reading.
    #[test]
    fn spell_history_clause_keeps_its_bare_and_qualified_readings() {
        for clause in [
            "spells you've cast this turn",
            "spell you've cast this turn",
            "spells you cast this turn",
        ] {
            assert_eq!(
                parse_spell_history_clause(clause, CountScope::Controller),
                Some((CountScope::Controller, None)),
                "bare spell-history forms must be unchanged: {clause:?}"
            );
        }

        for clause in [
            "instant and sorcery spell you've cast this turn",
            "noncreature spell you've cast this turn",
            "spells you've cast this turn from anywhere other than your hand",
        ] {
            let parsed = parse_spell_history_clause(clause, CountScope::Controller);
            let Some((scope, Some(filter))) = parsed else {
                panic!(
                    "qualified spell-history form must keep its filter: {clause:?} -> {parsed:?}"
                )
            };
            assert_eq!(scope, CountScope::Controller, "{clause:?}");
            assert!(
                !matches!(filter, TargetFilter::Any),
                "{clause:?} must keep a real filter, got {filter:?}"
            );
        }
    }

    /// Row 19, call site 1 of 2 (`oracle_quantity`'s "this way" `TrackedSetSize`
    /// fallback chain). Consolidating the three card-type combinators must NOT
    /// widen this site's source axis: only a tracked set may reach it.
    ///
    /// Preserving the SYMBOL `parse_distinct_card_types_among_tracked_set` is
    /// insufficient — the CONTRACT must stay narrow, which is what this asserts
    /// by feeding non-tracked-set populations directly to the entry the site
    /// calls.
    #[test]
    fn the_this_way_tracked_set_entry_stays_narrow() {
        use crate::parser::oracle_nom::quantity::parse_distinct_card_types_among_tracked_set as narrow;

        // Positive control (Occult Epiphany): the tracked set still routes.
        let (rest, qty) = narrow("card type among cards discarded this way")
            .expect("the tracked-set reading must survive consolidation");
        assert_eq!(rest, "");
        // Variant-level assertion (is this a tracked-set source?);
        // a member filter would not change the expected answer.
        assert!(
            matches!(
                qty,
                QuantityRef::DistinctCardTypes {
                    source: CardTypeSetSource::TrackedSet { .. }
                }
            ),
            "expected a TrackedSet source, got {qty:?}"
        );

        // Negatives: every other population must be refused HERE, even though
        // the merged head accepts them.
        for clause in [
            "card type among cards in your graveyard",
            "card type among permanents you control",
            "card type among spells you've cast this turn",
            "card type among permanents you control and spells you've cast this turn",
        ] {
            assert!(
                narrow(clause).is_err(),
                "a '{clause}' population must not reach the 'this way' token context"
            );
        }
    }

    /// DynQty subgroup D / Matrix #1 — the comparative hand-size producer builds the
    /// exact `PlayerAttribute` AST (Wojek Investigator). Fails iff EDIT 2 is reverted;
    /// independent of EDIT 1. The full `assert_eq` pins operand scope (Controller,
    /// CR 109.5) ≠ per-candidate attr scope (ScopedPlayer) — swapping them flips it.
    /// Sibling cells (fewer→LT, as many→EQ) and the fixed-arm reach-guard prove the
    /// alt is axis-composed and the numeric backtrack is intact.
    #[test]
    fn comparative_hand_size_producer_builds_player_attribute() {
        let gt = parse_for_each_clause("opponent who has more cards in hand than you");
        assert_eq!(
            gt,
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::HandSize {
                        player: PlayerScope::ScopedPlayer
                    }),
                    comparator: Comparator::GT,
                    value: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::Controller
                        }
                    }),
                }
            }),
            "Wojek exact AST"
        );

        let lt = parse_for_each_clause("opponent who has fewer cards in hand than you");
        assert!(
            matches!(
                lt,
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PlayerAttribute {
                        comparator: Comparator::LT,
                        ..
                    }
                })
            ),
            "fewer → LT: {lt:?}"
        );

        let eq = parse_for_each_clause("opponent who has as many cards in hand as you");
        assert!(
            matches!(
                eq,
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PlayerAttribute {
                        comparator: Comparator::EQ,
                        ..
                    }
                })
            ),
            "as many → EQ: {eq:?}"
        );

        // Reach-guard: the fixed-threshold arm is untouched — a numeric "N or more"
        // still lowers to a `Fixed` operand with `GE` (backtrack intact).
        let fixed = parse_for_each_clause("opponent who has 3 or more cards in hand");
        assert!(
            matches!(
                fixed,
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PlayerAttribute {
                        comparator: Comparator::GE,
                        ..
                    }
                })
            ),
            "fixed 'N or more' must still parse to GE: {fixed:?}"
        );
        if let Some(QuantityRef::PlayerCount {
            filter: PlayerFilter::PlayerAttribute { value, .. },
        }) = fixed
        {
            assert_eq!(
                *value,
                QuantityExpr::Fixed { value: 3 },
                "fixed operand = 3"
            );
        }
    }

    /// CR 109.4 + CR 109.5 + CR 402.1: the "for each [opponent|player] who
    /// controls/has <more|fewer> X than you" class, one exact `PlayerCount` per
    /// clause. The clause is the text after "for each ".
    ///
    /// Printed in this position: fewer creatures (Voice of Many, Birth of the
    /// Imperium) and "more cards in their hand" (Consuming Tide). Three refused
    /// clauses are printed here too: "who controls a creature" (Peacekeeper
    /// Avatar), "who controls one or more of those permanents" (Sudden Salvation)
    /// and "who has less life than you" (Great Unclean One). The other clauses are
    /// unprinted here; the nearest printed cards are:
    /// - more lands, plural opponents: Priest of the Blessed Graf, "the number of
    ///   opponents who control more lands than you".
    /// - more lands, any player: Cartographer's Hawk, "a player who controls more
    ///   lands than you".
    /// - more life: Namor, Atlantean King, "a player who has more life than you".
    /// - eight or more lands: Owlbear Cub, "a player who controls eight or more
    ///   lands".
    /// - less cards in hand: Wojek Investigator, "each opponent who has more cards
    ///   in hand than you".
    /// - less life than you do: Keeper of the Flame, "target opponent who has more
    ///   life than you do".
    /// - fewer creatures than you do: Keeper of the Beasts, "target opponent who
    ///   controls more creatures than you do".
    /// - fewer creatures than they do: Oath of Druids, "target player who controls
    ///   more creatures than they do".
    /// - the "wibble" type phrase: Voice of Many with an unreadable word added.
    #[test]
    fn for_each_player_comparison_with_you_builds_player_count() {
        let controls = |relation, comparator, bare: TypedFilter| QuantityRef::PlayerCount {
            filter: PlayerFilter::ControlsCount {
                relation,
                filter: TargetFilter::Typed(bare.clone()),
                comparator,
                count: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(bare.controller(ControllerRef::You)),
                    },
                }),
            },
        };
        let hand = |player| QuantityRef::HandSize { player };

        let expected = vec![
            (
                "opponent who controls fewer creatures than you",
                Some(controls(
                    PlayerRelation::Opponent,
                    Comparator::LT,
                    TypedFilter::creature(),
                )),
            ),
            (
                "opponents who control more lands than you",
                Some(controls(
                    PlayerRelation::Opponent,
                    Comparator::GT,
                    TypedFilter::land(),
                )),
            ),
            (
                "player who controls more lands than you",
                Some(controls(
                    PlayerRelation::All,
                    Comparator::GT,
                    TypedFilter::land(),
                )),
            ),
            (
                "opponent who has more cards in their hand than you",
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr: Box::new(hand(PlayerScope::ScopedPlayer)),
                        comparator: Comparator::GT,
                        value: Box::new(QuantityExpr::Ref {
                            qty: hand(PlayerScope::Controller),
                        }),
                    },
                }),
            ),
        ];
        let actual: Vec<_> = expected
            .iter()
            .map(|(clause, _)| (*clause, parse_for_each_clause(clause)))
            .collect();
        assert_eq!(actual, expected);

        for clause in [
            // Presence and threshold: not a comparison with "you".
            "opponent who controls a creature",
            "opponent who controls 8 or more lands",
            // The shared relative-clause reader accepts this life comparison; this
            // position does not.
            "opponent who has more life than you",
            // Text left after the comparison, or inside its type phrase.
            "opponent who controls fewer creatures than you do",
            "opponent who controls fewer creatures wibble than you",
            // Unsupported wording, pinned as refused; these rows isolate no check of
            // their own.
            "opponent who controls one or more of those permanents",
            "opponent who has less life than you",
            "opponent who has less life than you do",
            "opponent who has less cards in hand than you",
            "opponent who controls fewer creatures than they do",
        ] {
            assert_eq!(parse_for_each_clause(clause), None, "{clause}");
        }
    }

    /// The expected `QuantityExpr::Difference` for "power and toughness" order:
    /// `Difference { Ref(Power{Recipient}), Ref(Toughness{Recipient}) }`.
    /// Operand order is irrelevant at resolution (`Difference` resolves to an
    /// unsigned magnitude — an Oracle templating convention) but the
    /// constructor pins it for assertion.
    fn pt_difference() -> QuantityExpr {
        QuantityExpr::Difference {
            left: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Recipient,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                },
            }),
            right: Box::new(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Recipient,
                },
            }),
        }
    }

    /// CR 400.7 + CR 700.4: "the total power of <subtype> that died this turn"
    /// aggregates the death-time power snapshot over this turn's battlefield→
    /// graveyard records, not live battlefield objects.
    #[test]
    fn total_power_of_subtype_that_died_this_turn_is_zone_change_aggregate() {
        assert_eq!(
            parse_quantity_ref("the total power of Daleks that died this turn"),
            Some(QuantityRef::ZoneChangeAggregateThisTurn {
                from: Some(Zone::Battlefield),
                to: Some(Zone::Graveyard),
                filter: TargetFilter::Typed(TypedFilter::default().subtype("Dalek".to_string())),
                function: AggregateFunction::Sum,
                property: ObjectProperty::Power,
            })
        );
    }

    /// CR 109.5: "under your control" scopes the aggregate to the source's
    /// controller via `inject_controller_you` (controller=You + InZone Battlefield).
    #[test]
    fn total_toughness_died_under_your_control_injects_controller() {
        let qty = parse_quantity_ref(
            "the total toughness of creatures that died under your control this turn",
        )
        .expect("must parse");
        let QuantityRef::ZoneChangeAggregateThisTurn {
            from,
            to,
            filter,
            function,
            property,
        } = qty
        else {
            panic!("expected ZoneChangeAggregateThisTurn, got {qty:?}");
        };
        assert_eq!(from, Some(Zone::Battlefield));
        assert_eq!(to, Some(Zone::Graveyard));
        assert_eq!(function, AggregateFunction::Sum);
        assert_eq!(property, ObjectProperty::Toughness);
        let TargetFilter::Typed(tf) = filter else {
            panic!("expected Typed filter");
        };
        assert_eq!(tf.controller, Some(ControllerRef::You));
        assert!(tf
            .properties
            .iter()
            .any(|p| matches!(p, FilterProp::InZone { zone } if *zone == Zone::Battlefield)));
    }

    /// Regression guard: a present-tense "total power of creatures you control"
    /// (no "died this turn") still resolves to the live-battlefield `Aggregate`,
    /// NOT the zone-change sibling.
    #[test]
    fn total_power_you_control_stays_live_aggregate() {
        assert_eq!(
            parse_quantity_ref("the total power of creatures you control"),
            Some(QuantityRef::PropertyAggregate(
                crate::types::ability::PropertyAggregate::new(
                    AggregateFunction::Sum,
                    ObjectProperty::Power,
                    crate::types::ability::CardTypeSetSource::Objects {
                        filter: TargetFilter::Typed(
                            TypedFilter::creature().controller(ControllerRef::You)
                        )
                    }
                )
                .expect("statically valid property aggregate")
            ))
        );
    }

    #[test]
    fn difference_between_its_power_and_toughness() {
        assert_eq!(
            parse_cda_quantity("the difference between its power and toughness"),
            Some(pt_difference()),
            "Doran's `where X is` tail must resolve to a typed Difference, not a Variable"
        );
    }

    #[test]
    fn difference_between_self_ref_power_and_toughness() {
        // `~`-normalized self-reference form
        assert_eq!(
            parse_cda_quantity("the difference between ~'s power and toughness"),
            Some(pt_difference()),
        );
    }

    #[test]
    fn difference_between_this_creatures_power_and_toughness() {
        assert_eq!(
            parse_cda_quantity("the difference between this creature's power and toughness"),
            Some(pt_difference()),
        );
    }

    #[test]
    fn difference_between_toughness_and_power_order_irrelevant() {
        // The reversed ordering parses to a Difference with swapped operands;
        // resolution is absolute, so both produce the same value at runtime.
        let expr = parse_cda_quantity("the difference between its toughness and power");
        assert!(
            matches!(
                expr,
                Some(QuantityExpr::Difference { ref left, ref right })
                    if matches!(**left, QuantityExpr::Ref { qty: QuantityRef::Toughness { scope: ObjectScope::Recipient } })
                    && matches!(**right, QuantityExpr::Ref { qty: QuantityRef::Power { scope: ObjectScope::Recipient, .. } })
            ),
            "reversed ordering should still parse to a Difference, got {expr:?}"
        );
    }

    #[test]
    fn event_context_difference_between_trigger_creatures_power_and_toughness() {
        let expr = parse_event_context_quantity(
            "the difference between that creature's power and its toughness",
        );
        assert!(
            matches!(
                expr,
                Some(QuantityExpr::Difference { ref left, ref right })
                    if matches!(**left, QuantityExpr::Ref { qty: QuantityRef::Power { scope: ObjectScope::Demonstrative, .. } })
                    && matches!(**right, QuantityExpr::Ref { qty: QuantityRef::Toughness { scope: ObjectScope::Demonstrative } })
            ),
            "bare demonstrative referent must use Demonstrative, got {expr:?}"
        );
    }

    #[test]
    fn event_context_pt_difference_does_not_claim_recipient_surfaces() {
        for phrase in [
            "the difference between its power and toughness",
            "the difference between ~'s power and its toughness",
            "the difference between this creature's power and toughness",
        ] {
            assert_eq!(
                parse_event_context_quantity(phrase),
                None,
                "recipient phrase must not bind to Demonstrative: {phrase:?}"
            );
            assert_eq!(
                parse_cda_quantity(phrase),
                Some(pt_difference()),
                "recipient grammar must remain reachable for {phrase:?}"
            );
        }
    }

    /// CR 107.1a: a "where X is half …, rounded …" binding routes through
    /// `parse_cda_quantity`; before the fractional arm it fell through to
    /// `Variable { name: "<whole phrase>" }` (resolves to 0). These assert the
    /// fractional wrapper composes over the general quantity grammar's inner for
    /// every supported class — life total, "the number of <type> you control",
    /// and "<type> cards in your graveyard".
    #[test]
    fn cda_half_life_total_rounded_up() {
        // Chainer's Torment: "half your life total, rounded up"
        assert_eq!(
            parse_cda_quantity("half your life total, rounded up"),
            Some(QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Controller,
                    },
                }),
                divisor: 2,
                rounding: RoundingMode::Up,
            }),
        );
    }

    #[test]
    fn cda_half_number_of_artifacts_you_control_rounded_down() {
        // Imskir Iron-Eater: "half the number of artifacts you control, rounded down"
        let expr = parse_cda_quantity("half the number of artifacts you control, rounded down");
        assert!(
            matches!(
                expr,
                Some(QuantityExpr::DivideRounded { ref inner, divisor: 2, rounding: RoundingMode::Down })
                    if matches!(**inner, QuantityExpr::Ref { qty: QuantityRef::ObjectCount { .. } })
            ),
            "expected DivideRounded{{ Ref(ObjectCount), 2, Down }}, got {expr:?}"
        );
    }

    #[test]
    fn cda_half_creature_cards_in_graveyard_rounded_up() {
        // Ghoulcaller's Harvest: "half the number of creature cards in your graveyard, rounded up"
        let expr =
            parse_cda_quantity("half the number of creature cards in your graveyard, rounded up");
        assert!(
            matches!(
                expr,
                Some(QuantityExpr::DivideRounded {
                    divisor: 2,
                    rounding: RoundingMode::Up,
                    ..
                })
            ),
            "expected DivideRounded with Up rounding, got {expr:?}"
        );
    }

    #[test]
    fn cda_type_filtered_cards_in_chosen_players_graveyard() {
        // CR 613.1: "creature cards in the chosen player's graveyard" — a type-
        // filtered card count scoped to the source's persisted chosen player.
        // Recognizing "the chosen player's <zone>" on the shared scoped-zone path
        // lets the type filter compose, mirroring "your"/"opponents'" graveyards.
        let expr =
            parse_cda_quantity("the number of creature cards in the chosen player's graveyard");
        assert_eq!(
            expr,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: vec![TypeFilter::Creature],
                    scope: CountScope::SourceChosenPlayer,
                    filter: None,
                },
            }),
            "got {expr:?}"
        );
    }

    #[test]
    fn cda_color_filtered_cards_in_chosen_players_graveyard() {
        // CR 613.1: Haunting Apparition — "green creature cards in the chosen
        // player's graveyard". A color (property) filter routes through the
        // general typed-phrase path as an `ObjectCount`; the "the chosen player's"
        // zone qualifier must set `ControllerRef::SourceChosenPlayer`, mirroring
        // how "your graveyard" sets `ControllerRef::You`.
        let expr = parse_cda_quantity(
            "the number of green creature cards in the chosen player's graveyard",
        );
        let Some(QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(tf),
                },
        }) = expr
        else {
            panic!("expected ObjectCount with a typed filter, got {expr:?}");
        };
        assert_eq!(tf.type_filters, vec![TypeFilter::Creature]);
        assert_eq!(tf.controller, Some(ControllerRef::SourceChosenPlayer));
        assert!(tf.properties.contains(&FilterProp::HasColor {
            color: ManaColor::Green
        }));
        assert!(tf.properties.contains(&FilterProp::InZone {
            zone: crate::types::zones::Zone::Graveyard
        }));
    }

    #[test]
    fn cda_half_highest_opponent_life_rounded_up() {
        // Malignus: "half the highest life total among your opponents, rounded up".
        // The inner is a cross-player life aggregate the general nom grammar does
        // not reach, so the fraction must recurse into the CDA quantity parser.
        let expr =
            parse_cda_quantity("half the highest life total among your opponents, rounded up");
        assert!(
            matches!(
                expr,
                Some(QuantityExpr::DivideRounded { ref inner, divisor: 2, rounding: RoundingMode::Up })
                    if matches!(
                        **inner,
                        QuantityExpr::Ref {
                            qty: QuantityRef::LifeTotal {
                                player: PlayerScope::Opponent { aggregate: AggregateFunction::Max },
                            },
                        },
                    )
            ),
            "expected DivideRounded(LifeTotal(Opponent Max), 2, Up), got {expr:?}"
        );
    }

    #[test]
    fn for_each_counter_on_self_normalized() {
        let qty = parse_for_each_clause("+1/+1 counter on ~").unwrap();
        match qty {
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(counter_type),
            } => assert_eq!(counter_type, CounterType::Plus1Plus1),
            other => panic!("Expected CountersOn{{Source, P1P1}}, got {other:?}"),
        }
    }

    #[test]
    fn quantity_ref_age_counters_on_normalized_self() {
        // Phase-1 prerequisite for the dynamic damage-prevention amount
        // (Cover of Winter): "this enchantment" is `~`-normalized before the
        // imperative effect parser sees the clause, so the quantity text that
        // reaches parse_quantity_ref is "the number of age counters on ~".
        let qty = parse_quantity_ref("the number of age counters on ~").unwrap();
        match qty {
            QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(ref counter_type),
            } => assert_eq!(*counter_type, CounterType::Age),
            other => panic!("Expected CountersOn{{Source, age}}, got {other:?}"),
        }
    }

    #[test]
    fn quantity_ref_counter_type_strips_quantity_lead_ins() {
        for (phrase, expected) in [
            (
                "equal to the number of verse counters on it",
                Some(CounterType::Generic("verse".to_string())),
            ),
            (
                "x life, where x is the number of +1/+1 counters on it",
                Some(CounterType::Plus1Plus1),
            ),
            ("equal to the number of counters on it", None),
        ] {
            let qty = parse_quantity_ref(phrase).unwrap_or_else(|| panic!("failed: {phrase}"));
            match qty {
                QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type,
                } => assert_eq!(counter_type, expected, "phrase: {phrase}"),
                other => panic!("Expected CountersOn{{Source, _}} for {phrase}, got {other:?}"),
            }
        }
    }

    #[test]
    fn quantity_ref_self_loyalty_is_loyalty_counters_on_source() {
        // CR 306.5c: a planeswalker's loyalty on the battlefield is its
        // loyalty-counter count, so every self-possessive "loyalty" phrasing
        // (Nissa, Ascended Animist's "where X is ~'s loyalty") resolves to
        // `CountersOn { Source, Loyalty }`.
        for phrase in ["~'s loyalty", "its loyalty", "this card's loyalty"] {
            let qty = parse_quantity_ref(phrase).unwrap_or_else(|| panic!("failed: {phrase}"));
            match qty {
                QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: Some(CounterType::Loyalty),
                } => {}
                other => {
                    panic!("Expected CountersOn{{Source, Loyalty}} for {phrase}, got {other:?}")
                }
            }
        }
    }

    #[test]
    fn quantity_ref_all_counters_on_normalized_self() {
        for phrase in [
            "the number of counters on ~",
            "the number of counters on it",
        ] {
            let qty = parse_quantity_ref(phrase).unwrap();
            match qty {
                QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: None,
                } => {}
                other => panic!("Expected CountersOn{{Source, any}} for {phrase}, got {other:?}"),
            }
        }
    }

    #[test]
    fn quantity_ref_all_counters_on_that_object() {
        for phrase in [
            "the number of counters on that creature",
            "the number of counters on that permanent",
        ] {
            let qty = parse_quantity_ref(phrase).unwrap();
            match qty {
                QuantityRef::CountersOn {
                    scope: ObjectScope::Target,
                    counter_type: None,
                } => {}
                other => panic!("Expected CountersOn{{Target, any}} for {phrase}, got {other:?}"),
            }
        }
    }

    #[test]
    fn for_each_any_counter_on_self_type_phrase() {
        // CR 122.1: "counter on this [type]" / "counter on ~" — an EXPLICIT
        // self-reference binds to the source at parse time.
        // Gavel of the Righteous: "gets +1/+1 for each counter on this Equipment."
        for phrase in [
            "counter on this equipment",
            "counter on this artifact",
            "counter on this permanent",
            "counter on ~",
            "counters on this equipment",
        ] {
            let qty = parse_for_each_clause(phrase);
            assert!(
                matches!(
                    qty,
                    Some(QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: None,
                    })
                ),
                "expected CountersOn{{Source, None}} for {phrase:?}, got {qty:?}"
            );
        }
    }

    /// CR 608.2k: the bare pronoun defers instead — `lower_static_ir` binds it
    /// to the recipient for a per-recipient anthem (Luxior, Giada's Gift:
    /// "Equipped creature gets +1/+1 for each counter on it") and to the source
    /// when the static modifies only the object printing it.
    #[test]
    fn for_each_any_counter_on_pronoun_defers() {
        let qty = parse_for_each_clause_deferred("counter on it", None);
        assert!(
            matches!(
                qty,
                Some(QuantityRef::CountersOn {
                    scope: ObjectScope::Anaphoric,
                    counter_type: None,
                })
            ),
            "expected CountersOn{{Anaphoric, None}}, got {qty:?}"
        );
    }

    #[test]
    fn plain_for_each_counter_pronoun_settles_to_source() {
        let qty = parse_for_each_clause("counter on it");
        assert!(
            matches!(
                qty,
                Some(QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: None,
                })
            ),
            "plain entry must settle the pronoun to Source, got {qty:?}"
        );
    }

    /// CR 608.2k + CR 608.2h: the census pronoun binds only a context that
    /// POSITIVELY names the ability's own object — a self-referential trigger
    /// subject whose condition names no other object, with no nearer object
    /// anywhere in the chain. Every other context declines; the shared
    /// quantity entry never reads the pronoun.
    #[test]
    fn kinds_census_pronoun_self_antecedent_requires_the_abilitys_own_object() {
        let self_trigger = ParseContext {
            subject: Some(TargetFilter::SelfRef),
            in_trigger: true,
            trigger_condition_objects: TriggerConditionObjects::SourceOnly,
            ..Default::default()
        };
        assert_eq!(
            kinds_census_pronoun_self_antecedent(&self_trigger),
            Some(TargetFilter::SelfRef)
        );
        // CR 509.3a: a condition that pins "it" to the source itself ("~
        // blocks") still names only the ability's own object.
        assert_eq!(
            kinds_census_pronoun_self_antecedent(&ParseContext {
                object_pronoun_ref: Some(TargetFilter::SelfRef),
                ..self_trigger.clone()
            }),
            Some(TargetFilter::SelfRef)
        );
        // The shared quantity entry declines the pronoun census even here, so
        // no pump, object-filter, or repeat caller can read it.
        assert_eq!(
            parse_for_each_clause_with_context("kind of counter on it", &self_trigger),
            None
        );
        // Reach guard: the non-pronoun census parses on the same entry.
        assert!(matches!(
            parse_for_each_clause_with_context(
                "kind of counter on permanents you control",
                &self_trigger,
            ),
            Some(QuantityRef::DistinctCounterKindsAmong { .. })
        ));

        let creature_you_control =
            TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::You));
        let declines = [
            (
                "typed trigger subject",
                ParseContext {
                    subject: Some(creature_you_control),
                    ..self_trigger.clone()
                },
            ),
            (
                "subject Any",
                ParseContext {
                    subject: Some(TargetFilter::Any),
                    ..self_trigger.clone()
                },
            ),
            (
                "no subject",
                ParseContext {
                    subject: None,
                    ..self_trigger.clone()
                },
            ),
            (
                "sacrifice anchor",
                ParseContext {
                    subject: Some(TargetFilter::CostPaidObject),
                    ..self_trigger.clone()
                },
            ),
            (
                "non-trigger SelfRef",
                ParseContext {
                    in_trigger: false,
                    ..self_trigger.clone()
                },
            ),
            (
                "condition names a second object",
                ParseContext {
                    trigger_condition_objects: TriggerConditionObjects::NotSourceOnly,
                    ..self_trigger.clone()
                },
            ),
            (
                "condition objects unestablished",
                ParseContext {
                    trigger_condition_objects: TriggerConditionObjects::Unestablished,
                    ..self_trigger.clone()
                },
            ),
            (
                "spell-cast object pronoun",
                ParseContext {
                    object_pronoun_ref: Some(TargetFilter::TriggeringSource),
                    ..self_trigger.clone()
                },
            ),
            (
                "pinned event recipient",
                ParseContext {
                    object_pronoun_ref: Some(TargetFilter::EventTarget),
                    ..self_trigger.clone()
                },
            ),
            (
                "parent target",
                ParseContext {
                    parent_target_available: true,
                    ..self_trigger.clone()
                },
            ),
            (
                "chain-declared target",
                ParseContext {
                    chain_declared_object_target: Some(
                        TargetFilter::Typed(TypedFilter::creature()),
                    ),
                    ..self_trigger.clone()
                },
            ),
            (
                "token created in chain",
                ParseContext {
                    token_created_in_chain: true,
                    ..self_trigger.clone()
                },
            ),
            (
                "prior mass population",
                ParseContext {
                    chain_prior_mass_population: Some(TargetFilter::Typed(TypedFilter::creature())),
                    ..self_trigger.clone()
                },
            ),
            (
                "prior exile producer",
                ParseContext {
                    chain_prior_publishers: ChainPriorPublishers::IncludesExile,
                    ..self_trigger.clone()
                },
            ),
            (
                "prior chosen target",
                ParseContext {
                    chain_prior_chosen_target: Some(TargetFilter::Typed(TypedFilter::creature())),
                    ..self_trigger.clone()
                },
            ),
        ];
        for (label, ctx) in &declines {
            assert_eq!(kinds_census_pronoun_self_antecedent(ctx), None, "{label}");
        }
    }

    /// CR 122.1 + CR 608.2k: the census-pronoun tail detector fires on a
    /// "for each kind of counter on it/them" quantifier at any position, never
    /// on a doubling of "each kind of counter on it", a non-pronoun census, or a
    /// quoted granted ability's own census.
    #[test]
    fn kinds_pronoun_census_tail_is_a_for_each_quantifier_on_a_pronoun() {
        for text in [
            "draw a card for each kind of counter on it",
            "Target creature gets +1/+1 until end of turn for each kind of counter on it.",
            "creatures you control get +1/+1 for each kind of counter on them",
            "for each kind of counter among them, draw a card",
        ] {
            assert!(has_kinds_pronoun_census_tail(text), "{text:?}");
        }
        for text in [
            "double the number of each kind of counter on it",
            "draw a card for each kind of counter on permanents you control",
            "draw a card for each kind of counter on items you control",
            "target creature gains \"Whenever this creature deals combat damage to a player, draw a card for each kind of counter on it\" and it can't be blocked this turn",
        ] {
            assert!(!has_kinds_pronoun_census_tail(text), "{text:?}");
        }
    }

    /// CR 608.2k: with no context there is no antecedent, so the context-free
    /// entry declines the pronoun census — through every fallback — while the
    /// static-only deferred entry keeps the `SelfRef` placeholder its binder
    /// resolves only when the pronoun agrees in number with the static's
    /// subject; a mismatched or unknown subject number declines.
    #[test]
    fn kinds_census_pronoun_without_context_declines_or_defers() {
        // Reach guard: the context-free entry parses the non-pronoun census.
        assert!(matches!(
            parse_for_each_clause("kind of counter on permanents you control"),
            Some(QuantityRef::DistinctCounterKindsAmong { .. })
        ));
        assert_eq!(parse_for_each_clause("kind of counter on it"), None);
        assert_eq!(parse_for_each_clause("kind of counter on them"), None);
        let placeholder = Some(QuantityRef::DistinctCounterKindsAmong {
            filter: TargetFilter::SelfRef,
        });
        for (text, subject_number, expected) in [
            (
                "kind of counter on it",
                Some(AnaphorNumber::Singular),
                placeholder.clone(),
            ),
            (
                "kind of counter on them",
                Some(AnaphorNumber::Plural),
                placeholder.clone(),
            ),
            ("kind of counter on it", Some(AnaphorNumber::Plural), None),
            (
                "kind of counter on them",
                Some(AnaphorNumber::Singular),
                None,
            ),
            ("kind of counter on it", None, None),
            ("kind of counter on them", None, None),
        ] {
            assert_eq!(
                parse_for_each_clause_deferred(text, subject_number),
                expected,
                "{text:?} after a {subject_number:?} subject"
            );
        }
    }

    /// CR 122.1: "kind(s) of counter(s) on <object>" quantifies over counter
    /// kinds; no counter is named "kind". Every quantity entry either reads the
    /// distinct-kinds census (where its grammar binds the object) or declines —
    /// none counts a counter named "kind of" / "kinds of" / "different kinds of".
    #[test]
    fn counter_kind_quantifier_is_never_read_as_a_counter_name() {
        // Reach guards: the real census phrases and ordinary named counters
        // still read through the same entries.
        assert!(matches!(
            parse_for_each_clause("kind of counter on permanents you control"),
            Some(QuantityRef::DistinctCounterKindsAmong { .. })
        ));
        assert!(matches!(
            parse_quantity_ref(
                "the number of different kinds of counters among permanents you control"
            ),
            Some(QuantityRef::DistinctCounterKindsAmong { .. })
        ));
        for (text, counter_type) in [
            (
                "acquired taste counter on ~",
                CounterType::Generic("acquired taste".into()),
            ),
            ("the number of +1/+1 counters on ~", CounterType::Plus1Plus1),
            ("oil counter on it", CounterType::Generic("oil".into())),
            ("kind counters on ~", CounterType::Generic("kind".into())),
        ] {
            assert_eq!(
                parse_quantity_ref(text),
                Some(QuantityRef::CountersOn {
                    scope: ObjectScope::Source,
                    counter_type: Some(counter_type),
                }),
                "{text:?}"
            );
        }

        let census_phrases = [
            "kind of counter on ~",
            "kind of counter on it",
            "kinds of counters on ~",
            "the number of kinds of counters on ~",
            "the number of kind of counter on it",
            "different kinds of counters on ~",
            "the number of different kinds of counters on ~",
            "the number of different kinds of counters on it",
            "kind of counter on that creature",
            "kinds of counters on that permanent",
            "kind of counter on target creature",
        ];
        for text in census_phrases {
            assert_eq!(
                parse_quantity_ref(text),
                None,
                "parse_quantity_ref({text:?})"
            );
            assert_eq!(
                parse_cda_quantity(text),
                None,
                "parse_cda_quantity({text:?})"
            );
            assert_eq!(
                parse_for_each_clause(text),
                None,
                "parse_for_each_clause({text:?})"
            );
            // The static-only deferred entry keeps its `SelfRef` placeholder for
            // the bare pronoun census after an agreeing (singular) subject;
            // every other phrase declines.
            let expected_deferred = (text == "kind of counter on it").then_some(
                QuantityRef::DistinctCounterKindsAmong {
                    filter: TargetFilter::SelfRef,
                },
            );
            assert_eq!(
                parse_for_each_clause_deferred(text, Some(AnaphorNumber::Singular)),
                expected_deferred,
                "parse_for_each_clause_deferred({text:?})"
            );
        }
    }

    #[test]
    fn for_each_singular_counter_on_self() {
        // Singular "counter on it" (not "counters on it") — same deferred
        // referent, exercising the singular arm of the counter-word axis.
        let qty = parse_for_each_clause_deferred("blight counter on it", None).unwrap();
        assert!(
            matches!(qty, QuantityRef::CountersOn { scope: ObjectScope::Anaphoric, counter_type: Some(ref counter_type) } if *counter_type == CounterType::Generic("blight".to_string())),
            "singular counter form should defer the pronoun, got {qty:?}"
        );
    }

    #[test]
    fn for_each_time_it_was_kicked_maps_to_kicker_count() {
        assert_eq!(
            parse_for_each_clause("time it was kicked"),
            Some(QuantityRef::KickerCount)
        );
        assert_eq!(
            parse_for_each_clause("time this spell was kicked"),
            Some(QuantityRef::KickerCount)
        );
    }

    #[test]
    fn for_each_time_gendered_pronoun_was_kicked_maps_to_kicker_count() {
        // CR 702.33c-d: named creatures that self-reference with a
        // gendered/singular pronoun (Batroc the Leaper: "he was kicked") name
        // the same kicker count as the neuter "it was kicked" form.
        for subject in ["he", "she", "they"] {
            assert_eq!(
                parse_for_each_clause(&format!("time {subject} was kicked")),
                Some(QuantityRef::KickerCount),
                "'{subject} was kicked' should map to KickerCount"
            );
        }
        // Plural verb agreement ("were kicked") is accepted for distributive
        // subjects.
        assert_eq!(
            parse_for_each_clause("time they were kicked"),
            Some(QuantityRef::KickerCount)
        );
    }

    #[test]
    fn for_each_time_not_kicked_is_not_kicker_count() {
        // The verb anchor is mandatory: a "time …" clause without
        // "was/were kicked" must not be misread as a kicker count. Tests the
        // changed recognizer directly so the guard is exercised without
        // coupling to unrelated for-each branches.
        assert_eq!(parse_for_each_kicker_count("time he was kissed"), None);
        assert_eq!(parse_for_each_kicker_count("time it dealt damage"), None);
        assert_eq!(
            parse_for_each_kicker_count("time a creature was kicked"),
            None
        );
        assert_eq!(parse_for_each_kicker_count("time was kicked"), None);
        // A trailing tail after "was kicked" is not full consumption, so the
        // clause is not a bare kicker count either.
        assert_eq!(
            parse_for_each_kicker_count("time it was kicked this turn, draw"),
            None
        );
        // Positive reach-guard: a genuine non-kicker for-each still resolves to
        // its own quantity through the full dispatch, proving the negatives
        // above are not vacuously failing on unrelated grounds.
        assert!(matches!(
            parse_for_each_clause("creature you control"),
            Some(QuantityRef::ObjectCount { .. })
        ));
    }

    #[test]
    fn for_each_counter_on_that_creature() {
        let qty = parse_for_each_clause("+1/+1 counter on that creature").unwrap();
        assert!(
            matches!(qty, QuantityRef::CountersOn { scope: ObjectScope::Target, counter_type: Some(ref counter_type) } if *counter_type == CounterType::Plus1Plus1),
            "counter on that creature should produce CountersOnTarget, not CountersOnSelf"
        );
    }

    #[test]
    fn for_each_this_way_produces_tracked_set_size() {
        // A destination-less bare "card ... this way" keeps the unfiltered set.
        let qty = parse_for_each_clause("card returned this way").unwrap();
        assert_eq!(qty, QuantityRef::TrackedSetSize);
    }

    #[test]
    fn parse_for_each_clause_counts_control_gained_this_way() {
        let control_gained = QuantityRef::FilteredTrackedSetSize {
            filter: Box::new(TargetFilter::Any),
            caused_by: Some(ThisWayCause::ControlGained),
            destination: None,
        };
        for clause in [
            "one they gained control of this way",
            "one that player gained control of this way",
        ] {
            assert_eq!(parse_for_each_clause(clause), Some(control_gained.clone()));
        }
        assert!(!matches!(
            parse_for_each_clause("one they exiled this way"),
            Some(QuantityRef::FilteredTrackedSetSize {
                caused_by: Some(ThisWayCause::ControlGained),
                ..
            })
        ));
    }

    #[test]
    fn for_each_card_exiled_from_your_hand_this_way_tracks_hand_exiles() {
        let qty = parse_for_each_clause("card exiled from your hand this way").unwrap();
        assert_eq!(qty, QuantityRef::ExiledFromHandThisResolution);
    }

    /// CR 608.2c + CR 122.1: "[type] counter[s] removed this way" must dispatch
    /// to `PreviousEffectAmount` so the resolver picks up the actual count of
    /// counters removed by the parent `Effect::RemoveCounter`. Coalition Relic
    /// and the Storage Counter cycle depend on this dispatch — without it, the
    /// generic `TrackedSetSize` fallback returns the count of *objects* affected
    /// (always 1 for a self-counter-removal), which is wrong.
    #[test]
    fn for_each_opponent_drew_two_or_more_cards_this_turn() {
        let qty = parse_for_each_clause("opponent who drew two or more cards this turn").unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            } => {
                assert_eq!(*value, QuantityExpr::Fixed { value: 2 });
                assert!(matches!(
                    attr.as_ref(),
                    QuantityRef::CardsDrawnThisTurn { .. }
                ));
            }
            other => panic!("expected PlayerCount PlayerAttribute draw filter, got {other:?}"),
        }
    }

    #[test]
    fn for_each_opponent_had_two_lands_enter_this_turn() {
        let qty = parse_for_each_clause(
            "opponent who had two or more lands enter the battlefield under their control this turn",
        )
        .unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            } => {
                assert_eq!(*value, QuantityExpr::Fixed { value: 2 });
                assert!(matches!(
                    attr.as_ref(),
                    QuantityRef::BattlefieldEntriesThisTurn { .. }
                ));
            }
            other => {
                panic!("expected PlayerCount PlayerAttribute land-entry filter, got {other:?}")
            }
        }
    }

    /// Every counter-removed for-each phrase lowers to the same
    /// `PreviousEffectAmount { Total }` — the counter-type word and the "this way"
    /// suffix are both informational; the runtime amount is whatever the parent
    /// effect removed.
    #[test]
    fn for_each_counter_removed_phrases_are_previous_effect_amount() {
        for (phrase, note) in [
            ("charge counter removed this way", "typed singular"),
            ("charge counters removed this way", "typed plural"),
            ("counter removed this way", "untyped — no leading type word"),
            (
                "storage counter removed this way",
                "Storage Counter cycle (Saprazzan Cove)",
            ),
            (
                "counter removed",
                "Blademane Baku — no \"this way\" suffix on the activated tail",
            ),
        ] {
            let qty = parse_for_each_clause(phrase)
                .unwrap_or_else(|| panic!("{phrase:?} ({note}) must parse"));
            assert_eq!(
                qty,
                QuantityRef::PreviousEffectAmount {
                    channel: crate::types::ability::DamageChannel::Total,
                    aggregate: AggregateFunction::Sum,
                },
                "{phrase:?} ({note})"
            );
        }
    }

    /// CR 205.3m + CR 107.1a: the category-restricted distinct-subtype count
    /// ("creature types among <population>") is a for-each clause, so it both
    /// multiplies ungrouped and divides grouped (Sarek: "for every five creature
    /// types among non-Borg creatures you control").
    #[test]
    fn for_each_creature_types_among_population_counts_and_groups() {
        use crate::types::ability::SubtypeExclusion;
        use crate::types::card_type::SubtypeSet;
        let distinct = parse_for_each_clause("creature type among non-borg creatures you control")
            .expect("ungrouped distinct creature-type count parses");
        let QuantityRef::DistinctSubtypes {
            source: CardTypeSetSource::Objects { filter },
            exclude: SubtypeExclusion::None,
            restrict: Some(SubtypeSet::Creature),
        } = &distinct
        else {
            panic!("expected restricted DistinctSubtypes, got {distinct:?}");
        };
        let TargetFilter::Typed(typed) = filter else {
            panic!("expected typed population, got {filter:?}");
        };
        assert_eq!(typed.controller, Some(ControllerRef::You));
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
        assert!(typed
            .type_filters
            .contains(&TypeFilter::Non(Box::new(TypeFilter::Subtype(
                "Borg".to_string()
            )))));
        assert_eq!(
            parse_for_each_clause_expr("five creature types among non-borg creatures you control"),
            Some(QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref { qty: distinct }),
                divisor: 5,
                rounding: RoundingMode::Down,
            })
        );
    }

    /// CR 107.1 + CR 608.2c: a leading group size N ≥ 2 divides the counted
    /// clause at the expression level and is declined at the reference level,
    /// which cannot express the grouping.
    #[test]
    fn for_each_group_of_n_divides_at_the_expression_level_and_declines_as_a_ref() {
        let previous_effect_amount = QuantityRef::PreviousEffectAmount {
            channel: crate::types::ability::DamageChannel::Total,
            aggregate: AggregateFunction::Sum,
        };
        assert_eq!(
            parse_for_each_clause("five counters removed this way"),
            None
        );
        assert_eq!(
            parse_for_each_clause_expr("five counters removed this way"),
            Some(QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref {
                    qty: previous_effect_amount.clone(),
                }),
                divisor: 5,
                rounding: RoundingMode::Down,
            })
        );
        assert_eq!(
            parse_for_each_grouped_clause_expr("five counters removed this way"),
            parse_for_each_clause_expr("five counters removed this way")
        );

        let creatures = parse_for_each_clause("creatures you control")
            .expect("reach: the counted clause parses on its own");
        assert_eq!(parse_for_each_clause("two creatures you control"), None);
        assert_eq!(
            parse_for_each_clause_expr("two creatures you control"),
            Some(QuantityExpr::DivideRounded {
                inner: Box::new(QuantityExpr::Ref { qty: creatures }),
                divisor: 2,
                rounding: RoundingMode::Down,
            })
        );

        // "the number of five counters removed this way" is not a grouping
        // construct: it declines (no reference at all) rather than reading the
        // bare count or another "the number of …" count.
        assert_eq!(
            parse_quantity_ref("the number of five counters removed this way"),
            None
        );
        assert_eq!(
            parse_quantity_ref("the number of counters removed this way"),
            Some(previous_effect_amount)
        );

        // N = 1 and non-numeral leads are unchanged; "two-headed" is not a group.
        assert_eq!(
            parse_for_each_clause_expr("creature you control"),
            parse_for_each_clause("creature you control").map(|qty| QuantityExpr::Ref { qty })
        );
        assert!(nom_quantity::parse_for_each_group_size("two-headed giant").is_err());
        assert!(nom_quantity::parse_for_each_group_size("one creature").is_err());
        assert!(nom_quantity::parse_for_each_group_size("a creature").is_err());
        assert_eq!(
            nom_quantity::parse_for_each_group_size("12 cards").ok(),
            Some(("cards", 12))
        );
    }

    #[test]
    fn quantity_ref_number_of_counters_removed_this_way_is_previous_effect_amount() {
        let qty = parse_quantity_ref("the number of study counters removed this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PreviousEffectAmount {
                channel: crate::types::ability::DamageChannel::Total,
                aggregate: AggregateFunction::Sum,
            }
        );
    }

    #[test]
    fn for_each_opponent_dealt_combat_damage_is_player_count() {
        for phrase in [
            "opponent that was dealt combat damage this turn",
            "opponent who was dealt combat damage this turn",
            "opponents that were dealt combat damage this turn",
            "opponents who were dealt combat damage",
        ] {
            assert_eq!(
                parse_for_each_clause(phrase),
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::CombatOnly,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }),
                "phrase {phrase:?} must consume as OpponentDealtDamage{{CombatOnly}}"
            );
        }
    }

    #[test]
    fn for_each_opponent_dealt_any_damage_is_player_count_any() {
        // CR 120.2a/120.2b: bare "damage" (no combat/noncombat qualifier) →
        // DamageKindFilter::Any. Furious Spinesplitter, You've Been Caught
        // Stealing. Positive reach-guard: the phrase resolves to a PlayerCount
        // over the OpponentDealtDamage filter (not None / a Fixed fall-through).
        for phrase in [
            "opponent that was dealt damage this turn",
            "opponent who was dealt damage this turn",
            "opponents who were dealt damage",
        ] {
            assert_eq!(
                parse_for_each_clause(phrase),
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::Any,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }),
                "phrase {phrase:?} must consume as OpponentDealtDamage{{Any}}"
            );
        }
    }

    #[test]
    fn for_each_opponent_dealt_noncombat_damage_is_player_count_noncombat() {
        // CR 120.2b: "noncombat damage" qualifier → DamageKindFilter::NoncombatOnly.
        for phrase in [
            "opponent that was dealt noncombat damage this turn",
            "opponents who were dealt noncombat damage",
        ] {
            assert_eq!(
                parse_for_each_clause(phrase),
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::NoncombatOnly,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }),
                "phrase {phrase:?} must consume as OpponentDealtDamage{{NoncombatOnly}}"
            );
        }
    }

    /// CR 508.6: "the number of opponents you attacked [this turn]" (Militant
    /// Angel) routes to `PlayerCount { OpponentAttacked { You, ThisTurn } }`.
    /// The trailing " this turn" is optional (durations may be stripped
    /// upstream), and the singular "opponent" form hits the same arm.
    #[test]
    fn quantity_ref_opponents_you_attacked_is_player_count() {
        for phrase in [
            "the number of opponents you attacked this turn",
            "the number of opponents you attacked",
            "the number of opponent you attacked this turn",
        ] {
            assert_eq!(
                parse_quantity_ref(phrase),
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentAttacked {
                        subject: AttackSubject::You,
                        scope: CombatHistoryScope::ThisTurn,
                    },
                }),
                "phrase {phrase:?} must route to OpponentAttacked {{ You, ThisTurn }}"
            );
        }
    }

    /// CR 508.6: the for-each clause form ("opponent you attacked this turn")
    /// reaches the same `PlayerCount { OpponentAttacked { You, ThisTurn } }`.
    #[test]
    fn for_each_opponent_you_attacked_is_player_count() {
        assert_eq!(
            parse_for_each_clause("opponent you attacked this turn"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::OpponentAttacked {
                    subject: AttackSubject::You,
                    scope: CombatHistoryScope::ThisTurn,
                },
            }),
        );
    }

    /// Collision guard: "creature you attacked WITH this turn" (the source-
    /// referential attacked-with form) must stay `QuantityRef::AttackedThisTurn { filter: None }`
    /// — the " with" subject distinguishes it from the player-population
    /// "opponents you attacked" phrase.
    #[test]
    fn creature_you_attacked_with_this_turn_stays_attacked_this_turn() {
        let qty = parse_for_each_clause("creature you attacked with this turn").unwrap();
        assert_eq!(
            qty,
            QuantityRef::AttackedThisTurn {
                scope: CountScope::Controller,
                filter: None,
            }
        );
    }

    #[test]
    fn for_each_creature_attacking_you_counts_attacking_controller() {
        let qty = parse_for_each_clause("creature attacking you").unwrap();
        assert_eq!(
            qty,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::creature().properties(vec![
                    FilterProp::Attacking {
                        scope: Default::default(),
                        defender: Some(ControllerRef::You)
                    }
                ])),
            },
        );
    }

    #[test]
    fn for_each_creature_you_attacked_with_this_turn_counts_attacking_creatures() {
        let qty = parse_for_each_clause("creature you attacked with this turn").unwrap();
        assert_eq!(
            qty,
            QuantityRef::AttackedThisTurn {
                scope: CountScope::Controller,
                filter: None,
            }
        );
    }

    #[test]
    fn for_each_creature_on_the_battlefield_counts_battlefield_creatures() {
        let qty = parse_for_each_clause("creature on the battlefield").unwrap();
        assert_eq!(
            qty,
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter::creature()),
            },
        );
    }

    #[test]
    fn quantity_ref_counters_on_target() {
        let qty = parse_quantity_ref("+1/+1 counters on that creature").unwrap();
        assert!(
            matches!(qty, QuantityRef::CountersOn { scope: ObjectScope::Target, counter_type: Some(ref counter_type) } if *counter_type == CounterType::Plus1Plus1),
            "counters on that creature should produce CountersOnTarget"
        );
    }

    #[test]
    fn quantity_ref_singular_counter_on_target() {
        let qty = parse_quantity_ref("charge counter on that permanent").unwrap();
        assert!(
            matches!(qty, QuantityRef::CountersOn { scope: ObjectScope::Target, counter_type: Some(ref counter_type) } if *counter_type == CounterType::Generic("charge".to_string())),
            "singular counter on that permanent should produce CountersOnTarget"
        );
    }

    #[test]
    fn quantity_ref_counters_on_objects() {
        let qty = parse_quantity_ref("the number of +1/+1 counters on lands you control").unwrap();
        match qty {
            QuantityRef::CountersOnObjects {
                counter_type,
                filter,
            } => {
                assert_eq!(counter_type, Some(CounterType::Plus1Plus1));
                assert!(
                    !matches!(filter, TargetFilter::Any),
                    "expected a concrete land filter, got {filter:?}"
                );
            }
            other => panic!("Expected CountersOnObjects, got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_object_count() {
        let qty = parse_quantity_ref("the number of creatures you control").unwrap();
        assert!(
            matches!(qty, QuantityRef::ObjectCount { .. }),
            "Expected ObjectCount, got {qty:?}"
        );
    }

    /// A2: CR 301.5a + CR 303.4. "the number of <type> attached to <source>" routes
    /// through the shared for-each referent combinator to a typed ObjectCount with
    /// `AttachedToSource` (Whiplash's "where X is the number of Equipment attached
    /// to him"). Fail-before: `QuantityRef::Variable("the number of equipment
    /// attached to him")` (string fallback), which is explicitly asserted-against.
    #[test]
    fn parse_quantity_ref_number_of_equipment_attached_to_source_pronoun() {
        let qty = parse_quantity_ref("the number of equipment attached to him")
            .expect("expected Some(ObjectCount)");
        assert!(
            !matches!(qty, QuantityRef::Variable { .. }),
            "must not fall back to Variable, got {qty:?}"
        );
        match qty {
            QuantityRef::ObjectCount {
                filter:
                    TargetFilter::Typed(TypedFilter {
                        type_filters,
                        controller,
                        properties,
                    }),
            } => {
                assert_eq!(controller, None);
                assert_eq!(
                    properties,
                    vec![FilterProp::AttachedTo {
                        to: crate::types::ability::AttachmentReferent::Source
                    }]
                );
                assert_eq!(type_filters, vec![TypeFilter::Subtype("Equipment".into())]);
            }
            other => panic!("expected ObjectCount{{AttachedToSource}}, got {other:?}"),
        }
    }

    /// A2 NEG (multi-authority): the recipient pronoun "it" must stay
    /// `AttachedToRecipient`, NOT collapse to the source authority.
    #[test]
    fn parse_quantity_ref_number_of_auras_attached_to_recipient_preserved() {
        let qty = parse_quantity_ref("the number of auras attached to it")
            .expect("expected Some(ObjectCount)");
        match qty {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter { properties, .. }),
            } => {
                assert_eq!(
                    properties,
                    vec![FilterProp::AttachedTo {
                        to: crate::types::ability::AttachmentReferent::Recipient
                    }]
                );
            }
            other => panic!("expected recipient ObjectCount, got {other:?}"),
        }
    }

    /// A2 REGRESSION: the new for-each arm requires a full consume, so a generic
    /// "the number of creatures you control" still falls through to the existing
    /// type-phrase ObjectCount path (no shadowing).
    #[test]
    fn parse_quantity_ref_number_of_creatures_you_control_not_shadowed() {
        let qty = parse_quantity_ref("the number of creatures you control")
            .expect("expected Some(ObjectCount)");
        match qty {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(TypedFilter { properties, .. }),
            } => {
                assert!(
                    !properties.contains(&FilterProp::AttachedTo {
                        to: crate::types::ability::AttachmentReferent::Source
                    }) && !properties.contains(&FilterProp::AttachedTo {
                        to: crate::types::ability::AttachmentReferent::Recipient
                    }),
                    "generic ObjectCount must not gain an attachment prop, got {properties:?}"
                );
            }
            other => panic!("expected generic ObjectCount, got {other:?}"),
        }
    }

    // A1: "the number of opponents who control <filter>" → PlayerCount over the
    // opponents satisfying the shared "who controls …" control predicate.
    #[test]
    fn parse_quantity_ref_opponents_who_control_artifact() {
        let qty = parse_quantity_ref("the number of opponents who control an artifact").unwrap();
        match qty {
            // "who control an artifact" ≡ count >= 1 (old `Controls`).
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::ControlsCount {
                        relation: PlayerRelation::Opponent,
                        filter: TargetFilter::Typed(typed),
                        comparator: Comparator::GE,
                        count,
                    },
            } => {
                assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
                assert_eq!(typed.type_filters, vec![TypeFilter::Artifact]);
            }
            other => panic!("Expected PlayerCount{{ControlsCount(artifact)}}, got {other:?}"),
        }
    }

    // A1 (summon: yojimbo): the controlled-permanent filter carries the
    // power/toughness comparison parsed by the shared type-phrase combinator.
    #[test]
    fn parse_quantity_ref_opponents_who_control_creature_power4() {
        use crate::types::ability::{PtStat, PtValueScope};
        let qty = parse_quantity_ref(
            "the number of opponents who control a creature with power 4 or greater",
        )
        .unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::ControlsCount {
                        relation: PlayerRelation::Opponent,
                        filter: TargetFilter::Typed(typed),
                        comparator: Comparator::GE,
                        count,
                    },
            } => {
                assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
                assert_eq!(typed.type_filters, vec![TypeFilter::Creature]);
                assert!(
                    typed.properties.contains(&FilterProp::PtComparison {
                        stat: PtStat::Power,
                        scope: PtValueScope::Current,
                        comparator: Comparator::GE,
                        value: QuantityExpr::Fixed { value: 4 },
                    }),
                    "Expected power>=4 PtComparison, got {:?}",
                    typed.properties
                );
            }
            other => {
                panic!("Expected PlayerCount{{ControlsCount(creature+pt)}}, got {other:?}")
            }
        }
    }

    /// CR 107.4a + CR 202.1: graveyard-scope Chroma CDA — Umbra Stalker's "the
    /// number of black mana symbols in the mana costs of cards in your
    /// graveyard" routes through `parse_cda_quantity` as a `Sum` over the
    /// per-card `ManaSymbolCount` of cards in your graveyard (the zone-general
    /// `Aggregate` building block), not a graveyard-specific `QuantityRef` leaf.
    #[test]
    fn parse_cda_quantity_graveyard_chroma() {
        use crate::types::ability::{
            AggregateFunction, ControllerRef, FilterProp, ObjectProperty, TargetFilter, TypedFilter,
        };
        use crate::types::zones::Zone;
        let expr = parse_cda_quantity(
            "the number of black mana symbols in the mana costs of cards in your graveyard",
        )
        .expect("should parse graveyard chroma");
        assert_eq!(
            expr,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(
                    crate::types::ability::PropertyAggregate::new(
                        AggregateFunction::Sum,
                        ObjectProperty::ManaSymbolCount(ManaColor::Black),
                        crate::types::ability::CardTypeSetSource::Objects {
                            filter: TargetFilter::Typed(TypedFilter::card().properties(vec![
                                FilterProp::Owned {
                                    controller: ControllerRef::You,
                                },
                                FilterProp::InZone {
                                    zone: Zone::Graveyard,
                                },
                            ]))
                        }
                    )
                    .expect("statically valid property aggregate")
                ),
            }
        );
    }

    /// The whole-phrase reading: one `ZoneCardCount` over the opponents' graveyards.
    fn opponents_graveyard_zone_count() -> QuantityExpr {
        QuantityExpr::Ref {
            qty: QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![],
                scope: CountScope::Opponents,
                filter: None,
            },
        }
    }

    /// CR 604.3 + CR 208.2a + CR 404.1 + CR 102.2/102.3: preservation and reach
    /// guard for the whole-phrase reading. Passes before and after the
    /// substring fallback arm is removed.
    #[test]
    fn parse_cda_quantity_opponents_graveyards_whole_phrase_reads_zone_count() {
        for phrase in [
            "the number of cards in your opponents' graveyards",
            "the number of cards in opponents' graveyards",
            "the number of cards in your opponents' graveyards.",
            "cards in your opponents' graveyards",
        ] {
            assert_eq!(
                parse_cda_quantity(phrase),
                Some(opponents_graveyard_zone_count()),
                "{phrase}"
            );
        }
    }

    /// CR 205.4a + CR 604.3: the supertype qualifier stays in the CDA's
    /// per-card filter, while the unqualified count keeps its existing shape.
    #[test]
    fn parse_cda_quantity_opponents_graveyards_nonbasic_land_qualifier() {
        assert_eq!(
            parse_cda_quantity("the number of nonbasic land cards in your opponents' graveyards"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: vec![],
                    scope: CountScope::Opponents,
                    filter: Some(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Land],
                        controller: None,
                        properties: vec![FilterProp::NotSupertype {
                            value: crate::types::card_type::Supertype::Basic,
                        }],
                    })),
                },
            })
        );
        assert_eq!(
            parse_cda_quantity("the number of cards in your opponents' graveyards"),
            Some(opponents_graveyard_zone_count())
        );
    }

    /// SHAPE: singular and plural qualified counts preserve their zone and scope.
    #[test]
    fn parse_supertype_qualified_zone_card_counts() {
        let zone_count = |zone, scope, type_filter, property| {
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone,
                    card_types: vec![],
                    scope,
                    filter: Some(TargetFilter::Typed(TypedFilter {
                        type_filters: vec![type_filter],
                        controller: None,
                        properties: vec![property],
                    })),
                },
            })
        };
        let legendary = FilterProp::HasSupertype {
            value: crate::types::card_type::Supertype::Legendary,
        };
        let nonbasic = FilterProp::NotSupertype {
            value: crate::types::card_type::Supertype::Basic,
        };

        for (phrase, parse, expected) in [
            (
                "the number of legendary creature cards in your graveyard",
                parse_cda_quantity as fn(&str) -> Option<QuantityExpr>,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Controller,
                    TypeFilter::Creature,
                    legendary.clone(),
                ),
            ),
            (
                "the number of nonbasic land cards in all graveyards",
                parse_cda_quantity,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::All,
                    TypeFilter::Land,
                    nonbasic.clone(),
                ),
            ),
            (
                "the number of legendary creature cards in exile",
                parse_cda_quantity,
                zone_count(
                    ZoneRef::Exile,
                    CountScope::All,
                    TypeFilter::Creature,
                    legendary.clone(),
                ),
            ),
            (
                "legendary creature cards in your graveyard",
                parse_for_each_clause_expr,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Controller,
                    TypeFilter::Creature,
                    legendary.clone(),
                ),
            ),
            (
                "the number of nonbasic tapped land cards in your opponents' graveyards",
                parse_cda_quantity,
                None,
            ),
            (
                "the number of nonbasic land cards in your opponents' graveyards",
                parse_cda_quantity,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Opponents,
                    TypeFilter::Land,
                    nonbasic.clone(),
                ),
            ),
            (
                "the number of legendary creature card in your graveyard",
                parse_cda_quantity,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Controller,
                    TypeFilter::Creature,
                    legendary.clone(),
                ),
            ),
            (
                "legendary creature card in your graveyard",
                parse_for_each_clause_expr,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Controller,
                    TypeFilter::Creature,
                    legendary,
                ),
            ),
            (
                "the number of nonbasic land card in your opponents' graveyards",
                parse_cda_quantity,
                zone_count(
                    ZoneRef::Graveyard,
                    CountScope::Opponents,
                    TypeFilter::Land,
                    nonbasic,
                ),
            ),
            (
                "the number of nonbasic tapped land card in your opponents' graveyards",
                parse_cda_quantity,
                None,
            ),
            (
                "the number of legendary creature cardboard in your graveyard",
                parse_cda_quantity,
                None,
            ),
        ] {
            assert_eq!(parse(phrase), expected, "{phrase}");
        }
    }

    /// CR 614.1c + CR 122.6: an enters-with amount the parser cannot read must
    /// fail closed. The shared nom grammar requires full consumption, so an
    /// extremum head or a trailing relative clause must decline the whole
    /// phrase rather than leave a truncated zone count.
    #[test]
    fn parse_cda_quantity_opponents_graveyards_extended_text_fails_closed() {
        // Positive reach guard: the unextended phrase is still read.
        assert_eq!(
            parse_cda_quantity("the number of cards in your opponents' graveyards"),
            Some(opponents_graveyard_zone_count())
        );
        for phrase in [
            "the greatest number of cards an opponent has drawn this turn among cards in your opponents' graveyards",
            "the greatest number of cards an opponent has drawn this turn among cards in opponents' graveyards",
        ] {
            assert_eq!(parse_cda_quantity(phrase), None, "{phrase}");
        }
        for preposition in ["in", "from"] {
            for apostrophe in ["'", "’"] {
                let phrase = format!(
                    "the number of cards {preposition} your opponents{apostrophe} graveyards that were put there from the battlefield this turn"
                );
                assert_eq!(parse_cda_quantity(&phrase), None, "{phrase}");
            }
        }
    }

    /// The arithmetic forms compose over the whole-phrase reading instead of
    /// being shadowed by a bare substring count.
    #[test]
    fn parse_cda_quantity_opponents_graveyards_composes_in_arithmetic() {
        assert_eq!(
            parse_cda_quantity("the number of cards in your opponents' graveyards plus 1"),
            Some(QuantityExpr::Offset {
                inner: Box::new(opponents_graveyard_zone_count()),
                offset: 1,
            })
        );
        assert_eq!(
            parse_cda_quantity(
                "the number of cards in your hand plus the number of cards in your opponents' graveyards",
            ),
            Some(QuantityExpr::Sum {
                exprs: vec![
                    QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::Controller,
                        },
                    },
                    opponents_graveyard_zone_count(),
                ],
            })
        );
    }

    /// CR 205.2a + CR 604.3: Nighthawk Scavenger's "1 plus the number of card
    /// types among cards in your opponents' graveyards" is the preserved
    /// sibling — the leading offset arm reads the distinct-card-type count
    /// directly and is unaffected by the whole-phrase arm.
    #[test]
    fn parse_cda_quantity_opponents_graveyards_card_types_among_reads_distinct_types() {
        assert_eq!(
            parse_cda_quantity(
                "1 plus the number of card types among cards in your opponents' graveyards",
            ),
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::DistinctCardTypes {
                        source: CardTypeSetSource::Zone {
                            zone: ZoneRef::Graveyard,
                            scope: CountScope::Opponents,
                        },
                    },
                }),
                offset: 1,
            })
        );
    }

    #[test]
    fn parse_cda_quantity_permanents_sacrificed_this_turn() {
        let expr = parse_cda_quantity("the number of permanents you've sacrificed this turn")
            .expect("should parse");
        assert_eq!(
            expr,
            QuantityExpr::Ref {
                qty: QuantityRef::SacrificedThisTurn {
                    player: PlayerScope::Controller,
                    filter: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Permanent],
                        ..Default::default()
                    }),
                }
            }
        );
    }

    #[test]
    fn parse_for_each_sacrificed_this_turn_permanents() {
        let qty = parse_for_each_clause("permanent you've sacrificed this turn")
            .expect("should parse for-each sacrificed-this-turn permanents");
        assert_eq!(
            qty,
            QuantityRef::SacrificedThisTurn {
                player: PlayerScope::Controller,
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Permanent],
                    ..Default::default()
                }),
            }
        );
    }

    #[test]
    fn parse_cda_quantity_sacrificed_this_turn_creatures() {
        let expr = parse_cda_quantity("the number of creatures you sacrificed this turn")
            .expect("should parse cda quantity sacrificed-this-turn creatures");
        assert_eq!(
            expr,
            QuantityExpr::Ref {
                qty: QuantityRef::SacrificedThisTurn {
                    player: PlayerScope::Controller,
                    filter: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }),
                }
            }
        );
    }

    #[test]
    fn parse_for_each_sacrificed_this_turn_no_contraction() {
        // "you sacrificed" without "'ve" contraction
        let qty = parse_for_each_clause("artifact you sacrificed this turn")
            .expect("should parse for-each sacrificed-this-turn without contraction");
        assert_eq!(
            qty,
            QuantityRef::SacrificedThisTurn {
                player: PlayerScope::Controller,
                filter: TargetFilter::Typed(TypedFilter {
                    type_filters: vec![TypeFilter::Artifact],
                    ..Default::default()
                }),
            }
        );
    }

    #[test]
    fn parse_sacrificed_this_turn_rejects_last_turn() {
        // "last turn" is not "this turn" — must not parse
        assert!(
            parse_cda_quantity("the number of creatures you sacrificed last turn").is_none(),
            "should not parse 'sacrificed last turn'"
        );
    }

    // A1 "one plus" path: the Offset arm wraps the inner PlayerCount unchanged
    // (no dedicated change to the offset path was needed).
    #[test]
    fn parse_cda_quantity_one_plus_opponents_who_control_artifact() {
        let expr =
            parse_cda_quantity("one plus the number of opponents who control an artifact").unwrap();
        match expr {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, 1);
                assert!(
                    matches!(
                        *inner,
                        QuantityExpr::Ref {
                            qty: QuantityRef::PlayerCount {
                                filter: PlayerFilter::ControlsCount {
                                    relation: PlayerRelation::Opponent,
                                    comparator: Comparator::GE,
                                    ..
                                },
                            },
                        }
                    ),
                    "Expected Offset over PlayerCount{{ControlsCount}}, got {inner:?}"
                );
            }
            other => panic!("Expected Offset{{+1}}, got {other:?}"),
        }
    }

    // A1 negative: with no object after "control", the shared core rejects the
    // everything-matching `TargetFilter::Any`, so we must NOT emit a
    // PlayerCount{ControlsCount} that would silently match all opponents.
    #[test]
    fn parse_quantity_ref_opponents_who_control_no_object_rejected() {
        let qty = parse_quantity_ref("the number of opponents who control");
        assert!(
            !matches!(
                qty,
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::ControlsCount { .. },
                })
            ),
            "Bare 'who control' with no object must not yield ControlsCount, got {qty:?}"
        );
    }

    // A1 comparative (Oreskos Explorer): "the number of players who control more
    // lands than you" → PlayerCount{ControlsCount{All, <bare land>, GT,
    // Ref(ObjectCount{<land>.controller(You)})}}. The "players" population word
    // sets relation All; the comparative branch sets GT against the controller's
    // own land count.
    #[test]
    fn parse_quantity_ref_players_who_control_more_lands_than_you() {
        use crate::types::ability::ControllerRef;
        let qty =
            parse_quantity_ref("the number of players who control more lands than you").unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::ControlsCount {
                        relation: PlayerRelation::All,
                        filter: TargetFilter::Typed(bare),
                        comparator: Comparator::GT,
                        count,
                    },
            } => {
                assert_eq!(bare.type_filters, vec![TypeFilter::Land]);
                assert_eq!(
                    bare.controller, None,
                    "carried ControlsCount filter must be controller-free"
                );
                match *count {
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::ObjectCount {
                                filter: TargetFilter::Typed(you_filter),
                            },
                    } => {
                        assert_eq!(you_filter.type_filters, vec![TypeFilter::Land]);
                        assert_eq!(
                            you_filter.controller,
                            Some(ControllerRef::You),
                            "comparative count must read the controller's own lands"
                        );
                    }
                    other => panic!("Expected Ref(ObjectCount) count, got {other:?}"),
                }
            }
            other => {
                panic!("Expected PlayerCount{{ControlsCount(more lands than you)}}, got {other:?}")
            }
        }
    }

    // A1 comparative (Heidegger, Shinra Executive): "the number of opponents who
    // control more creatures than you" → relation Opponent + GT against the
    // controller's own creature count.
    #[test]
    fn parse_quantity_ref_opponents_who_control_more_creatures_than_you() {
        use crate::types::ability::ControllerRef;
        let qty = parse_quantity_ref("the number of opponents who control more creatures than you")
            .unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::ControlsCount {
                        relation: PlayerRelation::Opponent,
                        filter: TargetFilter::Typed(bare),
                        comparator: Comparator::GT,
                        count,
                    },
            } => {
                assert_eq!(bare.type_filters, vec![TypeFilter::Creature]);
                assert_eq!(bare.controller, None);
                match *count {
                    QuantityExpr::Ref {
                        qty:
                            QuantityRef::ObjectCount {
                                filter: TargetFilter::Typed(you_filter),
                            },
                    } => {
                        assert_eq!(you_filter.type_filters, vec![TypeFilter::Creature]);
                        assert_eq!(you_filter.controller, Some(ControllerRef::You));
                    }
                    other => panic!("Expected Ref(ObjectCount) count, got {other:?}"),
                }
            }
            other => {
                panic!(
                    "Expected PlayerCount{{ControlsCount(more creatures than you)}}, got {other:?}"
                )
            }
        }
    }

    // A1 comparative (Priest of the Blessed Graf): "the number of opponents who
    // control more lands than you" → relation Opponent + GT against the
    // controller's own land count.
    #[test]
    fn parse_quantity_ref_opponents_who_control_more_lands_than_you() {
        let qty =
            parse_quantity_ref("the number of opponents who control more lands than you").unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::ControlsCount {
                        relation: PlayerRelation::Opponent,
                        comparator: Comparator::GT,
                        ..
                    },
            } => {}
            other => {
                panic!("Expected PlayerCount{{ControlsCount(opponents more lands)}}, got {other:?}")
            }
        }
    }

    // CR 122.1f: Glissa's Retriever — "the number of opponents who have three or
    // more poison counters" → PlayerCount{PlayerAttribute{Opponent,
    // PlayerCounter{Poison}, GE, Fixed(3)}}. The "N or more <kind> counters"
    // clause routes the poison kind through the shared player-counter-kind
    // grammar, so rad / experience / ticket parse for free.
    #[test]
    fn parse_quantity_ref_opponents_who_have_n_poison_counters() {
        use crate::types::player::PlayerCounterKind;
        let qty =
            parse_quantity_ref("the number of opponents who have three or more poison counters")
                .unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            } => {
                assert_eq!(
                    *attr,
                    QuantityRef::PlayerCounter {
                        kind: PlayerCounterKind::Poison,
                        scope: CountScope::ScopedPlayer,
                    }
                );
                assert_eq!(*value, QuantityExpr::Fixed { value: 3 });
            }
            other => panic!("Expected PlayerCount{{PlayerAttribute(poison)}}, got {other:?}"),
        }
    }

    // CR 122.1: the player-counter attribute clause covers the whole counter
    // class, not just Glissa's poison — rad / experience parse identically.
    #[test]
    fn parse_quantity_ref_opponents_who_have_n_counters_covers_class() {
        use crate::types::player::PlayerCounterKind;
        for (phrase, kind) in [
            ("rad", PlayerCounterKind::Rad),
            ("experience", PlayerCounterKind::Experience),
        ] {
            let text = format!("the number of opponents who have two or more {phrase} counters");
            match parse_quantity_ref(&text) {
                Some(QuantityRef::PlayerCount {
                    filter:
                        PlayerFilter::PlayerAttribute {
                            attr,
                            comparator: Comparator::GE,
                            value,
                            ..
                        },
                }) => {
                    assert_eq!(
                        *attr,
                        QuantityRef::PlayerCounter {
                            kind,
                            scope: CountScope::ScopedPlayer,
                        }
                    );
                    assert_eq!(*value, QuantityExpr::Fixed { value: 2 });
                }
                other => panic!("Expected PlayerAttribute({phrase}), got {other:?}"),
            }
        }
    }

    fn opponents_with_counters(kind: PlayerCounterKind, n: i32) -> QuantityRef {
        QuantityRef::PlayerCount {
            filter: PlayerFilter::PlayerAttribute {
                relation: PlayerRelation::Opponent,
                attr: Box::new(QuantityRef::PlayerCounter {
                    kind,
                    scope: CountScope::ScopedPlayer,
                }),
                comparator: Comparator::GE,
                value: Box::new(QuantityExpr::Fixed { value: n }),
            },
        }
    }

    // CR 122.1: the for-each population arm reads the player-counter
    // attribute in both "with" (Wurmquake) and "who has" (Geth's Summons)
    // wording, for every player-counter kind; a non-counter tail is not
    // swallowed.
    #[test]
    fn for_each_opponent_with_n_poison_counters_is_player_attribute_count() {
        let expected = opponents_with_counters(PlayerCounterKind::Poison, 3);
        assert_eq!(
            parse_for_each_clause("opponent with three or more poison counters"),
            Some(expected.clone())
        );
        assert_eq!(
            parse_for_each_clause("opponent who has three or more poison counters"),
            Some(expected)
        );
        // Synthetic: no printed card says "for each opponent with N or more rad
        // counters"; the nearest printed clause is Wurmquake's poison count. The
        // kind comes from the shared player-counter grammar, not a poison literal.
        assert_eq!(
            parse_for_each_clause("opponent with two or more rad counters"),
            Some(opponents_with_counters(PlayerCounterKind::Rad, 2))
        );
        // Synthetic negative: no printed card counts opponents "with N or more
        // cards in library"; the nearest printed clause is Wurmquake's poison count.
        assert_eq!(
            parse_for_each_clause("opponent with three or more cards in library"),
            None
        );
    }

    // CR 122.1: the "with" wording cascades into the "the number of …"
    // population predicate for every player-counter kind. Synthetic text: no
    // printed card counts opponents "with N or more rad counters"; the nearest
    // printed cards are Wurmquake ("with") and Glissa's Retriever ("the number
    // of opponents who have three or more poison counters").
    #[test]
    fn parse_quantity_ref_opponents_with_n_rad_counters() {
        match parse_quantity_ref("the number of opponents with two or more rad counters") {
            Some(QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            }) => {
                assert_eq!(
                    *attr,
                    QuantityRef::PlayerCounter {
                        kind: PlayerCounterKind::Rad,
                        scope: CountScope::ScopedPlayer,
                    }
                );
                assert_eq!(*value, QuantityExpr::Fixed { value: 2 });
            }
            other => panic!("Expected PlayerAttribute(rad), got {other:?}"),
        }
    }

    // CR 402.1: Wolfcaller's Howl — "the number of your opponents with four or
    // more cards in hand" → PlayerCount{PlayerAttribute{Opponent, HandSize, GE,
    // Fixed(4)}}. The optional leading "your " possessive is stripped before the
    // population word.
    #[test]
    fn parse_quantity_ref_your_opponents_with_n_cards_in_hand() {
        let qty =
            parse_quantity_ref("the number of your opponents with four or more cards in hand")
                .unwrap();
        match qty {
            QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            } => {
                assert_eq!(
                    *attr,
                    QuantityRef::HandSize {
                        player: PlayerScope::ScopedPlayer,
                    }
                );
                assert_eq!(*value, QuantityExpr::Fixed { value: 4 });
            }
            other => panic!("Expected PlayerCount{{PlayerAttribute(hand)}}, got {other:?}"),
        }
    }

    // The "your " possessive is optional — bare "opponents with N or more cards
    // in hand" parses to the same shape.
    #[test]
    fn parse_quantity_ref_opponents_with_n_cards_in_hand_no_possessive() {
        match parse_quantity_ref("the number of opponents with two or more cards in hand") {
            Some(QuantityRef::PlayerCount {
                filter:
                    PlayerFilter::PlayerAttribute {
                        relation: PlayerRelation::Opponent,
                        attr,
                        comparator: Comparator::GE,
                        value,
                    },
            }) => {
                assert_eq!(
                    *attr,
                    QuantityRef::HandSize {
                        player: PlayerScope::ScopedPlayer,
                    }
                );
                assert_eq!(*value, QuantityExpr::Fixed { value: 2 });
            }
            other => panic!("Expected PlayerAttribute(hand, no possessive), got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_that_creature_card_toughness() {
        assert_eq!(
            parse_quantity_ref("that creature card's toughness"),
            Some(QuantityRef::Toughness {
                scope: ObjectScope::Target
            })
        );
    }

    #[test]
    fn cda_quantity_uses_relative_player_scope_for_they_control() {
        let mut ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            ..Default::default()
        };
        let qty = parse_cda_quantity_with_context("the number of artifacts they control", &mut ctx)
            .unwrap();

        match qty {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ObjectCount {
                        filter:
                            TargetFilter::Typed(TypedFilter {
                                controller:
                                    Some(ControllerRef::DefendingPlayer {
                                        reading: AttackRelationReading::Current,
                                    }),
                                type_filters,
                                ..
                            }),
                    },
            } => assert_eq!(type_filters, vec![TypeFilter::Artifact]),
            other => panic!("Expected defending-player artifact count, got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_subtype_count() {
        let qty = parse_quantity_ref("the number of Allies you control").unwrap();
        assert!(
            matches!(qty, QuantityRef::ObjectCount { .. }),
            "Expected ObjectCount, got {qty:?}"
        );
    }

    #[test]
    fn parse_quantity_ref_devotion_single() {
        let qty = parse_quantity_ref("your devotion to black").unwrap();
        match qty {
            QuantityRef::Devotion { colors } => {
                assert_eq!(colors, DevotionColors::Fixed(vec![ManaColor::Black]));
            }
            other => panic!("Expected Devotion, got {other:?}"),
        }
    }

    #[test]
    fn parse_quantity_ref_devotion_chosen_color() {
        let qty = parse_quantity_ref("your devotion to that color").unwrap();
        assert_eq!(
            qty,
            QuantityRef::Devotion {
                colors: DevotionColors::ChosenColor
            }
        );
    }

    #[test]
    fn parse_quantity_ref_devotion_multi() {
        let qty = parse_quantity_ref("your devotion to black and red").unwrap();
        match qty {
            QuantityRef::Devotion { colors } => {
                let DevotionColors::Fixed(colors) = colors else {
                    panic!("expected fixed devotion colors");
                };
                assert_eq!(colors.len(), 2);
                assert!(colors.contains(&ManaColor::Black));
                assert!(colors.contains(&ManaColor::Red));
            }
            other => panic!("Expected Devotion, got {other:?}"),
        }
    }

    #[test]
    fn cda_quantity_self_power() {
        let qty = parse_cda_quantity("~'s power").unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: crate::types::ability::ObjectScope::Source,
                    ..
                }
            }
        ));
    }

    #[test]
    fn cda_quantity_self_toughness() {
        let qty = parse_cda_quantity("this creature's toughness").unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: crate::types::ability::ObjectScope::Source
                }
            }
        ));
    }

    #[test]
    fn cda_quantity_opponents() {
        let qty = parse_cda_quantity("the number of opponents you have").unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::Opponent
                }
            }
        ));
    }

    /// CR 120.1 + CR 510.1: Tymna the Weaver — "the number of opponents that
    /// were dealt combat damage this turn" must route to the dedicated
    /// `PlayerCount { OpponentDealtDamage }` and NOT fall through into
    /// the generic type-phrase fallback that produces an empty `ObjectCount`
    /// (the latter matched every battlefield object and drained the deck).
    #[test]
    fn cda_quantity_opponents_dealt_combat_damage() {
        let qty =
            parse_cda_quantity("the number of opponents that were dealt combat damage this turn")
                .unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::CombatOnly,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }
            }
        );
    }

    /// Symmetric singular form ("opponent that was dealt combat damage this
    /// turn") must hit the same `PlayerFilter::OpponentDealtDamage` arm.
    #[test]
    fn cda_quantity_opponent_singular_dealt_combat_damage() {
        let qty =
            parse_cda_quantity("the number of opponent that was dealt combat damage this turn")
                .unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::CombatOnly,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }
            }
        );
    }

    /// CR 120.1 + CR 510.1: Upstream `strip_trailing_duration` removes the
    /// "this turn" suffix before the draw-count parser path reaches
    /// `parse_quantity_ref`. The phrase must still resolve to
    /// `PlayerFilter::OpponentDealtDamage` without the suffix —
    /// otherwise cards like Moonshae Pixie ("draw cards equal to the number
    /// of opponents who were dealt combat damage this turn") regress to
    /// `Effect::Unimplemented`. The "this turn" tail is informational at
    /// this layer: `PlayerCount{OpponentDealtDamage}` already queries
    /// `state.damage_dealt_this_turn`.
    #[test]
    fn cda_quantity_opponents_dealt_combat_damage_strip_suffix() {
        for phrase in [
            "the number of opponents who were dealt combat damage",
            "the number of opponents that were dealt combat damage",
            "the number of opponent who was dealt combat damage",
            "the number of opponent that was dealt combat damage",
        ] {
            let qty = parse_cda_quantity(phrase)
                .unwrap_or_else(|| panic!("phrase {phrase:?} must parse to PlayerCount"));
            assert_eq!(
                qty,
                QuantityExpr::Ref {
                    qty: QuantityRef::PlayerCount {
                        filter: PlayerFilter::OpponentDealtDamage {
                            window: crate::types::ability::HistoryWindow::ThisTurn,
                            kind: DamageKindFilter::CombatOnly,
                            source: None,
                            min_sources: 1,
                            // Opponent grammar — keep `Opponent`.
                            relation: PlayerRelation::Opponent,
                        },
                    }
                },
                "phrase {phrase:?} must route to OpponentDealtDamage",
            );
        }
    }

    /// CR 120.9 + CR 608.2i: Estinien Varlineau — "the number of your opponents
    /// who were dealt combat damage by ~ or a Dragon this turn" must parse the
    /// `by <source>` restriction into `Some(Or[SelfRef, Typed{Dragon}])`. The
    /// `your ` possessive head and the trailing ` this turn` duration are both
    /// consumed by combinators; the source phrase folds via `parse_target` +
    /// `merge_or_filters`. Previously this produced a bare `Variable("...")`
    /// that resolved to 0 at runtime.
    #[test]
    fn opponent_dealt_combat_damage_by_self_or_dragon() {
        let qty = parse_quantity_ref(
            "the number of your opponents who were dealt combat damage by ~ or a Dragon this turn",
        )
        .expect("must parse to PlayerCount");
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::OpponentDealtDamage {
                    window: crate::types::ability::HistoryWindow::ThisTurn,
                    kind: DamageKindFilter::CombatOnly,
                    source: Some(Box::new(TargetFilter::Or {
                        filters: vec![
                            TargetFilter::SelfRef,
                            TargetFilter::Typed(
                                TypedFilter::default().subtype("Dragon".to_string())
                            ),
                        ],
                    })),

                    min_sources: 1,
                    // Opponent grammar — keep `Opponent`.
                    relation: PlayerRelation::Opponent,
                },
            }
        );
    }

    /// CR 120.9 + CR 608.2i: a single-source `by ~` restriction parses to
    /// `Some(SelfRef)` — the source filter is the ability source alone.
    #[test]
    fn opponent_dealt_combat_damage_by_self_only() {
        let qty = parse_quantity_ref(
            "the number of opponents who were dealt combat damage by ~ this turn",
        )
        .expect("must parse to PlayerCount");
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::OpponentDealtDamage {
                    window: crate::types::ability::HistoryWindow::ThisTurn,
                    kind: DamageKindFilter::CombatOnly,
                    source: Some(Box::new(TargetFilter::SelfRef)),

                    min_sources: 1,
                    // Opponent grammar — keep `Opponent`.
                    relation: PlayerRelation::Opponent,
                },
            }
        );
    }

    /// CR 120.1 + CR 510.1: the unfiltered class (Tymna the Weaver, Moonshae
    /// Pixie) — no `by <source>` clause — must still parse to `source: None`,
    /// including with the optional `your ` possessive head.
    #[test]
    fn opponent_dealt_combat_damage_unfiltered_is_none() {
        for phrase in [
            "the number of opponents who were dealt combat damage this turn",
            "the number of your opponents who were dealt combat damage this turn",
            "the number of opponents that were dealt combat damage",
        ] {
            assert_eq!(
                parse_quantity_ref(phrase),
                Some(QuantityRef::PlayerCount {
                    filter: PlayerFilter::OpponentDealtDamage {
                        window: crate::types::ability::HistoryWindow::ThisTurn,
                        kind: DamageKindFilter::CombatOnly,
                        source: None,
                        min_sources: 1,
                        // Opponent grammar — keep `Opponent`.
                        relation: PlayerRelation::Opponent,
                    },
                }),
                "phrase {phrase:?} must parse to unfiltered OpponentDealtDamage"
            );
        }
    }

    /// CR 109.1: Defense-in-depth — when `parse_type_phrase_folding` returns an
    /// empty-shaped `Typed` filter (no type words, no controller, no
    /// properties), `parse_quantity_ref` must decline rather than emit an
    /// `ObjectCount` that would match every battlefield permanent.
    ///
    /// The exact text exercised here ("opponents that were dealt combat
    /// damage this turn", without the `the number of` prefix) is the
    /// substring that flows into `parse_type_phrase_folding` for Tymna's body. If
    /// `parse_quantity_ref` is ever called on it directly (e.g. by a future
    /// quantity context that didn't bind the `PlayerCount` arm), the
    /// empty-Typed guard ensures it declines rather than returning an
    /// `ObjectCount` against an empty filter.
    #[test]
    fn parse_quantity_ref_empty_typed_filter_falls_through() {
        // Strip "the number of " then exercise the empty-Typed guard via a
        // remainder that produces a Typed filter with no type predicates.
        let result = parse_quantity_ref("the number of  ");
        assert!(
            !matches!(
                result,
                Some(QuantityRef::ObjectCount {
                    filter: TargetFilter::Typed(ref typed),
                }) if typed.type_filters.is_empty()
                    && typed.controller.is_none()
                    && typed.properties.is_empty(),
            ),
            "empty Typed filter must not produce ObjectCount, got {:?}",
            result
        );
    }

    #[test]
    fn cda_quantity_total_cards_in_all_players_hands() {
        let qty = parse_cda_quantity("the total number of cards in all players' hands").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: PlayerScope::AllPlayers {
                        aggregate: AggregateFunction::Sum,
                        exclude: None,
                    },
                },
            }
        );
    }

    #[test]
    fn cda_quantity_counters_on_self() {
        let qty = parse_cda_quantity("the number of +1/+1 counters on ~").unwrap();
        match qty {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::CountersOn {
                        scope: ObjectScope::Source,
                        counter_type: Some(counter_type),
                    },
            } => assert_eq!(counter_type, CounterType::Plus1Plus1),
            other => panic!("Expected CountersOn{{Source, P1P1}}, got {other:?}"),
        }
    }

    #[test]
    fn cda_quantity_counters_on_objects() {
        let qty = parse_cda_quantity("the number of +1/+1 counters on lands you control").unwrap();
        match qty {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::CountersOnObjects {
                        counter_type,
                        filter,
                    },
            } => {
                assert_eq!(counter_type, Some(CounterType::Plus1Plus1));
                assert!(
                    !matches!(filter, TargetFilter::Any),
                    "expected a concrete land filter, got {filter:?}"
                );
            }
            other => panic!("Expected CountersOnObjects, got {other:?}"),
        }
    }

    #[test]
    fn cda_quantity_greatest_power() {
        let qty = parse_cda_quantity("the greatest power among creatures you control").unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Power
        ));
    }

    #[test]
    fn cda_quantity_greatest_toughness() {
        let qty = parse_cda_quantity("the greatest toughness among creatures you control").unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Toughness
        ));
    }

    #[test]
    fn cda_quantity_greatest_mana_value() {
        let qty =
            parse_cda_quantity("the greatest mana value among creatures you control").unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::ManaValue
        ));
    }

    #[test]
    fn cda_quantity_greatest_mana_value_in_exile() {
        let qty = parse_cda_quantity("the greatest mana value among cards in exile").unwrap();
        match &qty {
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } if aggregate.function() == AggregateFunction::Max
                && aggregate.property() == ObjectProperty::ManaValue =>
            {
                let CardTypeSetSource::Objects { filter } = aggregate.source() else {
                    panic!("expected object population, got {:?}", aggregate.source());
                };
                // Filter should contain InZone(Exile), not be Any
                assert!(
                    !matches!(filter, TargetFilter::Any),
                    "expected non-Any filter for 'cards in exile', got {filter:?}"
                );
            }
            other => panic!("Expected Aggregate(Max, ManaValue), got {other:?}"),
        }
    }

    #[test]
    fn cda_quantity_total_power() {
        let qty = parse_cda_quantity("the total power of creatures you control").unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Sum,
            ObjectProperty::Power
        ));
    }

    #[test]
    fn cda_quantity_total_mana_value_of_those_exiled_cards_is_tracked_set_aggregate() {
        // CR 608.2c + CR 202.3: the plural anaphor "those exiled cards" aggregates
        // over the most recent chain tracked set (the set the preceding effect
        // published), NOT over live battlefield/exile objects via a type filter.
        // Drives Ensnared by the Mara's "deals damage equal to the total mana
        // value of those exiled cards".
        let qty = parse_cda_quantity("the total mana value of those exiled cards").unwrap();
        let is_chain_mana_sum = |expr: &QuantityExpr| {
            let QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } = expr
            else {
                return false;
            };
            aggregate.function() == AggregateFunction::Sum
                && aggregate.property() == ObjectProperty::ManaValue
                && matches!(
                    aggregate.source(),
                    CardTypeSetSource::TrackedSet {
                        set: TrackedAnaphorSource::ChainSet,
                        caused_by: None,
                        filter: None
                    }
                )
        };
        assert!(is_chain_mana_sum(&qty), "unexpected quantity: {qty:?}");

        // The "the exiled cards" anaphor variant maps to the same set.
        let qty2 = parse_cda_quantity("the total mana value of the exiled cards").unwrap();
        assert!(is_chain_mana_sum(&qty2), "unexpected quantity: {qty2:?}");
    }

    #[test]
    fn cda_quantity_total_power_of_those_creatures_is_triggering_batch_aggregate() {
        // CR 603.2c + CR 603.10a + CR 608.2c: the batched-trigger anaphor "those
        // creatures" aggregates the total power over the CURRENT triggering event
        // batch (the nontoken creatures that died this trigger), NOT a live zone
        // filter or the chain-published tracked set. Baseline was `None` (measured
        // before this change); this drives The Skullspore Nexus's dies trigger.
        let qty = parse_cda_quantity("the total power of those creatures")
            .expect("'the total power of those creatures' must now parse (was None)");
        let QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(aggregate),
        } = &qty
        else {
            panic!("expected property aggregate, got {qty:?}");
        };
        assert_eq!(aggregate.function(), AggregateFunction::Sum);
        assert_eq!(aggregate.property(), ObjectProperty::Power);
        assert!(matches!(
            aggregate.source(),
            CardTypeSetSource::TrackedSet {
                set: TrackedAnaphorSource::TriggeringBatch,
                caused_by: None,
                filter: None
            }
        ));

        // Scoping guard: the overloaded "those cards" form must NOT map to the
        // triggering batch. It also names mill sets ("you mill three cards, then
        // … the total mana value of those cards": Combustible Gearhulk, Palantír
        // of Orthanc) and chosen target sets (Command the Dreadhorde), where a
        // context-free TriggeringBatch mapping is a rules-incorrect misparse.
        // Keep it out of the batch anaphor until a trigger-context-gated pass.
        let cards = parse_cda_quantity("the total mana value of those cards");
        // Negative keys on `set` alone: no member filter can rescue a
        // batch-keyed misparse into acceptance.
        assert!(
            !matches!(
                cards,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PropertyAggregate(ref aggregate),
                }) if matches!(
                    aggregate.source(),
                    CardTypeSetSource::TrackedSet {
                        set: TrackedAnaphorSource::TriggeringBatch,
                        ..
                    }
                )
            ),
            "'those cards' must NOT map to a TriggeringBatch aggregate (overloaded \
             mill/chosen anaphor), got {cards:?}"
        );
    }

    #[test]
    fn cda_quantity_mana_value_of_the_exiled_card_uses_linked_exile_aggregate() {
        let qty = parse_cda_quantity("the mana value of the exiled card").unwrap();
        match qty {
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } => {
                assert_eq!(aggregate.function(), AggregateFunction::Sum);
                assert_eq!(aggregate.property(), ObjectProperty::ManaValue);
                let CardTypeSetSource::Objects {
                    filter: TargetFilter::And { filters },
                } = aggregate.source()
                else {
                    panic!("expected object-filter property aggregate source");
                };
                assert!(
                    filters
                        .iter()
                        .any(|filter| matches!(filter, TargetFilter::ExiledBySource)),
                    "expected ExiledBySource filter, got {filters:?}"
                );
                assert!(filters.iter().any(|filter| matches!(
                    filter,
                    TargetFilter::Typed(typed)
                        if typed.properties
                            == vec![FilterProp::Owned {
                                controller: ControllerRef::You,
                            }]
                )));
            }
            other => panic!(
                "expected Aggregate(Sum, ManaValue) for linked-exile owner quantity, got {other:?}"
            ),
        }
    }

    #[test]
    fn cda_quantity_twice() {
        let qty = parse_cda_quantity("twice the number of creatures you control").unwrap();
        match qty {
            QuantityExpr::Multiply { factor, inner } => {
                assert_eq!(factor, 2);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { .. }
                    }
                ));
            }
            other => panic!("Expected Multiply, got {other:?}"),
        }
    }

    #[test]
    fn cda_quantity_five_times_object_count() {
        let qty = parse_cda_quantity("five times the number of creatures you control").unwrap();
        assert!(matches!(
            qty,
            QuantityExpr::Multiply {
                factor: 5,
                inner,
            } if matches!(
                inner.as_ref(),
                QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount { .. }
                }
            )
        ));
    }

    #[test]
    fn cda_quantity_difference_between_two_counts() {
        let qty = parse_cda_quantity(
            "the difference between the number of cards in your hand and the number of cards in your graveyard",
        )
        .unwrap();
        assert!(matches!(qty, QuantityExpr::Difference { .. }));
    }

    #[test]
    fn for_each_other_spells_cast_this_turn() {
        let qty = parse_for_each_clause_expr("other spell cast this turn").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::ClampMin {
                inner: Box::new(QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Ref {
                        qty: QuantityRef::SpellsCast {
                            scope: CountScope::All,
                            filter: None,
                            window: TurnWindow::ThisTurn,
                        },
                    }),
                    offset: -1,
                }),
                minimum: 0,
            },
        );
    }

    #[test]
    fn cda_quantity_n_plus_inner() {
        let qty = parse_cda_quantity("1 plus the number of creatures you control").unwrap();
        match qty {
            QuantityExpr::Offset { inner, offset } => {
                assert_eq!(offset, 1);
                assert!(matches!(
                    *inner,
                    QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount { .. }
                    }
                ));
            }
            other => panic!("Expected Offset, got {other:?}"),
        }
    }

    #[test]
    fn parse_event_context_quantity_that_much() {
        let result = parse_event_context_quantity("that much");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            })
        );
    }

    /// CR 706.4 + CR 706.2: "the total of those results" (Neverwinter Hydra,
    /// Hydradoodle) names the same die-result channel as "the result". The
    /// phrase is matched whole: a suffixed phrase is not consumed by this arm,
    /// and the CDA authority stays blind to the bare die-result phrase (the
    /// where-X binder relies on that).
    #[test]
    fn parse_event_context_quantity_die_result_aggregate() {
        let event_amount = Some(QuantityExpr::Ref {
            qty: QuantityRef::EventContextAmount,
        });
        assert_eq!(
            parse_event_context_quantity("the total of those results"),
            event_amount
        );
        assert_eq!(parse_event_context_quantity("the result"), event_amount);
        assert_ne!(
            parse_event_context_quantity("the total of those results plus one"),
            event_amount
        );
        assert_eq!(parse_cda_quantity("the total of those results"), None);
    }

    /// The TOTAL channel. Every phrase here names an unqualified
    /// numeric result — no "excess" qualifier — so it reads `last_effect_amount`.
    #[test]
    fn parse_event_context_quantity_previous_effect_this_way_variants() {
        for phrase in [
            "the life lost this way",
            "the amount of life paid this way",
            "the damage dealt this way",
            "the number of stun counters removed this way",
        ] {
            assert_eq!(
                parse_event_context_quantity(phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PreviousEffectAmount {
                        channel: crate::types::ability::DamageChannel::Total,
                        aggregate: AggregateFunction::Sum,
                    },
                }),
                "phrase {phrase:?} must map to PreviousEffectAmount on the TOTAL channel"
            );
        }
    }

    /// V7a — CR 608.2c + CR 608.2i: the PRODUCTION path reports the aggregate.
    ///
    /// `parse_event_context_quantity` is `pub(crate)`, so this guard must live
    /// in-crate. It pins the delegation added at the deleted legacy block's
    /// exact position: the superlative form must now carry
    /// `AggregateFunction::Max` instead of the bare (Sum-equivalent) ref that
    /// made Windfall draw the cross-player SUM. Revert the combinator's `Max`
    /// to `Sum` and all three positives FAIL.
    #[test]
    fn parse_event_context_quantity_greatest_discarded_this_way_reports_max() {
        for phrase in [
            "the greatest number of cards a player discarded this way",
            "the highest number of cards a player discarded this way",
            "the greatest number of cards any player discarded this way",
        ] {
            assert_eq!(
                parse_event_context_quantity(phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PreviousEffectAmount {
                        channel: crate::types::ability::DamageChannel::Total,
                        aggregate: AggregateFunction::Max,
                    },
                }),
                "phrase {phrase:?} must report the MAX aggregate, not a bare ref"
            );
        }
    }

    /// V7a paired negatives — the superlative-free neighbours keep their
    /// MEASURED shapes, so the new delegation cannot have stolen them. Each
    /// `.expect(…)`s first, so neither can pass on a parse failure.
    #[test]
    fn parse_event_context_quantity_superlative_free_discard_phrases_are_unchanged() {
        let bare = parse_event_context_quantity("the number of cards discarded this way")
            .expect("superlative-free bare form must still parse");
        assert!(
            matches!(
                bare,
                QuantityExpr::Ref {
                    qty: QuantityRef::FilteredTrackedSetSize {
                        caused_by: Some(ThisWayCause::Discarded),
                        ..
                    }
                }
            ),
            "bare form must stay a filtered tracked-set read, got {bare:?}"
        );

        let per_player =
            parse_event_context_quantity("the number of cards a player discarded this way")
                .expect("superlative-free per-player form must still parse");
        assert_eq!(
            per_player,
            QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize
            },
            "per-player superlative-free form must stay a tracked-set read"
        );
    }

    #[test]
    fn parse_event_context_quantity_opponents_dealt_damage_counts_event_players() {
        for phrase in [
            "opponents dealt damage this way",
            "the number of opponents dealt damage this way",
            "number of opponents dealt damage this way",
        ] {
            assert_eq!(
                parse_event_context_quantity(phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextPlayerCount {
                        filter: PlayerFilter::Opponent,
                    },
                }),
                "phrase {phrase:?} must count damaged players"
            );
        }
    }

    /// CR 120.10: the EXCESS channel. "excess" is a QUALIFIER on the damage, and
    /// it selects a different resolution-local tally
    /// (`last_effect_excess_amount`) than the bare phrase does.
    ///
    /// REGRESSION PIN. This list previously sat in the TOTAL test above — the
    /// pin PROTECTED the bug. `parse_damage_dealt_phrase` scanned with
    /// `take_until("damage dealt")`, which discards every prefix INCLUDING the
    /// word "excess", so an excess phrase matched the generic damage arm and read
    /// the full damage. Razor Rings ("You gain life equal to the excess damage
    /// dealt this way") gained 4 off a 1/1 instead of the 3 overkill; the same
    /// silent overcount hit Cramped Vents // Access Maze, Windswift Slice,
    /// Ravenous Pursuit, and Unleash the Inferno.
    ///
    /// The determiner ("the" / "the amount of") is an INDEPENDENT axis from the
    /// qualifier, so both determiner forms are pinned — the channel must not
    /// depend on which determiner was printed.
    #[test]
    fn parse_event_context_quantity_excess_damage_this_way_reads_the_excess_channel() {
        for phrase in [
            "the excess damage dealt this way",
            "the amount of excess damage dealt this way",
            "excess damage dealt this way",
        ] {
            assert_eq!(
                parse_event_context_quantity(phrase),
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::PreviousEffectAmount {
                        channel: crate::types::ability::DamageChannel::Excess,
                        aggregate: AggregateFunction::Sum,
                    },
                }),
                "phrase {phrase:?} names EXCESS damage (CR 120.10) and must read the \
                 excess channel, not the total"
            );
        }
    }

    /// CR 614.1a: "that much life plus N" — Heron of Hope / Angel of Vitality /
    /// Leyline of Hope class. Issue #317 follow-up: parser must emit the typed
    /// `Offset { inner: EventContextAmount, offset: N }` shape the runtime now
    /// consumes via `resolve_event_replacement_quantity`.
    #[test]
    fn parse_event_context_quantity_that_much_life_plus_one() {
        let result = parse_event_context_quantity("that much life plus 1");
        assert_eq!(
            result,
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                }),
                offset: 1,
            })
        );
    }

    /// CR 614.1a: "that much life minus N" — negative offset variant. Covers
    /// the mirror case for damage/life reduction replacement effects.
    #[test]
    fn parse_event_context_quantity_that_much_life_minus_two() {
        let result = parse_event_context_quantity("that much life minus 2");
        assert_eq!(
            result,
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                }),
                offset: -2,
            })
        );
    }

    /// CR 614.1a: Bare-quantifier "that much plus N" — no noun phrase.
    /// Verifies the noun arm's empty-tag alternative.
    #[test]
    fn parse_event_context_quantity_that_much_plus_one_bare() {
        let result = parse_event_context_quantity("that much plus 1");
        assert_eq!(
            result,
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                }),
                offset: 1,
            })
        );
    }

    /// CR 614.1a: "that many cards minus N" — preserves the pre-#317
    /// negative-offset Mill / Draw cards path now subsumed by the unified
    /// combinator.
    #[test]
    fn parse_event_context_quantity_that_many_cards_minus_one() {
        let result = parse_event_context_quantity("that many cards minus 1");
        assert_eq!(
            result,
            Some(QuantityExpr::Offset {
                inner: Box::new(QuantityExpr::Ref {
                    qty: QuantityRef::EventContextAmount,
                }),
                offset: -1,
            })
        );
    }

    /// CR 107.x + CR 506.2: Mr. Foxglove's binary-minus draw count composes
    /// `Sum[left, Multiply{-1, right}]` over two dynamic hand-size quantities,
    /// the right one negated. This is the arithmetic-aware shape the draw
    /// count position's equal-to chain (`oracle_util::parse_equal_to_count`)
    /// reaches via `parse_cda_quantity_with_context`.
    #[test]
    fn parse_cda_quantity_defending_minus_your_hand() {
        let result = parse_cda_quantity(
            "the number of cards in defending player's hand minus the number of cards in your hand",
        );
        assert_eq!(
            result,
            Some(QuantityExpr::Sum {
                exprs: vec![
                    QuantityExpr::Ref {
                        qty: QuantityRef::HandSize {
                            player: PlayerScope::DefendingPlayer {
                                reading: AttackRelationReading::Current
                            },
                        },
                    },
                    // CR 402: "the number of cards in your hand" inside
                    // `parse_cda_quantity` routes through the "the number of"
                    // arm to the typed `HandSize { Controller }` ref (not the
                    // bare-suffix `ZoneCardCount` form).
                    QuantityExpr::Multiply {
                        factor: -1,
                        inner: Box::new(QuantityExpr::Ref {
                            qty: QuantityRef::HandSize {
                                player: PlayerScope::Controller,
                            },
                        }),
                    },
                ],
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_its_power() {
        assert_eq!(
            parse_event_context_quantity("its power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Anaphoric,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_its_toughness() {
        assert_eq!(
            parse_event_context_quantity("its toughness"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Anaphoric
                }
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_its_mana_value() {
        assert_eq!(
            parse_event_context_quantity("its mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Anaphoric
                }
            })
        );
    }

    /// CR 119.3 + CR 208.1: "its power plus its toughness" / "its toughness plus
    /// its power" — sum of Anaphoric power + toughness refs. Both orderings are
    /// accepted; the result is always Sum([Power(Anaphoric), Toughness(Anaphoric)]).
    /// Class: Phthisis ("lose life equal to its power plus its toughness").
    #[test]
    fn parse_event_context_quantity_its_power_plus_toughness() {
        let expected = QuantityExpr::Sum {
            exprs: vec![
                QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Anaphoric,
                        target_slot: crate::types::ability::PowerTargetSlot::Derived,
                    },
                },
                QuantityExpr::Ref {
                    qty: QuantityRef::Toughness {
                        scope: ObjectScope::Anaphoric,
                    },
                },
            ],
        };
        assert_eq!(
            parse_event_context_quantity("its power plus its toughness"),
            Some(expected.clone()),
            "power then toughness ordering"
        );
        assert_eq!(
            parse_event_context_quantity("its toughness plus its power"),
            Some(expected),
            "toughness then power ordering should yield the same Sum"
        );
    }

    /// CR 608.2c: bare demonstrative "that spell" inside a triggered ability or
    /// delayed-trigger continuation is an instruction-order referent — it
    /// points at the spell introduced by an earlier instruction in the same
    /// ability (typically a counter / copy / reveal), not at the cost-paid
    /// object. It selects `ObjectScope::Demonstrative` (the noun-phrase referent,
    /// distinct from the pronoun "its") so the subject-injection rewrite never
    /// rebinds it; slot priority differs from `CostPaidObject`
    /// (effect_context_object first vs. cost_paid_object first); see
    /// `classify_possessive_referent` and `resolve_object_mana_value`'s
    /// `Demonstrative` arm. Mana Drain is the canonical delayed-trigger member of
    /// this class — `snapshot_quantity_ref`
    /// (`game/effects/delayed_trigger.rs`) bakes the resolved value into
    /// `Fixed` at delayed-trigger creation time using the parent's target
    /// snapshot, so slot priority at firing time is irrelevant for that card.
    #[test]
    fn parse_event_context_quantity_spell_mana_value() {
        assert_eq!(
            parse_event_context_quantity("that spell's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative
                }
            })
        );
    }

    /// CR 608.2c — Yuriko, the Tiger's Shadow / Dark Confidant class
    /// (issue #511). A reveal in an earlier instruction binds "that card's
    /// mana value" to the revealed card. The bare demonstrative prefix "that
    /// card" selects `ObjectScope::Demonstrative` so the runtime resolver
    /// reads `effect_context_object` (the revealed card) before the trigger
    /// source (the Ninja that dealt combat damage).
    #[test]
    fn parse_event_context_possessive_that_card_mana_value_demonstrative() {
        assert_eq!(
            parse_event_context_quantity("that card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative
                }
            })
        );
    }

    /// CR 608.2c — bare demonstrative "that permanent" inside a triggered ability
    /// is an instruction-order referent like "that card" / "that creature".
    #[test]
    fn parse_event_context_possessive_that_permanent_power_demonstrative() {
        assert_eq!(
            parse_event_context_quantity("that permanent's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::Demonstrative,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    /// CR 608.2c — battles are objects and can be referenced by bare
    /// demonstrative possessives the same way cards, permanents, and spells are.
    #[test]
    fn parse_event_context_possessive_that_battle_mana_value_demonstrative() {
        assert_eq!(
            parse_event_context_quantity("that battle's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::Demonstrative
                }
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_commander_mana_value() {
        // CR 903.3d: Stinging Study's "where X is the mana value of a commander
        // you own on the battlefield or in the command zone" must bind X via
        // CommanderManaValue — the fallback must try the full "the …" phrase
        // before stripping the article.
        assert_eq!(
            parse_event_context_quantity(
                "the mana value of a commander you own on the battlefield or in the command zone"
            ),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::CommanderManaValue {
                    owner: ControllerRef::You,
                    zones: vec![Zone::Battlefield, Zone::Command],
                },
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_does_not_consume_context_scoped_object_count() {
        assert_eq!(
            parse_event_context_quantity("the number of artifacts they control"),
            None
        );
    }

    #[test]
    fn parse_event_context_quantity_unrecognized_returns_none() {
        assert_eq!(
            parse_event_context_quantity("the number of creatures you control"),
            None
        );
    }

    /// Negative guard for `classify_possessive_referent`'s `bare_types`
    /// allowlist — an unknown type word ("wizard") must NOT silently classify
    /// as anaphoric just because it follows a `"that "` / `"the "` determiner.
    /// Pairs with the positive `parse_event_context_possessive_that_card_*`
    /// tests to lock both sides of the classifier.
    #[test]
    fn parse_event_context_possessive_unknown_type_returns_none() {
        assert_eq!(
            parse_event_context_quantity("that wizard's mana value"),
            None
        );
        assert_eq!(parse_event_context_quantity("the wizard's power"), None);
    }

    /// Negative guard for the participle word-boundary fix: a prefix like
    /// `"the targeted player"` must NOT classify as `CostPaidObject` just
    /// because it begins with `"targeted"`. CR 608.2k only references
    /// objects, not players, so a player-possessive must be rejected here
    /// and fall through to `parse_quantity_ref` (or remain unmatched).
    /// Without the trailing-space guard in `classify_possessive_referent`,
    /// `tag("targeted")` would match `"targeted player"` and silently emit
    /// `Power { CostPaidObject }` for any combination of (participle root
    /// prefix) + (non-type-word suffix) — a regression vector that the old
    /// `starts_with(adj)` shape also shared.
    #[test]
    fn parse_event_context_possessive_participle_requires_word_boundary() {
        // Concocted to flex the word-boundary guard — the bare phrase has no
        // existing card today, but the failure mode it prevents is real.
        assert_eq!(parse_event_context_quantity("the targeter's power"), None);
        assert_eq!(
            parse_event_context_quantity("the targeted player's power"),
            None
        );
    }

    #[test]
    fn parse_event_context_quantity_life_lost_this_turn() {
        assert_eq!(
            parse_event_context_quantity("the life you've lost this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_quantity_life_gained_this_turn() {
        assert_eq!(
            parse_event_context_quantity("the life you gained this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Controller)
                }
            })
        );
    }

    // CR 608.2k — Greater Good / issue #338: `sacrificed`/`exiled`/`discarded`
    // and the other participle-possessive prefixes (`destroyed`, `countered`,
    // `returned`, `targeted`, `revealed`, `drawn`, `copied`) are positively
    // classified as `ObjectScope::CostPaidObject` by
    // `classify_possessive_referent`. They are siblings to the
    // bare-anaphoric / `Anaphoric` tests above (`that card's mana value`,
    // `that creature's toughness`) and together pin both halves of the
    // possessive classifier.
    #[test]
    fn parse_event_context_possessive_sacrificed_creature_power() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed creature's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_sacrificed_creature_toughness() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed creature's toughness"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    /// CR 608.2c — "that creature" is a bare demonstrative possessive: it points
    /// at the most recent earlier-instruction object (a revealed / sacrificed-by-
    /// effect / moved permanent), so the parser emits
    /// `ObjectScope::Demonstrative` (distinct from the pronoun "its" so the
    /// subject-injection rewrite never rebinds it — this is what protects
    /// Creature Bond's "that creature's toughness" from the LKI-toughness fix's
    /// generalized rebind). The runtime resolver consults `effect_context_object`
    /// first, then the trigger source, then `cost_paid_object` — the inverse of
    /// `CostPaidObject`'s slot order. Participle-possessive forms (`the sacrificed
    /// creature's toughness`, `the destroyed creature's power`) continue to map to
    /// `CostPaidObject` — see the sibling regression tests below.
    #[test]
    fn parse_event_context_possessive_that_creature_toughness_demonstrative() {
        assert_eq!(
            parse_event_context_quantity("that creature's toughness"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Toughness {
                    scope: ObjectScope::Demonstrative
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_exiled_card_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the exiled card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_discarded_creature_power() {
        assert_eq!(
            parse_event_context_quantity("the discarded creature's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_destroyed_creature_power() {
        assert_eq!(
            parse_event_context_quantity("the destroyed creature's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_rejects_target() {
        // "target creature" is a targeting referent, not event context
        assert_eq!(
            parse_event_context_quantity("target creature's power"),
            None
        );
    }

    #[test]
    fn parse_event_context_possessive_rejects_player() {
        // Player possessives are not event context
        assert_eq!(
            parse_event_context_quantity("each opponent's life total"),
            None
        );
    }

    /// CR 608.2k — `milled` is a participle-possessive cost referent
    /// (Patchwork Automaton, Demilich, Court of Cunning class). The mill
    /// resolves to an event-context object whose mana value is then queried.
    #[test]
    fn parse_event_context_possessive_milled_card_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the milled card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    /// CR 608.2k — `discovered` is a participle-possessive trigger-condition
    /// referent (LCI mechanic). The discovered card's mana value is queried
    /// in the same instruction that introduced it.
    #[test]
    fn parse_event_context_possessive_discovered_card_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the discovered card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    /// CR 608.2k — sacrificed-`artifact` and sacrificed-`enchantment`
    /// participle-possessives (Krark-Clan Ironworks family, Goblin Welder
    /// adjacent). Locks the type-word axis: any single-word card type
    /// (`creature`/`artifact`/`enchantment`/`card`/`spell`/`permanent`/
    /// `land`/`battle`/`planeswalker`) must classify as `CostPaidObject` when
    /// preceded by a participle, not just `creature`.
    #[test]
    fn parse_event_context_possessive_sacrificed_artifact_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed artifact's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    #[test]
    fn parse_event_context_possessive_sacrificed_enchantment_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed enchantment's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject
                }
            })
        );
    }

    /// CR 608.2k + CR 205.4a — supertype composition: the participle prefix is
    /// `participle + opt(supertype) + type_word`. Real Oracle text does not
    /// presently use forms like `"the sacrificed legendary creature's power"`,
    /// but the grammar accepts it via decomposition from
    /// `parse_supertype_prefix` + `parse_type_filter_word`. This test pins the
    /// composition contract so future printings of multi-word possessives are
    /// covered the moment they ship.
    #[test]
    fn parse_event_context_possessive_legendary_creature_supertype_composition() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed legendary creature's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    /// CR 109.1 / CR 110.5 — tokens are objects and can anchor possessive
    /// references. The `token` referent is accepted explicitly (it is not a
    /// CR 205 card type so `parse_type_filter_word` would not match it).
    #[test]
    fn parse_event_context_possessive_sacrificed_token_power() {
        assert_eq!(
            parse_event_context_quantity("the sacrificed token's power"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::Power {
                    scope: ObjectScope::CostPaidObject,
                    target_slot: crate::types::ability::PowerTargetSlot::Derived,
                }
            })
        );
    }

    /// Negative guard — a player-possessive prefix (one that does not begin
    /// with the `"that "` / `"the "` determiner) must NOT be classified as
    /// either `CostPaidObject` or `Anaphoric`. The determiner gate in
    /// `classify_possessive_referent` is the load-bearing rejection: without
    /// it, `"an opponent's"` would split to prefix `"an opponent"` and
    /// silently fall through to the player-possessive parser. Locking this
    /// behavior at the classifier boundary prevents future regressions if the
    /// determiner alt is ever loosened.
    #[test]
    fn parse_event_context_possessive_rejects_an_opponent_prefix() {
        assert_eq!(
            parse_event_context_quantity("an opponent's life total"),
            None
        );
    }

    /// Negative guard — plural possessive (`creatures'`) is ungrammatical in
    /// Oracle text. `parse_type_filter_word` accepts plural forms for the
    /// targeting branch, but the possessive object-type combinator must
    /// reject them so `"the sacrificed creatures' power"` does NOT classify.
    #[test]
    fn parse_event_context_possessive_rejects_plural_type() {
        // Real possessives are always singular. Split happens on "'s ", so a
        // plural-with-apostrophe form like `creatures'` won't even reach
        // `classify_possessive_referent` — this test belt-and-suspenders the
        // singular-only contract via the trailing-'s' guard.
        assert_eq!(
            parse_event_context_quantity("the sacrificed creatures' power"),
            None
        );
    }

    #[test]
    fn for_each_card_in_hand_via_quantity_ref() {
        let qty = parse_for_each_clause("card in your hand").unwrap();
        assert_eq!(
            qty,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Hand,
                card_types: vec![],
                scope: CountScope::Controller,
                filter: None,
            }
        );
    }

    #[test]
    fn for_each_card_in_graveyard() {
        let qty = parse_for_each_clause("card in your graveyard").unwrap();
        assert_eq!(
            qty,
            QuantityRef::ZoneCardCount {
                zone: ZoneRef::Graveyard,
                card_types: vec![],
                scope: CountScope::Controller,
                filter: None,
            }
        );
    }

    #[test]
    fn grist_copy_uses_its_controllers_graveyard_population() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::{AbilityCost, ContinuousModification, Effect};
        use crate::types::card_type::SubtypeSet;

        let parsed = parse_oracle_text(
            "[−6]: For each creature card in your graveyard, create a token that's a copy of it, except it's a 1/1 black and green Insect.",
            "Grist, the Plague Swarm",
            &[],
            &["Planeswalker".into()],
            &["Grist".into()],
        );
        let [ability] = parsed.abilities.as_slice() else {
            panic!("expected one loyalty ability, got {:?}", parsed.abilities);
        };
        assert_eq!(ability.cost, Some(AbilityCost::Loyalty { amount: -6 }));
        let Effect::CopyTokenOf {
            target,
            owner,
            source_filter,
            count,
            additional_modifications,
            ..
        } = &*ability.effect
        else {
            panic!("expected a copy-token effect, got {:?}", ability.effect);
        };
        let population = TypedFilter::new(TypeFilter::Creature).properties(vec![
            FilterProp::InZone {
                zone: ZoneRef::Graveyard.zone(),
            },
            FilterProp::Owned {
                controller: ControllerRef::You,
            },
        ]);
        let represented = TypedFilter::default().properties(vec![FilterProp::RepresentedByCard]);
        assert_eq!(*target, TargetFilter::None);
        assert_eq!(*owner, TargetFilter::Controller);
        assert_eq!(
            *source_filter,
            Some(TargetFilter::And {
                filters: vec![
                    TargetFilter::Typed(population),
                    TargetFilter::Typed(represented),
                ],
            })
        );
        assert_eq!(*count, QuantityExpr::Fixed { value: 1 });
        assert_eq!(ability.repeat_for, None);
        assert_eq!(
            additional_modifications.as_slice(),
            [
                ContinuousModification::SetPower { value: 1 },
                ContinuousModification::SetToughness { value: 1 },
                ContinuousModification::SetColor {
                    colors: vec![ManaColor::Black, ManaColor::Green],
                },
                ContinuousModification::RemoveAllSubtypes {
                    set: SubtypeSet::Creature,
                },
                ContinuousModification::AddSubtype {
                    subtype: "Insect".into(),
                },
            ]
        );
    }

    #[test]
    fn for_each_creature_still_works() {
        let qty = parse_for_each_clause("creature you control").unwrap();
        assert!(
            matches!(qty, QuantityRef::ObjectCount { .. }),
            "Expected ObjectCount, got {qty:?}"
        );
    }

    /// CR 109.5 + CR 608.2c: "creature they control" inside a "for each [player]"
    /// clause threads the relative player scope into the `ObjectCount` filter's
    /// controller. Edit 1b swapped the no-ctx fallback (`parse_type_phrase_folding`) for
    /// the ctx-aware `parse_type_phrase_folding_with_ctx`. Reverting Edit 1b discards the
    /// scope, so "they control" collapses to `ControllerRef::You` and this assert
    /// (ScopedPlayer) fails. Discriminating fail-on-revert guard for the parser fix.
    #[test]
    fn for_each_they_control_threads_scoped_player() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::ScopedPlayer),
            ..Default::default()
        };
        let qty = parse_for_each_clause_with_context("creature they control", &ctx).unwrap();
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(
            typed.controller,
            Some(ControllerRef::ScopedPlayer),
            "\"they control\" must bind to the iterating player, not the caster"
        );
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
    }

    /// CR 109.4 + CR 115.1: "creature they control" with a `TargetPlayer` relative
    /// scope (e.g. Burden of Greed's "for each artifact that player controls")
    /// threads `TargetPlayer` through the fallback. Same fail-on-revert axis as
    /// `for_each_they_control_threads_scoped_player` but for the targeted-player
    /// scope.
    #[test]
    fn for_each_they_control_threads_target_player() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::TargetPlayer),
            ..Default::default()
        };
        let qty = parse_for_each_clause_with_context("artifact they control", &ctx).unwrap();
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(typed.controller, Some(ControllerRef::TargetPlayer));
    }

    /// CR 109.5: "creature you control" stays bound to `ControllerRef::You` even
    /// when a relative player scope is present, because the "you control" suffix
    /// arm is context-independent. Confirms Edit 1b does not disturb caster-relative
    /// counts (The Scarab God).
    #[test]
    fn for_each_you_control_stays_caster_with_scope_present() {
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::ScopedPlayer),
            ..Default::default()
        };
        let qty = parse_for_each_clause_with_context("creature you control", &ctx).unwrap();
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(typed.controller, Some(ControllerRef::You));
    }

    /// CR 109.5: "they" is never "you". The "for each" entry seeds "they" from
    /// the relative player scope or the iterating player, never from `actor`.
    #[test]
    fn for_each_entry_does_not_read_actor() {
        let ctx = ParseContext {
            actor: Some(ControllerRef::You),
            ..Default::default()
        };
        let qty = parse_for_each_clause_with_context("creature they control", &ctx).unwrap();
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(typed.controller, Some(ControllerRef::ScopedPlayer));
    }

    #[test]
    fn for_each_other_creature_you_control_with_exact_base_power() {
        let qty = parse_for_each_clause("other creature you control with base power 1").unwrap();
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(typed.controller, Some(ControllerRef::You));
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
        assert!(typed.properties.contains(&FilterProp::Another));
        assert!(typed.properties.contains(&FilterProp::PtComparison {
            stat: PtStat::Power,
            scope: PtValueScope::Base,
            comparator: Comparator::EQ,
            value: QuantityExpr::Fixed { value: 1 },
        }));
    }

    /// CR 508.1 + CR 608.2c: Mondassian Colony Ship's attack trigger — "for each
    /// other creature its controller controls that shares a creature type with
    /// it". The anaphoric "its controller controls" suffix binds the count to
    /// the triggering (attacking) player, and the shared-quality clause
    /// references the triggering source. Before the `parse_controller_suffix`
    /// arm, "its controller controls" was unrecognized, the type-phrase fallback
    /// left a non-empty remainder, and the whole for-each multiplier was
    /// swallowed (the trigger became a flat +1/+1). Reverting the arm re-swallows
    /// the clause and this `.expect` fails.
    #[test]
    fn for_each_other_creature_its_controller_controls_shares_type() {
        use crate::types::ability::SharedQuality;
        let ctx = ParseContext {
            // Trigger subject = the attacking creature (a typed, non-source object).
            subject: Some(TargetFilter::Typed(TypedFilter::creature())),
            ..Default::default()
        };
        let qty = parse_for_each_clause_with_context(
            "other creature its controller controls that shares a creature type with it",
            &ctx,
        )
        .expect("Mondassian for-each clause should parse to an ObjectCount");
        let QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(typed),
        } = qty
        else {
            panic!("Expected ObjectCount over Typed filter, got {qty:?}");
        };
        assert_eq!(
            typed.controller,
            Some(ControllerRef::TriggeringPlayer),
            "\"its controller controls\" must bind to the attacking player"
        );
        assert!(typed.type_filters.contains(&TypeFilter::Creature));
        assert!(
            typed.properties.contains(&FilterProp::Another),
            "\"other creature\" must contribute FilterProp::Another"
        );
        let (quality, reference) = typed
            .properties
            .iter()
            .find_map(|p| match p {
                FilterProp::SharesQuality {
                    quality, reference, ..
                } => Some((quality, reference)),
                _ => None,
            })
            .expect("\"shares a creature type with it\" must contribute SharesQuality");
        assert!(matches!(quality, SharedQuality::CreatureType));
        assert!(
            matches!(reference.as_deref(), Some(TargetFilter::TriggeringSource)),
            "shared-quality reference must be the triggering source, got {reference:?}"
        );
    }

    #[test]
    fn quantity_number_of_nonland_cards_milled_this_way_uses_event_count() {
        assert_eq!(
            parse_quantity_ref("the number of nonland cards milled this way"),
            Some(QuantityRef::EventContextAmount)
        );
        assert_eq!(
            parse_cda_quantity("the number of nonland cards milled this way"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::EventContextAmount
            })
        );
    }

    #[test]
    fn for_each_tapped_creature_target_opponent_controls() {
        let qty = parse_for_each_clause("tapped creature target opponent controls").unwrap();
        match qty {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(typed),
            } => {
                assert_eq!(typed.controller, Some(ControllerRef::TargetOpponent));
                assert!(
                    typed
                        .type_filters
                        .iter()
                        .any(|type_filter| matches!(type_filter, TypeFilter::Creature)),
                    "expected Creature type filter, got {:?}",
                    typed.type_filters
                );
                assert!(
                    typed
                        .properties
                        .iter()
                        .any(|property| matches!(property, FilterProp::Tapped)),
                    "expected Tapped property, got {:?}",
                    typed.properties
                );
            }
            other => panic!("Expected ObjectCount over Typed filter, got {other:?}"),
        }
    }

    /// CR 701.27h: "for each transformed permanent you control" counts
    /// transformed permanents through the shared typed-filter grammar. Reverting
    /// the `FilterProp::Transformed` adjective support drops the property and
    /// collapses Mutagen Connoisseur's static to a flat modifier.
    #[test]
    fn for_each_transformed_permanent_you_control() {
        let qty = parse_for_each_clause("transformed permanent you control").unwrap();
        match qty {
            QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(typed),
            } => {
                assert_eq!(typed.controller, Some(ControllerRef::You));
                assert!(
                    typed
                        .properties
                        .iter()
                        .any(|property| matches!(property, FilterProp::Transformed)),
                    "expected Transformed property, got {:?}",
                    typed.properties
                );
            }
            other => panic!("Expected ObjectCount over Typed filter, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 109.5: Tempt with Discovery's
    /// bonus-tutor-per-accepting-opponent step parses as a player-action count.
    /// Verb tense (searches/searched) and article (a/their) variants produce
    /// the same typed quantity.
    #[test]
    fn for_each_opponent_who_searched_library_this_way_present_their() {
        let qty = parse_for_each_clause("opponent who searches their library this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::SearchedLibrary,
                },
            }
        );
    }

    #[test]
    fn for_each_opponent_who_searched_library_this_way_past_a() {
        let qty = parse_for_each_clause("opponent who searched a library this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::SearchedLibrary,
                },
            }
        );
    }

    #[test]
    fn for_each_opponent_who_searched_library_this_way_past_their() {
        let qty = parse_for_each_clause("opponent who searched their library this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::SearchedLibrary,
                },
            }
        );
    }

    #[test]
    fn for_each_opponent_who_searched_library_this_way_present_a() {
        let qty = parse_for_each_clause("opponent who searches a library this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::SearchedLibrary,
                },
            }
        );
    }

    #[test]
    fn for_each_opponent_who_does_counts_accepted_optional_offer() {
        let qty = parse_for_each_clause("opponent who does").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::AcceptedOptionalEffect,
                },
            }
        );
    }

    /// CR 608.2c + CR 109.5 + CR 701.16a: Wernog, Rider's Chaplain — "the number
    /// of opponents who investigated this way" must count the player population
    /// that performed the optional `Investigate`, NOT battlefield objects. The
    /// verb-dispatched combinator shared with the search-this-way path returns
    /// `PerformedActionThisWay { Opponent, Investigate }`.
    #[test]
    fn the_number_of_opponents_who_investigated_this_way_is_player_count() {
        let qty = parse_quantity_ref("the number of opponents who investigated this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::Investigate,
                },
            }
        );
    }

    /// CR 604.3 + CR 608.2c: Wernog's full repeat count "one plus the number of
    /// opponents who investigated this way" — the "this way" anaphor reads back to
    /// the same effect — composes the "N plus" Offset arm
    /// over the inner player-action count. Before the inner resolved, the whole
    /// phrase collapsed to an opaque `Variable`.
    #[test]
    fn one_plus_opponents_who_investigated_this_way_is_offset_player_count() {
        let expr = parse_cda_quantity("one plus the number of opponents who investigated this way")
            .unwrap();
        let QuantityExpr::Offset { inner, offset } = expr else {
            panic!("expected Offset, got {expr:?}");
        };
        assert_eq!(offset, 1);
        assert_eq!(
            *inner,
            QuantityExpr::Ref {
                qty: QuantityRef::PlayerCount {
                    filter: PlayerFilter::PerformedActionThisWay {
                        relation: PlayerRelation::Opponent,
                        action: PlayerActionKind::Investigate,
                    },
                },
            }
        );
    }

    /// CR 121.1 + CR 608.2c + CR 109.5: Cut a Deal — "you draw a card for each
    /// opponent who drew a card this way" must count the PLAYERS who drew, via
    /// `PerformedActionThisWay { Opponent, Draw }`, NOT the object-count
    /// `TrackedSetSize` fallback that the misparse produced. Revert-failing
    /// anchor: without the `parse_drew_arm` in `parse_action_this_way`, this
    /// clause falls through to `TrackedSetSize`.
    #[test]
    fn for_each_opponent_who_drew_a_card_this_way_is_player_count() {
        let qty = parse_for_each_clause("opponent who drew a card this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::Opponent,
                    action: PlayerActionKind::Draw,
                },
            }
        );
    }

    /// CR 121.1 + CR 608.2c: The present-tense / all-players sibling ("each
    /// player who draws a card this way", Kwain class) shares the same combinator
    /// and only differs on the relation axis.
    #[test]
    fn for_each_player_who_draws_a_card_this_way_is_all_player_count() {
        let qty = parse_for_each_clause("player who draws a card this way").unwrap();
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::PerformedActionThisWay {
                    relation: PlayerRelation::All,
                    action: PlayerActionKind::Draw,
                },
            }
        );
    }

    /// CR 121.1: Reach-guard — `parse_action_this_way` (the shared authority for
    /// both quantity dispatch sites) recognizes the population-scoped "drew a
    /// card this way" form and binds the correct relation.
    #[test]
    fn parse_action_this_way_binds_drew_arm() {
        assert_eq!(
            parse_action_this_way("opponent who drew a card this way"),
            Ok(("", (PlayerRelation::Opponent, PlayerActionKind::Draw)))
        );
    }

    #[test]
    fn discarded_this_way_preserves_the_consequent() {
        assert_eq!(
            parse_who_action_this_way("who discarded a card this way draws a card"),
            Ok((" draws a card", PlayerActionKind::Discard))
        );
    }

    #[test]
    fn parse_action_this_way_binds_plural_draw_arm() {
        assert_eq!(
            parse_action_this_way("players who draw a card this way"),
            Ok(("", (PlayerRelation::All, PlayerActionKind::Draw)))
        );
    }

    /// CR 121.1 + CR 608.2c: Negative — "drew a card this turn" is a per-turn
    /// attribute, NOT the CR 608.2c "this way" anaphor. The `" this way"`
    /// terminator in `parse_action_this_way` rejects the "this turn" tail, so the
    /// Draw arm is unreachable and the clause never becomes a
    /// `PerformedActionThisWay` draw count. Paired with the positive above, this
    /// proves the arm is gated on the "this way" anaphor, not on the verb alone.
    #[test]
    fn opponent_who_drew_a_card_this_turn_is_not_performed_action_draw() {
        assert!(parse_action_this_way("opponent who drew a card this turn").is_err());
        let this_way = QuantityRef::PlayerCount {
            filter: PlayerFilter::PerformedActionThisWay {
                relation: PlayerRelation::Opponent,
                action: PlayerActionKind::Draw,
            },
        };
        assert_ne!(
            parse_for_each_clause("opponent who drew a card this turn"),
            Some(this_way)
        );
    }

    /// CR 121.1: Negative — a bare "cards drawn this way" object phrase has no
    /// "[population] who" prefix, so `parse_action_this_way` cannot match and the
    /// arm stays unreachable; such clauses keep falling through to the
    /// object-count `TrackedSetSize` path unchanged.
    #[test]
    fn cards_drawn_this_way_has_no_population_who_prefix() {
        assert!(parse_action_this_way("cards drawn this way").is_err());
    }

    /// CR 109.1 + CR 122.1: "[type] you control with a [counter] counter on it"
    /// lowers to `ObjectCount` over a filter that includes `FilterProp::Counters`,
    /// not `CountersOnSelf` over a bogus counter-type string. Inspiring Call class.
    #[test]
    fn for_each_creature_with_counter_on_it() {
        let qty = parse_for_each_clause("creature you control with a +1/+1 counter on it").unwrap();
        match qty {
            QuantityRef::ObjectCount { filter } => match filter {
                TargetFilter::Typed(typed) => {
                    assert_eq!(typed.controller, Some(ControllerRef::You));
                    assert!(
                        typed.properties.iter().any(|p| matches!(
                            p,
                            FilterProp::Counters {
                                counters: crate::types::counter::CounterMatch::OfType(counter_type),
                                ..
                            } if counter_type == &crate::types::counter::CounterType::Plus1Plus1
                        )),
                        "expected Counters {{ OfType(Plus1Plus1), .. }}, got properties {:?}",
                        typed.properties
                    );
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("Expected ObjectCount, got {other:?}"),
        }
    }

    #[test]
    fn parse_event_context_life_lost_this_turn() {
        // With "this turn" suffix (before duration stripping)
        assert_eq!(
            parse_event_context_quantity("the life you've lost this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                }
            })
        );
        // Without "this turn" suffix (after duration stripping)
        assert_eq!(
            parse_event_context_quantity("the life you've lost"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeLost {
                    player: PlayerScope::Controller,
                    window: TurnWindow::ThisTurn,
                }
            })
        );
    }

    #[test]
    fn parse_event_context_life_gained_this_turn() {
        assert_eq!(
            parse_event_context_quantity("the life you've gained this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Controller)
                }
            })
        );
        assert_eq!(
            parse_event_context_quantity("the life you've gained"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::LifeGained {
                    basis: crate::types::ability::LifeGainBasis::ThisTurn(PlayerScope::Controller)
                }
            })
        );
    }

    #[test]
    fn parse_quantity_ref_life_lost() {
        assert_eq!(
            parse_quantity_ref("life you've lost"),
            Some(QuantityRef::LifeLost {
                player: PlayerScope::Controller,
                window: TurnWindow::ThisTurn,
            })
        );
    }

    #[test]
    fn cda_instant_and_sorcery_graveyard_count() {
        let result =
            parse_cda_quantity("the number of instant and sorcery cards in your graveyard");
        let qty = result.expect("Should parse instant and sorcery CDA");
        match qty {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ZoneCardCount {
                        zone,
                        card_types,
                        scope,
                        filter: None,
                    },
            } => {
                assert_eq!(zone, ZoneRef::Graveyard);
                assert_eq!(card_types.len(), 2, "Should have both Instant and Sorcery");
                assert!(card_types.contains(&TypeFilter::Instant));
                assert!(card_types.contains(&TypeFilter::Sorcery));
                assert_eq!(scope, CountScope::Controller);
            }
            other => panic!("Expected ZoneCardCount, got {other:?}"),
        }
    }

    #[test]
    fn cda_owned_instant_and_sorcery_exile_plus_graveyard_count() {
        let result = parse_cda_quantity(
            "the total number of instant and sorcery cards you own in exile and in your graveyard",
        );
        let Some(QuantityExpr::Sum { exprs }) = result else {
            panic!("expected summed zone counts, got {result:?}");
        };
        assert_eq!(exprs.len(), 2);
        for (expr, expected_zone) in [(&exprs[0], ZoneRef::Exile), (&exprs[1], ZoneRef::Graveyard)]
        {
            match expr {
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::ZoneCardCount {
                            zone,
                            card_types,
                            filter: None,
                            scope,
                        },
                } => {
                    assert_eq!(*zone, expected_zone);
                    assert_eq!(card_types, &vec![TypeFilter::Instant, TypeFilter::Sorcery]);
                    assert_eq!(*scope, CountScope::Owner);
                }
                other => panic!("expected ZoneCardCount segment, got {other:?}"),
            }
        }
    }

    #[test]
    fn zone_card_filter_list_named_before_type_is_order_independent() {
        let (_, filter) =
            parse_zone_card_that_are_filter_list("named Slime Against Humanity or are Oozes")
                .expect("reversed filter order must parse");
        assert_slime_against_humanity_filter(&filter);
    }

    /// Slime Against Humanity: cards-with-filter suffix after zone list.
    #[test]
    fn issue_2370_slime_ooze_and_named_card_zone_count() {
        let result = parse_cda_quantity(
            "two plus the total number of cards you own in exile and in your graveyard that are Oozes or are named Slime Against Humanity",
        )
        .expect("slime quantity must parse");
        let QuantityExpr::Offset { inner, offset } = result else {
            panic!("expected Offset of 2 + zone count, got {result:?}");
        };
        assert_eq!(offset, 2);
        let QuantityExpr::Sum { exprs: zones } = *inner else {
            panic!("expected summed exile+graveyard counts");
        };
        assert_eq!(zones.len(), 2);
        for expr in zones.iter() {
            match expr {
                QuantityExpr::Ref {
                    qty:
                        QuantityRef::ZoneCardCount {
                            card_types,
                            filter: Some(filter),
                            scope,
                            ..
                        },
                } => {
                    assert_eq!(scope, &CountScope::Owner);
                    assert!(card_types.is_empty());
                    assert_slime_against_humanity_filter(filter);
                }
                other => panic!("expected ZoneCardCount, got {other:?}"),
            }
        }
    }

    #[test]
    fn issue_2370_named_card_zone_count_is_order_independent() {
        let result = parse_cda_quantity(
            "the total number of cards you own in your graveyard that are named Slime Against Humanity or are Oozes",
        )
        .expect("named-first slime quantity must parse");
        let QuantityExpr::Ref {
            qty:
                QuantityRef::ZoneCardCount {
                    zone,
                    card_types,
                    filter: Some(filter),
                    scope,
                },
        } = result
        else {
            panic!("expected filtered ZoneCardCount, got {result:?}");
        };
        assert_eq!(zone, ZoneRef::Graveyard);
        assert_eq!(scope, CountScope::Owner);
        assert!(card_types.is_empty());
        assert_slime_against_humanity_filter(&filter);
    }

    fn assert_slime_against_humanity_filter(filter: &TargetFilter) {
        let TargetFilter::Or { filters } = filter else {
            panic!("expected Or filter, got {filter:?}");
        };
        assert!(filters.iter().any(|filter| {
            matches!(
                filter,
                TargetFilter::Typed(TypedFilter { type_filters, .. })
                    if type_filters.iter().any(|tf| matches!(tf, TypeFilter::Subtype(s) if s == "Ooze"))
            )
        }));
        assert!(filters.iter().any(|filter| {
            matches!(
                filter,
                TargetFilter::Typed(TypedFilter { properties, .. })
                    if properties.iter().any(|prop| matches!(prop, FilterProp::Named { name } if name == "Slime Against Humanity"))
            )
        }));
    }

    #[test]
    fn cda_untyped_graveyard_count_still_works() {
        let result = parse_cda_quantity("the number of cards in your graveyard");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::GraveyardSize {
                    player: PlayerScope::Controller,
                },
            })
        );
    }

    #[test]
    fn cda_distinct_card_types_in_hand() {
        let result = parse_cda_quantity("the number of card types among cards in your hand");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::DistinctCardTypes {
                    source: CardTypeSetSource::Zone {
                        zone: ZoneRef::Hand,
                        scope: CountScope::Controller,
                    },
                },
            })
        );
    }

    #[test]
    fn cda_distinct_card_types_among_other_nonland_permanents_you_control() {
        let result = parse_cda_quantity(
            "the number of card types among other nonland permanents you control",
        )
        .unwrap();
        let QuantityExpr::Ref {
            qty:
                QuantityRef::DistinctCardTypes {
                    source:
                        CardTypeSetSource::Objects {
                            filter: TargetFilter::Typed(filter),
                        },
                },
        } = result
        else {
            panic!("expected object-scoped DistinctCardTypes, got {result:?}");
        };
        assert_eq!(filter.controller, Some(ControllerRef::You));
        assert!(filter
            .type_filters
            .iter()
            .any(|type_filter| matches!(type_filter, TypeFilter::Permanent)));
        assert!(filter
            .type_filters
            .iter()
            .any(|type_filter| matches!(type_filter, TypeFilter::Non(inner) if **inner == TypeFilter::Land)));
        assert!(filter
            .properties
            .iter()
            .any(|property| matches!(property, FilterProp::Another)));
    }

    /// CR 601.2h: "the amount of mana spent to cast this spell" in a spell
    /// effect context → self-scoped spent-mana ref. Used by Molten Note.
    #[test]
    fn mana_spent_self_this_spell() {
        let result = parse_event_context_quantity("the amount of mana spent to cast this spell");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: crate::types::ability::CastManaObjectScope::SelfObject,
                    metric: crate::types::ability::CastManaSpentMetric::Total
                }
            })
        );
    }

    /// CR 601.2h: "the amount of mana spent to cast that spell" (anaphoric to
    /// the triggering spell) → triggering-spell spent-mana ref.
    #[test]
    fn mana_spent_that_spell_is_triggering_ref() {
        let result = parse_event_context_quantity("the amount of mana spent to cast that spell");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: crate::types::ability::CastManaObjectScope::TriggeringSpell,
                    metric: crate::types::ability::CastManaSpentMetric::Total
                }
            })
        );
    }

    /// CR 601.2h: "the amount of mana you spent to cast it" — "you spent"
    /// variant with bare "it" anaphora resolves to self for spell effects.
    #[test]
    fn mana_spent_you_spent_it() {
        let result = parse_event_context_quantity("the amount of mana you spent to cast it");
        assert_eq!(
            result,
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ManaSpentToCast {
                    scope: crate::types::ability::CastManaObjectScope::SelfObject,
                    metric: crate::types::ability::CastManaSpentMetric::Total
                }
            })
        );
    }

    // ── parse_for_each_clause_expr — conjunction support ──────────────────

    #[test]
    fn for_each_single_segment_returns_bare_ref() {
        let result = parse_for_each_clause_expr("card in your hand");
        assert!(
            matches!(
                result,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Hand,
                        ..
                    }
                })
            ),
            "expected bare Ref{{ZoneCardCount{{Hand,..}}}}, got {result:?}"
        );
    }

    #[test]
    fn for_each_beyond_the_first_clamps_offset_base_count() {
        let result = parse_for_each_clause_expr("creature blocking it beyond the first");
        let Some(QuantityExpr::ClampMin { inner, minimum }) = result else {
            panic!("expected ClampMin, got {result:?}");
        };
        assert_eq!(minimum, 0);
        let QuantityExpr::Offset { inner, offset } = *inner else {
            panic!("expected clamped Offset, got {inner:?}");
        };
        assert_eq!(offset, -1);
        match inner.as_ref() {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(filter),
                    },
            } => {
                assert_eq!(filter.type_filters, vec![TypeFilter::Creature]);
                assert_eq!(filter.controller, None);
                assert_eq!(filter.properties, vec![FilterProp::BlockingSource]);
            }
            other => panic!("expected blocking-source ObjectCount, got {other:?}"),
        }
    }

    /// CR 107.1b + CR 608.2c: "for each <noun> fewer than N <qualifier>" is N
    /// minus the count of "<noun> <qualifier>", clamped at zero (Stabwhisker the
    /// Odious). A property comparison on the noun is not a shortfall count.
    #[test]
    fn for_each_fewer_than_clamps_shortfall_below_ceiling() {
        let qty = parse_for_each_clause("card in their hand").expect("base clause parses");
        assert_eq!(
            parse_for_each_clause_expr("card fewer than three in their hand"),
            Some(QuantityExpr::ClampMin {
                inner: Box::new(QuantityExpr::Offset {
                    inner: Box::new(QuantityExpr::Multiply {
                        factor: -1,
                        inner: Box::new(QuantityExpr::Ref { qty }),
                    }),
                    offset: 3,
                }),
                minimum: 0,
            })
        );
        for clause in [
            "creature with power less than 0 on the battlefield",
            "opponent whose life total is less than half their starting life total",
        ] {
            let result = parse_for_each_clause_expr(clause);
            assert!(
                !matches!(
                    &result,
                    Some(QuantityExpr::ClampMin { inner, .. })
                        if matches!(inner.as_ref(), QuantityExpr::Offset { inner, .. }
                            if matches!(inner.as_ref(), QuantityExpr::Multiply { .. }))
                ),
                "a property comparison must not parse as a shortfall: {clause} → {result:?}"
            );
        }
    }

    #[test]
    fn for_each_conjunction_returns_sum_of_refs() {
        // Conjunction infrastructure: two segments that BOTH parse on their
        // own should compose into a Sum.
        let result =
            parse_for_each_clause_expr("card in your hand and each card in your graveyard");
        let Some(QuantityExpr::Sum { exprs }) = result else {
            panic!("expected Sum, got {result:?}");
        };
        assert_eq!(exprs.len(), 2, "expected two summed exprs, got {exprs:?}");
        assert!(
            matches!(
                exprs[0],
                QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Hand,
                        ..
                    }
                }
            ),
            "expected ZoneCardCount{{Hand}} for first segment, got {:?}",
            exprs[0]
        );
        assert!(
            matches!(
                exprs[1],
                QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Graveyard,
                        ..
                    }
                }
            ),
            "expected ZoneCardCount{{Graveyard}} for second segment, got {:?}",
            exprs[1]
        );
    }

    #[test]
    fn for_each_conjunction_alrund_shape_returns_sum_of_refs() {
        let result =
            parse_for_each_clause_expr("card in your hand and each foretold card you own in exile");
        let Some(QuantityExpr::Sum { exprs }) = result else {
            panic!("expected Sum, got {result:?}");
        };
        assert_eq!(exprs.len(), 2, "expected two summed exprs, got {exprs:?}");
        assert!(
            matches!(
                exprs[0],
                QuantityExpr::Ref {
                    qty: QuantityRef::ZoneCardCount {
                        zone: ZoneRef::Hand,
                        scope: CountScope::Controller,
                        ..
                    }
                }
            ),
            "expected controller hand count for first segment, got {:?}",
            exprs[0]
        );
        match &exprs[1] {
            QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { filter },
            } => match filter {
                TargetFilter::Typed(TypedFilter { properties, .. }) => {
                    assert!(properties.iter().any(|prop| prop == &FilterProp::Foretold));
                    assert!(properties.iter().any(|prop| prop
                        == &FilterProp::Owned {
                            controller: ControllerRef::You,
                        }));
                    assert!(properties.iter().any(|prop| prop
                        == &FilterProp::InZone {
                            zone: crate::types::zones::Zone::Exile,
                        }));
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected ObjectCount ref, got {other:?}"),
        }
    }

    #[test]
    fn for_each_mountain_and_red_card_in_it_counts_target_hand_union() {
        let result = parse_for_each_clause_expr("mountain and red card in it");
        let Some(QuantityExpr::Ref {
            qty:
                QuantityRef::ObjectCount {
                    filter: TargetFilter::Or { filters },
                },
        }) = result
        else {
            panic!("expected ObjectCount Or quantity, got {result:?}");
        };
        assert_eq!(filters.len(), 2);

        match &filters[0] {
            TargetFilter::Typed(TypedFilter {
                type_filters,
                properties,
                ..
            }) => {
                assert_eq!(
                    type_filters,
                    &vec![TypeFilter::Subtype("Mountain".to_string())]
                );
                assert!(properties
                    .iter()
                    .any(|prop| prop == &FilterProp::InZone { zone: Zone::Hand }));
                assert!(properties.iter().any(|prop| prop
                    == &FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer,
                    }));
            }
            other => panic!("expected typed Mountain filter, got {other:?}"),
        }
        match &filters[1] {
            TargetFilter::Typed(TypedFilter {
                type_filters,
                properties,
                ..
            }) => {
                assert_eq!(type_filters, &vec![TypeFilter::Card]);
                assert!(properties.iter().any(|prop| prop
                    == &FilterProp::HasColor {
                        color: ManaColor::Red,
                    }));
                assert!(properties
                    .iter()
                    .any(|prop| prop == &FilterProp::InZone { zone: Zone::Hand }));
                assert!(properties.iter().any(|prop| prop
                    == &FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer,
                    }));
            }
            other => panic!("expected typed red-card filter, got {other:?}"),
        }
    }

    #[test]
    fn for_each_forest_and_green_cards_in_it_accepts_plural_card() {
        assert!(matches!(
            parse_for_each_clause_expr("forest and green cards in it"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectCount { .. },
            })
        ));
    }

    #[test]
    fn for_each_conjunction_with_unparseable_segment_returns_none() {
        // If either side fails to parse, the whole conjunction must fail —
        // no partial-credit Sum that would silently undercount.
        let result = parse_for_each_clause_expr("card in your hand and each blorgon you control");
        assert_eq!(result, None);
    }

    /// CR 701.17a + CR 701.17c + CR 400.7j: "the milled card's mana value"
    /// resolves to `ObjectManaValue { CostPaidObject }` via the existing
    /// previously-referenced-object quantity path.
    /// Heed the Mists: "draw cards equal to the milled card's mana value."
    #[test]
    fn event_context_milled_card_mana_value() {
        assert_eq!(
            parse_event_context_quantity("the milled card's mana value"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::CostPaidObject,
                },
            }),
            "milled card's mana value must resolve to ObjectManaValue{{CostPaidObject}}"
        );
    }

    /// Extract the `controller` of an `Aggregate` filter for snapshot tests.
    fn aggregate_filter_controller(qty: &QuantityExpr) -> Option<ControllerRef> {
        match qty {
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } => match aggregate.source() {
                CardTypeSetSource::Objects {
                    filter: TargetFilter::Typed(tf),
                } => tf.controller.clone(),
                _ => None,
            },
            _ => None,
        }
    }

    fn is_property_aggregate(
        qty: &QuantityExpr,
        function: AggregateFunction,
        property: ObjectProperty,
    ) -> bool {
        matches!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::PropertyAggregate(aggregate),
            } if aggregate.function() == function && aggregate.property() == property
        )
    }

    /// CR 608.2h: present-tense snapshot — "the greatest power among creatures
    /// you control as you cast this spell" (Monstrous Onslaught). The trailing
    /// snapshot suffix must not block the Aggregate match, and the filter must
    /// still carry `ControllerRef::You`.
    #[test]
    fn cda_quantity_greatest_power_snapshot_cast_present() {
        let qty = parse_cda_quantity(
            "the greatest power among creatures you control as you cast this spell",
        )
        .unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Power
        ));
        assert_eq!(
            aggregate_filter_controller(&qty),
            Some(ControllerRef::You),
            "present-tense snapshot must preserve controller You"
        );
    }

    /// CR 608.2h: "as you activate this ability" snapshot variant (Lukka, Bound
    /// to Ruin).
    #[test]
    fn cda_quantity_greatest_power_snapshot_activate_ability() {
        let qty = parse_cda_quantity(
            "the greatest power among creatures you control as you activate this ability",
        )
        .unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Power
        ));
        assert_eq!(aggregate_filter_controller(&qty), Some(ControllerRef::You));
    }

    /// CR 608.2i: past-tense look-back — "the greatest power among creatures you
    /// controlled as you cast this spell" (Lifestream's Blessing). The
    /// discriminating ordering test: `take_until(" you controlled ")` must run
    /// BEFORE parse_type_phrase_folding so the controller is still resolved to You and
    /// the head filter is "creatures" (not corrupted by "you control"
    /// prefix-matching "you controlled").
    #[test]
    fn cda_quantity_greatest_power_snapshot_past_tense() {
        let qty = parse_cda_quantity(
            "the greatest power among creatures you controlled as you cast this spell",
        )
        .unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Power
        ));
        assert_eq!(
            aggregate_filter_controller(&qty),
            Some(ControllerRef::You),
            "past-tense look-back must re-inject controller You via inject_controller_you"
        );
    }

    /// Regression: the existing no-snapshot present-tense aggregate must still
    /// parse unchanged after the snapshot relaxation.
    #[test]
    fn cda_quantity_greatest_power_no_snapshot_regression() {
        let qty = parse_cda_quantity("the greatest power among creatures you control").unwrap();
        assert!(is_property_aggregate(
            &qty,
            AggregateFunction::Max,
            ObjectProperty::Power
        ));
        assert_eq!(aggregate_filter_controller(&qty), Some(ControllerRef::You));
    }

    /// CR 119.1 + CR 102.1: cross-player life extremum → LifeTotal/PlayerScope.
    /// "highest … among all players" → AllPlayers{Max} (Sorin, Grim Nemesis;
    /// Arbiter of Knollridge; Scourge inner).
    #[test]
    fn cda_quantity_highest_life_total_among_all_players() {
        let qty = parse_cda_quantity("the highest life total among all players").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::AllPlayers {
                        aggregate: AggregateFunction::Max,
                        exclude: None,
                    },
                },
            }
        );
    }

    /// "lowest … among all players" → AllPlayers{Min} (Repay in Kind).
    #[test]
    fn cda_quantity_lowest_life_total_among_all_players() {
        let qty = parse_cda_quantity("the lowest life total among all players").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::AllPlayers {
                        aggregate: AggregateFunction::Min,
                        exclude: None,
                    },
                },
            }
        );
    }

    /// "highest … among your opponents" → Opponent{Max}.
    #[test]
    fn cda_quantity_highest_life_total_among_opponents() {
        let qty = parse_cda_quantity("the highest life total among your opponents").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Opponent {
                        aggregate: AggregateFunction::Max,
                    },
                },
            }
        );
    }

    /// "lowest … among your opponents" → Opponent{Min} (Mortal Flesh Is Weak).
    #[test]
    fn cda_quantity_lowest_life_total_among_opponents() {
        let qty = parse_cda_quantity("the lowest life total among your opponents").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::Opponent {
                        aggregate: AggregateFunction::Min,
                    },
                },
            }
        );
    }

    /// Bare "the highest life total among players" (no "all") → AllPlayers{Max}.
    /// Confirms the longest-first "all players" / "players" alt ordering.
    #[test]
    fn cda_quantity_highest_life_total_among_players_bare() {
        let qty = parse_cda_quantity("the highest life total among players").unwrap();
        assert_eq!(
            qty,
            QuantityExpr::Ref {
                qty: QuantityRef::LifeTotal {
                    player: PlayerScope::AllPlayers {
                        aggregate: AggregateFunction::Max,
                        exclude: None,
                    },
                },
            }
        );
    }

    /// CR 122.1 + CR 607.2a + CR 109.5: Oversimplify's "the total power of
    /// creatures they controlled that were exiled this way" composite
    /// quantity. Lowers to `Aggregate{Sum, Power, And[Typed{Creature,
    /// ScopedPlayer}, ExiledBySource]}`. Building-block test, not a card
    /// test — any future card with the same "<filter> they controlled that
    /// were exiled this way" shape must parse through this exact path.
    #[test]
    fn total_power_of_creatures_they_controlled_exiled_this_way() {
        let qty = parse_quantity_ref(
            "the total power of creatures they controlled that were exiled this way",
        )
        .expect("composite quantity must parse");
        let expected = QuantityRef::PropertyAggregate(
            crate::types::ability::PropertyAggregate::new(
                AggregateFunction::Sum,
                ObjectProperty::Power,
                crate::types::ability::CardTypeSetSource::Objects {
                    filter: TargetFilter::And {
                        filters: vec![
                            TargetFilter::Typed(
                                TypedFilter::creature().controller(ControllerRef::ScopedPlayer),
                            ),
                            TargetFilter::ExiledBySource,
                        ],
                    },
                },
            )
            .expect("statically valid property aggregate"),
        );
        assert_eq!(qty, expected);
    }

    /// CR 608.2c + CR 400.7: "the number of creatures you controlled that were
    /// destroyed this way" (Kaya's Wrath, issue #2943) must lower to
    /// `FilteredTrackedSetSize`, not `Effect::Unimplemented`. The for-each
    /// path already handled this shape; the `parse_quantity_ref` "the number
    /// of …" path must mirror it before `parse_type_phrase_folding` strips the tail.
    #[test]
    fn parse_quantity_ref_creatures_you_controlled_destroyed_this_way() {
        let qty = parse_quantity_ref(
            "the number of creatures you controlled that were destroyed this way",
        )
        .expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize { filter, .. } => match *filter {
                TargetFilter::Typed(ref tf) => {
                    assert!(
                        tf.type_filters.contains(&TypeFilter::Creature),
                        "filter must require Creature"
                    );
                    assert!(
                        tf.controller
                            .as_ref()
                            .is_some_and(|c| matches!(c, ControllerRef::You)),
                        "filter must require controller=You"
                    );
                }
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// Type-qualified "the number of … destroyed this way" via
    /// `parse_quantity_ref` emits `FilteredTrackedSetSize` when the type
    /// phrase restricts the tracked set.
    #[test]
    fn parse_quantity_ref_permanents_destroyed_this_way_uses_filtered_tracked_set() {
        let qty =
            parse_quantity_ref("the number of permanents destroyed this way").expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize { filter, .. } => {
                assert!(
                    matches!(filter.as_ref(), TargetFilter::Typed(_)),
                    "expected typed permanent filter, got {filter:?}"
                );
            }
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// Same composite shape with "you controlled" — verifies the controller
    /// axis is parameterized correctly across "you / they / an opponent".
    /// CR 608.2c + CR 400.7: "nontoken creature you controlled that was
    /// destroyed this way" must emit FilteredTrackedSetSize, not the plain
    /// TrackedSetSize that the fallback returns for unfiltered "this way"
    /// clauses. Covers Ceaseless Conflict (issue #1503).
    #[test]
    fn nontoken_creature_you_controlled_destroyed_this_way_uses_filtered_tracked_set() {
        let qty =
            parse_for_each_clause("nontoken creature you controlled that was destroyed this way")
                .expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize { filter, .. } => {
                // Filter must include NonToken and ControlledByYou (controller=You).
                match *filter {
                    TargetFilter::Typed(ref tf) => {
                        assert!(
                            tf.properties
                                .contains(&crate::types::ability::FilterProp::NonToken),
                            "filter must include NonToken"
                        );
                        assert!(
                            tf.controller
                                .as_ref()
                                .is_some_and(|c| matches!(c, ControllerRef::You)),
                            "filter must require controller=You"
                        );
                    }
                    other => panic!("expected Typed filter, got {other:?}"),
                }
            }
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// T2 (issue #6943) — the AST pin for Faerie Slumber Party's second
    /// sentence: "For each opponent who controlled a creature returned this
    /// way, you create two … tokens."
    ///
    /// CR 608.2c + CR 109.4: this counts PLAYERS on the possession axis. Before
    /// the fix the clause fell through to the bare `TrackedSetSize` fallback and
    /// counted the returned CREATURES instead — a silent wrong-answer misparse
    /// (9 creatures × 2 = 18 tokens instead of 3 opponents × 2 = 6).
    ///
    /// This is the paired POSITIVE that stops the anti-swallow negatives below
    /// from being vacuously satisfied by a fallback or an `Unimplemented`
    /// early-return: it proves the new arm actually fires on the real clause.
    #[test]
    fn for_each_opponent_who_controlled_a_creature_returned_this_way_counts_players() {
        let qty = parse_for_each_clause("opponent who controlled a creature returned this way")
            .expect("must parse");
        assert_eq!(
            qty,
            QuantityRef::PlayerCount {
                filter: PlayerFilter::TrackedSetPossessor {
                    relation: PlayerRelation::Opponent,
                    possession: PossessionAxis::Controller,
                    filter: TargetFilter::Typed(TypedFilter {
                        type_filters: vec![TypeFilter::Creature],
                        ..Default::default()
                    }),
                    // Derived from the producing effect's DESTINATION, which the
                    // parser cannot see — both "returned to hand" and "returned
                    // to the battlefield" print the same verb. `None` accepts
                    // every member and is strictly more robust than pinning a
                    // cause the parser would have to guess.
                    caused_by: None,
                },
            },
            "the possession-axis clause must count players, not the returned objects"
        );
    }

    /// T3 (issue #6943) anti-swallow — Paradoxical Outcome: "Draw a card for
    /// each card returned to your hand this way." Its clause has no
    /// "[population] who" prefix, so the new possession arm must not touch it;
    /// it stays the bare object-count `TrackedSetSize`.
    ///
    /// The realistic failure mode this guards is a SCANNING (non-anchored)
    /// implementation. The shipped one is anchored at `parse_player_population`
    /// → `tag("who ")`, so it structurally cannot reach this clause.
    #[test]
    fn paradoxical_outcome_card_returned_to_your_hand_this_way_stays_tracked_set_size() {
        let qty = parse_for_each_clause("card returned to your hand this way").expect("must parse");
        assert_eq!(
            qty,
            QuantityRef::TrackedSetSize,
            "a bare object-count 'returned this way' clause must be unaffected"
        );
    }

    /// T4 (issue #6943) anti-swallow — Revival Experiment: "You lose 3 life for
    /// each card returned this way." Same guard as T3 on the shortest form of
    /// the "returned" verb, where a scanning implementation would be most
    /// likely to over-match.
    #[test]
    fn revival_experiment_card_returned_this_way_stays_tracked_set_size() {
        let qty = parse_for_each_clause("card returned this way").expect("must parse");
        assert_eq!(
            qty,
            QuantityRef::TrackedSetSize,
            "a bare 'card returned this way' clause must be unaffected"
        );
    }

    /// CR 608.2c + CR 701.20b: "nonland card revealed this way" (Selvala,
    /// Explorer Returned parley) must emit `FilteredTrackedSetSize` with a
    /// nonland filter and no producer-action binding.
    #[test]
    fn nonland_card_revealed_this_way_uses_filtered_tracked_set_nonland() {
        let qty = parse_for_each_clause("nonland card revealed this way").expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize {
                filter, caused_by, ..
            } => {
                assert_eq!(caused_by, None, "revealed-this-way is action-agnostic");
                match *filter {
                    TargetFilter::Typed(ref tf) => {
                        assert!(
                            tf.type_filters
                                .contains(&TypeFilter::Non(Box::new(TypeFilter::Land))),
                            "filter must include NonLand; got {tf:?}"
                        );
                    }
                    other => panic!("expected Typed filter, got {other:?}"),
                }
            }
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 400.7j: Barrel Down Sokenzan — "twice the number of
    /// Mountains returned this way" must lower to `Multiply { 2, Ref(
    /// FilteredTrackedSetSize { Mountain, caused_by: None }) }`. The bounce
    /// landing-zone sibling of the destroyed/sacrificed path.
    #[test]
    fn twice_mountains_returned_this_way_multiplies_filtered_tracked_set() {
        let result =
            parse_event_context_quantity("twice the number of Mountains returned this way");
        let Some(QuantityExpr::Multiply { factor, inner }) = result else {
            panic!("expected Multiply, got {result:?}");
        };
        assert_eq!(factor, 2);
        match *inner {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::FilteredTrackedSetSize {
                        filter, caused_by, ..
                    },
            } => {
                assert_eq!(caused_by, None, "returned-this-way is action-agnostic");
                match *filter {
                    TargetFilter::Typed(ref tf) => assert_eq!(
                        tf.type_filters,
                        vec![TypeFilter::Subtype("Mountain".to_string())],
                        "filter must be the Mountain subtype"
                    ),
                    other => panic!("expected Typed Mountain filter, got {other:?}"),
                }
            }
            other => panic!("expected Ref(FilteredTrackedSetSize), got {other:?}"),
        }
    }

    /// CR 608.2c + CR 701.8a + CR 400.7j: Volcanic Eruption — "the number of
    /// Mountains put into a graveyard this way" (no arithmetic wrapper) must
    /// lower to a bare `Ref(FilteredTrackedSetSize { Mountain, None })`.
    #[test]
    fn mountains_put_into_graveyard_this_way_is_bare_filtered_tracked_set() {
        let result =
            parse_event_context_quantity("the number of Mountains put into a graveyard this way");
        let Some(QuantityExpr::Ref {
            qty:
                QuantityRef::FilteredTrackedSetSize {
                    filter, caused_by, ..
                },
        }) = result
        else {
            panic!("expected Ref(FilteredTrackedSetSize), got {result:?}");
        };
        assert_eq!(
            caused_by, None,
            "put-into-graveyard-this-way is action-agnostic"
        );
        match *filter {
            TargetFilter::Typed(ref tf) => assert_eq!(
                tf.type_filters,
                vec![TypeFilter::Subtype("Mountain".to_string())],
                "filter must be the Mountain subtype"
            ),
            other => panic!("expected Typed Mountain filter, got {other:?}"),
        }
    }

    /// NEGATIVE: a generic/typeless "card" must not restrict the tracked set —
    /// it stays unsupported (not a `FilteredTrackedSetSize`) so Builder's Bane
    /// and other generic-card phrasings don't silently count the whole set.
    #[test]
    fn cards_returned_this_way_is_not_filtered_tracked_set() {
        let result = parse_event_context_quantity("the number of cards returned this way");
        assert!(
            !matches!(
                result,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::FilteredTrackedSetSize { .. },
                })
            ),
            "generic 'card' must not become FilteredTrackedSetSize, got {result:?}"
        );
    }

    /// NEGATIVE (Builder's Bane guard): a controller-bearing prefix that leaves
    /// a `parse_type_phrase_folding` remainder must fail cleanly, not produce a
    /// FilteredTrackedSetSize.
    #[test]
    fn artifacts_they_controlled_put_into_graveyard_this_way_is_none() {
        let result = parse_event_context_quantity(
            "the number of artifacts they controlled that were put into a graveyard this way",
        );
        assert!(
            !matches!(
                result,
                Some(QuantityExpr::Ref {
                    qty: QuantityRef::FilteredTrackedSetSize { .. },
                })
            ),
            "controller-bearing prefix must not become a clean FilteredTrackedSetSize, got {result:?}"
        );
    }

    /// CR 701.26a: "tapped this way" names its producer action, so the count
    /// reads only the permanents that instruction or cost tapped.
    #[test]
    fn creatures_tapped_this_way_are_counted_by_cause() {
        let tapped = |qty: &QuantityRef| {
            matches!(
                qty,
                QuantityRef::FilteredTrackedSetSize {
                    filter,
                    caused_by: Some(ThisWayCause::Tapped),
                    destination: None,
                } if matches!(filter.as_ref(), TargetFilter::Typed(typed)
                    if typed.type_filters == [TypeFilter::Creature])
            )
        };
        // Burn at the Stake.
        let expr =
            parse_event_context_quantity("three times the number of creatures tapped this way");
        assert!(
            matches!(
                &expr,
                Some(QuantityExpr::Multiply { factor: 3, inner })
                    if matches!(inner.as_ref(), QuantityExpr::Ref { qty } if tapped(qty))
            ),
            "{expr:?}"
        );
        // Explosive Singularity.
        let qty = parse_for_each_clause("creature tapped this way");
        assert!(qty.as_ref().is_some_and(tapped), "{qty:?}");
        // No card counts permanents untapped this way; the nearest printed clause is
        // Devout Invocation's "for each creature tapped this way".
        let qty = parse_for_each_clause("creature untapped this way");
        assert!(!qty.as_ref().is_some_and(tapped), "{qty:?}");
    }

    /// NEGATIVE: the landing-zone combinator is bounce/graveyard only — a
    /// "revealed this way" phrase must not match (that is the reveal path's
    /// responsibility).
    #[test]
    fn parse_filtered_landing_zone_this_way_rejects_revealed() {
        assert_eq!(
            parse_filtered_landing_zone_this_way("nonland cards revealed this way"),
            None,
        );
    }

    /// Subtype-only filters must not collapse to plain `TrackedSetSize`; the
    /// parent destroy can move a wider set than the subtype named by the count.
    #[test]
    fn vampire_destroyed_this_way_uses_filtered_tracked_set() {
        let qty = parse_for_each_clause("vampire that was destroyed this way").expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize { filter, .. } => match *filter {
                TargetFilter::Typed(ref tf) => assert!(
                    tf.type_filters
                        .contains(&TypeFilter::Subtype("Vampire".to_string())),
                    "filter must preserve the Vampire subtype"
                ),
                other => panic!("expected Typed filter, got {other:?}"),
            },
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// CR 608.2c: Read the Runes — "for each card drawn this way"
    /// binds repeat count to the parent draw via `EventContextAmount`.
    #[test]
    fn card_drawn_this_way_uses_event_context_amount() {
        let (rest, qty) = nom_quantity::parse_for_each_clause_ref("card drawn this way").unwrap();
        assert!(rest.is_empty());
        assert_eq!(qty, QuantityRef::EventContextAmount);
    }

    /// CR 608.2c + CR 701.9a: "nonland card discarded this way" (Seasoned
    /// Pyromancer) must emit `FilteredTrackedSetSize` with a `[Card, NonLand]`
    /// filter, not the plain `TrackedSetSize` fallback. The filter must include
    /// `TypeFilter::Card` (every card type) and `Non(Land)`, and must NOT be
    /// narrowed to `TypeFilter::Permanent` — a discarded nonland INSTANT or
    /// SORCERY is still a nonland card and must be counted, so the token count
    /// equals every nonland card discarded (CR 701.9a).
    /// (Primary engine fix for issue #740 is in `ability_or_branch_references_tracked_set`.)
    #[test]
    fn nonland_card_discarded_this_way_uses_filtered_tracked_set_nonland() {
        let qty = parse_for_each_clause("nonland card discarded this way").expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize {
                filter, caused_by, ..
            } => {
                assert_eq!(
                    caused_by,
                    Some(crate::types::ability::ThisWayCause::Discarded),
                    "cause must be Discarded"
                );
                match *filter {
                    TargetFilter::Typed(ref tf) => {
                        assert!(
                            tf.type_filters
                                .contains(&TypeFilter::Non(Box::new(TypeFilter::Land))),
                            "filter must include NonLand; got {tf:?}"
                        );
                        // CR 701.9a: must NOT narrow to Permanent — a nonland
                        // instant/sorcery discarded by Seasoned Pyromancer counts.
                        assert!(
                            !tf.type_filters.contains(&TypeFilter::Permanent),
                            "filter must not exclude nonland instants/sorceries; got {tf:?}"
                        );
                    }
                    other => panic!("expected Typed filter, got {other:?}"),
                }
            }
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// CR 608.2c + CR 400.7 (#4697): "for each CREATURE card put into a graveyard
    /// this way" (Dread Summons) counts only the creature cards milled, not every
    /// card. The generic ref parser dropped the "creature" type and yielded the
    /// unfiltered `TrackedSetSize`; it must now be `FilteredTrackedSetSize`.
    #[test]
    fn creature_card_put_into_graveyard_this_way_uses_filtered_tracked_set() {
        let qty = parse_for_each_clause("creature card put into a graveyard this way")
            .expect("must parse");
        match qty {
            QuantityRef::FilteredTrackedSetSize { filter, .. } => match *filter {
                TargetFilter::Typed(ref tf) => assert!(
                    tf.type_filters.contains(&TypeFilter::Creature),
                    "filter must be Creature; got {tf:?}"
                ),
                other => panic!("expected Typed(Creature), got {other:?}"),
            },
            other => panic!("expected FilteredTrackedSetSize, got {other:?}"),
        }
    }

    /// CR 614.6: a bare "card put into a graveyard this way" counts every CARD in
    /// the tracked set that actually arrived in a graveyard — the card filter and
    /// the named destination, never the unfiltered `TrackedSetSize` (which would
    /// also count a card a replacement exiled instead).
    #[test]
    fn bare_card_put_into_graveyard_this_way_carries_the_graveyard_destination() {
        for clause in [
            "card put into a graveyard this way",
            "card put into your graveyard this way",
            "card put into their graveyard this way",
            "card put into its owner's graveyard this way",
        ] {
            let qty =
                parse_for_each_clause(clause).unwrap_or_else(|| panic!("{clause:?} must parse"));
            let QuantityRef::FilteredTrackedSetSize {
                filter,
                caused_by,
                destination,
            } = qty
            else {
                panic!("{clause:?}: expected FilteredTrackedSetSize, got {qty:?}");
            };
            assert_eq!(caused_by, None, "{clause:?}: action-agnostic");
            assert_eq!(destination, Some(Zone::Graveyard), "{clause:?}");
            assert_eq!(
                *filter,
                TargetFilter::Typed(TypedFilter::new(TypeFilter::Card)),
                "{clause:?}: counts cards"
            );
        }
    }

    /// CR 614.6 + CR 701.17c: the destination phrasings name the graveyard —
    /// singular ("a graveyard") and possessive ("their graveyard", Coerced
    /// Confession) — and keep the type filter.
    #[test]
    fn creature_card_put_into_graveyard_this_way_carries_the_graveyard_destination() {
        for clause in [
            "creature card put into a graveyard this way",
            "creature card put into their graveyard this way",
            "creature card that was put into your graveyard this way",
        ] {
            let qty =
                parse_for_each_clause(clause).unwrap_or_else(|| panic!("{clause:?} must parse"));
            let QuantityRef::FilteredTrackedSetSize {
                filter,
                caused_by,
                destination,
            } = qty
            else {
                panic!("{clause:?}: expected FilteredTrackedSetSize, got {qty:?}");
            };
            assert_eq!(caused_by, None, "{clause:?}");
            assert_eq!(destination, Some(Zone::Graveyard), "{clause:?}");
            assert_eq!(
                *filter,
                TargetFilter::Typed(TypedFilter::creature()),
                "{clause:?}"
            );
        }
    }

    /// CR 701.17c: "milled this way" names an ACTION, not a destination, so it
    /// keeps counting every milled card wherever it is now (the Locke-style
    /// reference to a milled card found in its public zone): bound to the
    /// `Milled` cause with no destination.
    #[test]
    fn creature_card_milled_this_way_names_no_destination() {
        let qty = parse_for_each_clause("creature card milled this way").expect("must parse");
        let QuantityRef::FilteredTrackedSetSize {
            filter,
            caused_by,
            destination,
        } = qty
        else {
            panic!("expected FilteredTrackedSetSize, got {qty:?}");
        };
        assert_eq!(caused_by, Some(ThisWayCause::Milled));
        assert_eq!(
            destination, None,
            "an action-named count has no destination"
        );
        assert_eq!(*filter, TargetFilter::Typed(TypedFilter::creature()));
    }

    /// CR 614.6: the landing-zone building block carries the graveyard
    /// destination too (Volcanic Eruption: a destroyed Mountain a replacement
    /// exiled was not "put into a graveyard"), while "returned" names none.
    #[test]
    fn landing_zone_this_way_carries_the_graveyard_destination_only() {
        let Some(QuantityRef::FilteredTrackedSetSize { destination, .. }) =
            parse_filtered_landing_zone_this_way("mountains put into a graveyard this way")
        else {
            panic!("expected FilteredTrackedSetSize");
        };
        assert_eq!(destination, Some(Zone::Graveyard));
        let Some(QuantityRef::FilteredTrackedSetSize { destination, .. }) =
            parse_filtered_landing_zone_this_way("mountains returned this way")
        else {
            panic!("expected FilteredTrackedSetSize");
        };
        assert_eq!(destination, None);
    }

    /// CR 406.6 + CR 614.1c: "for each instant and sorcery card exiled with it"
    /// (Murktide Regent's Delve ETB counter). The type-phrase prefix intersects
    /// the linked-exile set; `ExiledBySource.extract_in_zone()` is Exile, so the
    /// `ObjectCount` scans the exile zone rather than the battlefield default.
    /// Building-block test: any "<type> exiled with it" for-each count uses this
    /// path.
    #[test]
    fn for_each_typed_card_exiled_with_it_counts_linked_exile() {
        let qty =
            parse_for_each_clause("instant and sorcery card exiled with it").expect("must parse");
        let QuantityRef::ObjectCount { filter } = qty else {
            panic!("expected ObjectCount, got {qty:?}");
        };
        let TargetFilter::And { filters } = filter else {
            panic!("expected And filter, got {filter:?}");
        };
        assert!(
            filters.contains(&TargetFilter::ExiledBySource),
            "And must include ExiledBySource: {filters:?}"
        );
        assert!(
            filters.iter().any(|f| matches!(f, TargetFilter::Or { .. })),
            "instant-and-sorcery type union should be an Or branch: {filters:?}"
        );
    }

    #[test]
    fn total_toughness_of_creatures_you_controlled_exiled_this_way() {
        let qty = parse_quantity_ref(
            "the total toughness of creatures you controlled that were exiled this way",
        )
        .expect("composite quantity must parse");
        let expected = QuantityRef::PropertyAggregate(
            crate::types::ability::PropertyAggregate::new(
                AggregateFunction::Sum,
                ObjectProperty::Toughness,
                crate::types::ability::CardTypeSetSource::Objects {
                    filter: TargetFilter::And {
                        filters: vec![
                            TargetFilter::Typed(
                                TypedFilter::creature().controller(ControllerRef::You),
                            ),
                            TargetFilter::ExiledBySource,
                        ],
                    },
                },
            )
            .expect("statically valid property aggregate"),
        );
        assert_eq!(qty, expected);
    }

    // ===================================================================
    // Cluster-01: trailing "for each …" multiplier + spell-history cast-origin
    // + suspended-card primitive. CR 400.1 / CR 601.2a / CR 702.62b.
    // ===================================================================

    use crate::types::counter::CounterMatch;

    /// Extract the zone negated by a cast-origin `Not(InZone(zone))` property of a
    /// `Typed` spell-history filter ("from anywhere other than <zone>").
    fn not_in_zone_of(filter: &TargetFilter) -> Option<Zone> {
        let TargetFilter::Typed(typed) = filter else {
            return None;
        };
        typed.properties.iter().find_map(|p| match p {
            FilterProp::Not { prop } => match prop.as_ref() {
                FilterProp::InZone { zone } => Some(*zone),
                _ => None,
            },
            _ => None,
        })
    }

    // BLOCKER 2 proof: the exact noun-phrase string that the spell-history clause
    // helper reconstructs must yield the cast-origin `InAnyZone` filter.
    #[test]
    fn spell_history_filter_cast_origin_noun_phrase() {
        let filter = parse_spell_history_filter("spell from anywhere other than your hand")
            .expect("noun-phrase form must parse to a cast-origin filter");
        let zone = not_in_zone_of(&filter)
            .expect("filter must carry Not(InZone) for the cast-origin restriction");
        assert_eq!(
            zone,
            Zone::Hand,
            "cast-origin must be the negation of a cast from Hand (CR 400.11)"
        );
    }

    // Shared helper: mid-clause verb-phrase split + noun-phrase reconstruction.
    #[test]
    fn spell_history_clause_cast_origin() {
        let (scope, filter) = parse_spell_history_clause(
            "spell you've cast this turn from anywhere other than your hand",
            CountScope::Controller,
        )
        .expect("cast-origin spell-history clause must parse");
        assert_eq!(scope, CountScope::Controller);
        let filter = filter.expect("cast-origin clause must carry a filter");
        assert_eq!(
            not_in_zone_of(&filter),
            Some(Zone::Hand),
            "filter must carry Not(InZone(Hand))"
        );
    }

    #[test]
    fn spell_history_clause_bare_no_filter() {
        // Regression guard: the bare form keeps filter: None.
        assert_eq!(
            parse_spell_history_clause("spells you've cast this turn", CountScope::Controller),
            Some((CountScope::Controller, None)),
        );
    }

    #[test]
    fn spell_history_clause_event_player_pronouns_use_scoped_player() {
        for clause in [
            "spells they've cast this turn",
            "spells that player has cast this turn",
        ] {
            assert_eq!(
                parse_spell_history_clause(clause, CountScope::Controller),
                Some((CountScope::ScopedPlayer, None)),
                "{clause} must bind to the player named by the event context",
            );
        }
    }

    #[test]
    fn spell_history_clause_accepts_optional_this_turn_for_all_subject_forms() {
        for (with_suffix, without_suffix, expected_scope) in [
            (
                "spells they've cast this turn",
                "spells they've cast",
                CountScope::ScopedPlayer,
            ),
            (
                "spells that player has cast this turn",
                "spells that player has cast",
                CountScope::ScopedPlayer,
            ),
            (
                "spells you've cast this turn",
                "spells you've cast",
                CountScope::Owner,
            ),
            (
                "spells you cast this turn",
                "spells you cast",
                CountScope::Owner,
            ),
        ] {
            for clause in [with_suffix, without_suffix] {
                assert_eq!(
                    parse_spell_history_clause(clause, CountScope::Owner),
                    Some((expected_scope.clone(), None)),
                    "spell-history subject form must accept optional `this turn`: {clause:?}",
                );
            }
        }
    }

    #[test]
    fn spell_history_clause_filtered_event_player_pronoun_uses_scoped_player() {
        let (scope, filter) = parse_spell_history_clause(
            "noncreature spells they've cast this turn",
            CountScope::Controller,
        )
        .expect("filtered event-player spell history must parse");
        assert_eq!(scope, CountScope::ScopedPlayer);
        assert!(matches!(filter, Some(TargetFilter::Typed(ref filter))
            if filter.type_filters.contains(&TypeFilter::Non(Box::new(TypeFilter::Creature)))));
    }

    #[test]
    fn spell_history_clause_type_only_fallback() {
        let (scope, filter) =
            parse_spell_history_clause("instant you've cast this turn", CountScope::Controller)
                .expect("type-qualified spell-history clause must parse");
        assert_eq!(scope, CountScope::Controller);
        let filter = filter.expect("type-qualified clause must carry a filter");
        // Must be a typed Instant filter, not the cast-origin Not(InZone) shape.
        assert!(
            not_in_zone_of(&filter).is_none(),
            "type-only clause must not carry a cast-origin filter"
        );
        assert!(
            matches!(&filter, TargetFilter::Typed(t) if t.type_filters.contains(&TypeFilter::Instant)),
            "expected a typed Instant filter, got {filter:?}"
        );
    }

    // Finding-5 regression: a non-empty `tail` that is NOT the cast-origin
    // qualifier (an unrelated compound clause) must return `None` so later arms
    // get a chance — not `Some((scope, None))`, which would swallow the trailing
    // text and mis-quantify as a bare spell count.
    #[test]
    fn spell_history_clause_compound_tail_returns_none() {
        assert_eq!(
            parse_spell_history_clause(
                "spell you've cast this turn and each creature you control",
                CountScope::Controller,
            ),
            None,
            "an unrelated trailing clause must not be swallowed",
        );
    }

    // For-each arm: the multiplier clause routes through the shared helper.
    #[test]
    fn for_each_spell_cast_origin() {
        let qty =
            parse_for_each_clause("spell you've cast this turn from anywhere other than your hand")
                .expect("cast-origin for-each clause must parse");
        match qty {
            QuantityRef::SpellsCast {
                scope,
                filter,
                window: TurnWindow::ThisTurn,
            } => {
                assert_eq!(scope, CountScope::Controller);
                let filter = filter.expect("cast-origin clause must carry a filter");
                assert_eq!(
                    not_in_zone_of(&filter),
                    Some(Zone::Hand),
                    "filter must carry Not(InZone(Hand))"
                );
            }
            other => panic!("expected SpellsCast, got {other:?}"),
        }
    }

    #[test]
    fn for_each_spell_bare_no_filter() {
        assert_eq!(
            parse_for_each_clause("spell you've cast this turn"),
            Some(QuantityRef::SpellsCast {
                scope: CountScope::Controller,
                filter: None,
                window: TurnWindow::ThisTurn,
            }),
        );
    }

    // Suspended-card primitive (CR 702.62b): exile + suspend + owned{you} + time counter.
    #[test]
    fn for_each_suspended_card_you_own() {
        let qty = parse_for_each_clause("suspended card you own")
            .expect("suspended-card clause must parse");
        let QuantityRef::ObjectCount { filter } = qty else {
            panic!("expected ObjectCount, got {qty:?}");
        };
        let TargetFilter::Typed(typed) = &filter else {
            panic!("expected a Typed filter, got {filter:?}");
        };
        assert!(
            typed
                .properties
                .contains(&FilterProp::InZone { zone: Zone::Exile }),
            "must require exile zone (CR 702.62b)"
        );
        assert!(
            typed.properties.contains(&FilterProp::HasKeywordKind {
                value: KeywordKind::Suspend,
            }),
            "must require suspend keyword (CR 702.62b)"
        );
        assert!(
            typed.properties.contains(&FilterProp::Owned {
                controller: ControllerRef::You,
            }),
            "must require ownership by the controller"
        );
        assert!(
            typed.properties.contains(&FilterProp::Counters {
                counters: CounterMatch::OfType(CounterType::Time),
                comparator: Comparator::GE,
                count: QuantityExpr::Fixed { value: 1 },
            }),
            "must require at least one time counter (CR 702.62b)"
        );
    }

    // CR 702.62b: the shared `suspended_card_filter` building block is owner-
    // parameterized — `Some(You)` for "a suspended card you own" (Amy Pond),
    // `Some(Opponent)` for other ownership scopes, and `None` for "any player's
    // suspended card" (no ownership restriction).
    #[test]
    fn suspended_card_filter_is_owner_parameterized() {
        use crate::types::counter::{CounterMatch, CounterType};
        for owner in [
            Some(ControllerRef::You),
            Some(ControllerRef::Opponent),
            None,
        ] {
            let TargetFilter::Typed(tf) = suspended_card_filter(owner.clone()) else {
                panic!("expected a Typed filter for owner {owner:?}");
            };
            assert!(
                tf.properties
                    .contains(&FilterProp::InZone { zone: Zone::Exile }),
                "owner {owner:?}: must require exile zone"
            );
            assert!(
                tf.properties.contains(&FilterProp::HasKeywordKind {
                    value: KeywordKind::Suspend,
                }),
                "owner {owner:?}: must require Suspend keyword"
            );
            // Check the counter requirement BEFORE the ownership match so that
            // `owner` is not moved before this final assert.
            assert!(
                tf.properties.contains(&FilterProp::Counters {
                    counters: CounterMatch::OfType(CounterType::Time),
                    comparator: Comparator::GE,
                    count: QuantityExpr::Fixed { value: 1 },
                }),
                "owner {owner:?}: must require at least one time counter (CR 702.62b)"
            );
            // Ownership check: `if let` moves `owner`, so it must come last.
            // Clone `o` into the `contains` argument so the format string can
            // still borrow it for the failure message.
            if let Some(o) = owner {
                assert!(
                    tf.properties.contains(&FilterProp::Owned {
                        controller: o.clone()
                    }),
                    "owner {o:?}: must require ownership by that player"
                );
            } else {
                assert!(
                    !tf.properties
                        .iter()
                        .any(|p| matches!(p, FilterProp::Owned { .. })),
                    "owner None: must NOT restrict by ownership"
                );
            }
        }
    }

    // Rose Tyler's compound: "suspended card you own and each other permanent you
    // control with a time counter on it" → Sum of two ObjectCounts.
    #[test]
    fn for_each_expr_rose_tyler_compound_sums_two_counts() {
        let expr = parse_for_each_clause_expr(
            "suspended card you own and each other permanent you control with a time counter on it",
        )
        .expect("compound for-each clause must parse");
        match expr {
            QuantityExpr::Sum { exprs } => {
                assert_eq!(
                    exprs.len(),
                    2,
                    "expected two summed object counts, got {exprs:?}"
                );
                assert!(
                    exprs.iter().all(|t| matches!(
                        t,
                        QuantityExpr::Ref {
                            qty: QuantityRef::ObjectCount { .. }
                        }
                    )),
                    "both terms must be ObjectCount, got {exprs:?}"
                );
            }
            other => panic!("expected Sum of two ObjectCounts, got {other:?}"),
        }
    }

    // CDA arm (MATERIAL GAP proof): "the number of spells … from …".
    #[test]
    fn cda_spells_cast_this_turn_cast_origin() {
        let expr = parse_cda_quantity(
            "the number of spells you've cast this turn from anywhere other than your hand",
        )
        .expect("cast-origin CDA spell-history clause must parse");
        match expr {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::SpellsCast {
                        scope,
                        filter,
                        window: TurnWindow::ThisTurn,
                    },
            } => {
                assert_eq!(scope, CountScope::Controller);
                let filter = filter.expect("cast-origin clause must carry a filter");
                assert_eq!(
                    not_in_zone_of(&filter),
                    Some(Zone::Hand),
                    "filter must carry Not(InZone(Hand))"
                );
            }
            other => panic!("expected SpellsCast ref, got {other:?}"),
        }
    }

    #[test]
    fn cda_spells_cast_this_turn_cast_origin_qualifier_before_time() {
        // CR 601.2a + CR 400.1: the cast-origin qualifier and the "this turn"
        // timing window are independent axes and may appear in either order.
        // Impending Flux uses qualifier-then-time ("…cast from anywhere other than
        // your hand this turn"); the count must bind identically to the
        // time-then-qualifier order above.
        let expr = parse_cda_quantity(
            "the number of spells you've cast from anywhere other than your hand this turn",
        )
        .expect("qualifier-then-time cast-origin clause must parse");
        match expr {
            QuantityExpr::Ref {
                qty:
                    QuantityRef::SpellsCast {
                        scope,
                        filter,
                        window: TurnWindow::ThisTurn,
                    },
            } => {
                assert_eq!(scope, CountScope::Controller);
                let filter = filter.expect("cast-origin clause must carry a filter");
                assert_eq!(
                    not_in_zone_of(&filter),
                    Some(Zone::Hand),
                    "filter must carry Not(InZone(Hand))"
                );
            }
            other => panic!("expected SpellsCast ref, got {other:?}"),
        }
    }

    #[test]
    fn cda_spells_cast_this_turn_bare_no_filter() {
        assert_eq!(
            parse_cda_quantity("the number of spells you've cast this turn"),
            Some(QuantityExpr::Ref {
                qty: QuantityRef::SpellsCast {
                    scope: CountScope::Controller,
                    filter: None,
                    window: TurnWindow::ThisTurn,
                },
            }),
        );
    }

    /// CR 107.1: "one plus the number of creature cards in your graveyard" (Klaw)
    /// composes via integer arithmetic to `Offset { offset: 1, inner: Ref(ZoneCardCount) }`.
    #[test]
    fn cda_offset_plus_zone_card_count() {
        let got = parse_cda_quantity("one plus the number of creature cards in your graveyard");
        let Some(QuantityExpr::Offset { inner, offset }) = got else {
            panic!("expected Offset, got {got:?}");
        };
        assert_eq!(offset, 1);
        assert_eq!(
            *inner,
            QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: vec![TypeFilter::Creature],
                    filter: None,
                    scope: CountScope::Controller,
                },
            }
        );
    }

    /// CR 107.1b: "one minus the number of creature cards in your graveyard"
    /// generalizes to `Offset { offset: 1, inner: Multiply { -1, Ref(...) } }`,
    /// proving the minus form negates the inner via the existing Multiply variant
    /// (no new variant). A negative result is clamped to 0 at resolution.
    #[test]
    fn cda_offset_minus_zone_card_count() {
        let got = parse_cda_quantity("one minus the number of creature cards in your graveyard");
        let Some(QuantityExpr::Offset { inner, offset }) = got else {
            panic!("expected Offset, got {got:?}");
        };
        assert_eq!(offset, 1);
        let QuantityExpr::Multiply { factor, inner } = *inner else {
            panic!("expected Multiply inner, got {inner:?}");
        };
        assert_eq!(factor, -1);
        assert_eq!(
            *inner,
            QuantityExpr::Ref {
                qty: QuantityRef::ZoneCardCount {
                    zone: ZoneRef::Graveyard,
                    card_types: vec![TypeFilter::Creature],
                    filter: None,
                    scope: CountScope::Controller,
                },
            }
        );
    }

    // --- CDA counted-quantity refs (Control Win Condition, Subgoyf) ---

    fn ref_of(qty: QuantityRef) -> Option<QuantityExpr> {
        Some(QuantityExpr::Ref { qty })
    }

    /// CR 500: Control Win Condition — "the number of turns you've taken this
    /// game" resolves to the per-player `TurnsTaken` ref (parser gap before this
    /// change: the CDA path had no "turns you've taken" arm).
    #[test]
    fn cda_turns_taken_this_game_is_turns_taken_ref() {
        assert_eq!(
            parse_cda_quantity("the number of turns you've taken this game"),
            ref_of(QuantityRef::TurnsTaken)
        );
        // "you have taken" and the missing "this game" tail both still parse.
        assert_eq!(
            parse_cda_quantity("the number of turns you have taken"),
            ref_of(QuantityRef::TurnsTaken)
        );
    }

    /// Negative: "the number of turns" with no possessor must NOT be read as
    /// TurnsTaken — the "you've/you have taken" possessor is load-bearing.
    #[test]
    fn cda_turns_without_possessor_is_not_turns_taken() {
        assert_ne!(
            parse_cda_quantity("the number of turns"),
            ref_of(QuantityRef::TurnsTaken)
        );
    }

    /// CR 205.3 + CR 604.3: Subgoyf's full quantity tail — "the number of
    /// different subtypes other than creature types among cards in all
    /// graveyards" → `DistinctSubtypes { Zone{Graveyard, All}, CreatureTypes }`.
    #[test]
    fn cda_distinct_subtypes_among_all_graveyards() {
        assert_eq!(
            parse_cda_quantity(
                "the number of different subtypes other than creature types among cards in all graveyards"
            ),
            ref_of(QuantityRef::DistinctSubtypes {
                source: CardTypeSetSource::Zone {
                    zone: ZoneRef::Graveyard,
                    scope: CountScope::All,
                },
                exclude: SubtypeExclusion::CreatureTypes,
                restrict: None,
            })
        );
    }

    /// Negative: "different subtypes among ..." WITHOUT the "other than creature
    /// types" rider parses with `exclude: None`, not `CreatureTypes`.
    #[test]
    fn cda_distinct_subtypes_without_rider_excludes_nothing() {
        assert_eq!(
            parse_cda_quantity("the number of different subtypes among cards in all graveyards"),
            ref_of(QuantityRef::DistinctSubtypes {
                source: CardTypeSetSource::Zone {
                    zone: ZoneRef::Graveyard,
                    scope: CountScope::All,
                },
                exclude: SubtypeExclusion::None,
                restrict: None,
            })
        );
    }

    /// CR 205.3 scope cut: unprinted category heads fail closed — "land types"
    /// and "artifact types" have no producer (only the attested creature /
    /// planeswalker heads bind) and must stay `None`. Reach-guard: the P2/R4
    /// positives pass in the same run.
    #[test]
    fn cda_unprinted_category_heads_fail_closed() {
        assert_eq!(
            parse_cda_quantity("the number of land types among lands you control"),
            None
        );
        assert_eq!(
            parse_cda_quantity("the number of artifact types among artifacts you control"),
            None
        );
    }

    /// Negative: the sibling "card types among cards in ..." phrase must still
    /// route to `DistinctCardTypes` — the new subtype arm does not steal it.
    #[test]
    fn cda_card_types_still_distinct_card_types() {
        assert_eq!(
            parse_cda_quantity("the number of card types among cards in all graveyards"),
            ref_of(QuantityRef::DistinctCardTypes {
                source: CardTypeSetSource::Zone {
                    zone: ZoneRef::Graveyard,
                    scope: CountScope::All,
                },
            })
        );
    }

    /// Honest gaps: sacrificed-Forest-style ETB snapshots (which would need a
    /// live recount that reads 0) and flavor-text CDA tails have no live ref
    /// and MUST remain `None` (no green-wash). Minion of the Wastes is NOT in
    /// this class: its "life paid" ref is a pre-entry `ChosenNumber` LATCH
    /// (correct by construction, not a live recount), so it parses below.
    #[test]
    fn cda_gapped_cards_remain_unparsed() {
        // Graveyard Busybody — "cards with flavor text in your graveyards"
        assert_eq!(
            parse_cda_quantity("the number of cards with flavor text in your graveyards"),
            None
        );
        // Wood Elemental — "Forests sacrificed as it entered" (ETB snapshot)
        assert_eq!(
            parse_cda_quantity("the number of Forests sacrificed as it entered"),
            None
        );
        // Minion of the Wastes — "the life paid as it entered" (pre-entry latch)
        assert_eq!(
            parse_cda_quantity("the life paid as it entered"),
            ref_of(QuantityRef::ChosenNumber)
        );
    }

    /// CR 402.1 + CR 109.5 (issue #5637): "for each opponent who has one or fewer
    /// cards in hand" (Bandit's Talent's level-3 draw) must lower to a `PlayerCount`
    /// over opponents whose hand size is `LE 1` — not drop the dynamic quantity and
    /// draw a flat 1. The strict "or fewer" direction lowers to `Comparator::LE`.
    #[test]
    fn for_each_opponent_hand_size_or_fewer_lowers_to_le_player_count() {
        assert_eq!(
            parse_for_each_clause("opponent who has one or fewer cards in hand"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::HandSize {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::LE,
                    value: Box::new(QuantityExpr::Fixed { value: 1 }),
                },
            })
        );
    }

    /// CR 402.1: the symmetric "or more" direction on the same "who has/have …
    /// cards in hand" clause lowers to `Comparator::GE`, proving the comparator is
    /// carried per direction (class coverage, not a single-card LE special case).
    #[test]
    fn for_each_opponent_hand_size_or_more_lowers_to_ge_player_count() {
        assert_eq!(
            parse_for_each_clause("opponent who has three or more cards in hand"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::HandSize {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 3 }),
                },
            })
        );
    }

    /// Regression: the pre-existing "who drew N or more cards this turn" count
    /// clause (Smuggler's Share class) still lowers to `GE` after the `map` adapter
    /// threading — the comparator generalization must not disturb the GE-only
    /// count-style predicates.
    #[test]
    fn for_each_opponent_cards_drawn_still_lowers_to_ge() {
        assert_eq!(
            parse_for_each_clause("opponent who drew two or more cards this turn"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::Opponent,
                    attr: Box::new(QuantityRef::CardsDrawnThisTurn {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 2 }),
                },
            })
        );
    }

    /// CR 404.1: "graveyard with seven or more cards in it" (Master's
    /// Councillors: "This creature gets +2/+0 for each graveyard with seven
    /// or more cards in it.") lowers to a `PlayerCount{PlayerAttribute}`
    /// census over EVERY player (`PlayerRelation::All`, not `Opponent`) whose
    /// graveyard size is at least 7 — the zone-noun-headed sibling of the
    /// "opponent(s) with N or more cards in hand" class above.
    #[test]
    fn for_each_graveyard_size_lowers_to_all_players_player_count() {
        assert_eq!(
            parse_for_each_clause("graveyard with seven or more cards in it"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::All,
                    attr: Box::new(QuantityRef::GraveyardSize {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 7 }),
                },
            })
        );
    }

    /// Digit-form numeral ("7") parses identically to the word form ("seven")
    /// — proving `nom_primitives::parse_number` handles both, not just the
    /// literal card text.
    #[test]
    fn for_each_graveyard_size_accepts_digit_numeral() {
        assert_eq!(
            parse_for_each_clause("graveyard with 7 or more cards in it"),
            Some(QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::All,
                    attr: Box::new(QuantityRef::GraveyardSize {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 7 }),
                },
            })
        );
    }

    /// Master's Councillors' full static-ability line parses into a dynamic
    /// P/T modification (not a frozen fixed +2/+0) scaled by the graveyard
    /// census above, via the shared `push_dynamic_pt_modifications` /
    /// `scale_pt_quantity` building block ("+2/+0 for each X" →
    /// `AddDynamicPower(Multiply(2, X))`, toughness delta 0 emits no
    /// `AddDynamicToughness`). Asserts zero `Effect::Unimplemented` residue —
    /// this line must no longer be swallowed by the `DynamicQty` gap
    /// detector.
    #[test]
    fn masters_councillors_static_gets_dynamic_power_for_graveyard_census() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::ContinuousModification;

        let text = "Vigilance\nThis creature gets +2/+0 for each graveyard with seven or more cards in it.\nWhenever you draw your second card each turn, target player mills three cards. (They put the top three cards of their library into their graveyard.)";
        let parsed = parse_oracle_text(text, "Master's Councillors", &[], &[], &[]);

        assert!(
            parsed.parse_warnings.is_empty(),
            "expected zero swallowed clauses, got {:?}",
            parsed.parse_warnings
        );

        let expected_census = QuantityExpr::Ref {
            qty: QuantityRef::PlayerCount {
                filter: PlayerFilter::PlayerAttribute {
                    relation: PlayerRelation::All,
                    attr: Box::new(QuantityRef::GraveyardSize {
                        player: PlayerScope::ScopedPlayer,
                    }),
                    comparator: Comparator::GE,
                    value: Box::new(QuantityExpr::Fixed { value: 7 }),
                },
            },
        };
        let expected_power = QuantityExpr::Multiply {
            factor: 2,
            inner: Box::new(expected_census),
        };

        let pt_static = parsed
            .statics
            .iter()
            .find(|def| {
                def.modifications
                    .iter()
                    .any(|m| matches!(m, ContinuousModification::AddDynamicPower { .. }))
            })
            .unwrap_or_else(|| {
                panic!(
                    "expected a static with AddDynamicPower, got {:?}",
                    parsed.statics
                )
            });

        assert_eq!(
            pt_static.modifications,
            vec![ContinuousModification::AddDynamicPower {
                value: expected_power,
            }],
            "expected ONLY a dynamic +2/+0-per-graveyard power modification (toughness delta \
             is 0, so no AddToughness/AddDynamicToughness should be emitted)"
        );

        // No Effect::Unimplemented anywhere in the parsed abilities/triggers.
        for effect in parsed
            .triggers
            .iter()
            .filter_map(|t| t.execute.as_ref())
            .map(|exec| exec.effect.as_ref())
        {
            assert!(
                !matches!(effect, crate::types::ability::Effect::Unimplemented { .. }),
                "unexpected Effect::Unimplemented in trigger: {effect:?}"
            );
        }
    }
    // -----------------------------------------------------------------------
    // CR 107.3c + CR 701.9a + CR 701.17a + CR 404.1 + CR 111.7: "the number of
    // cards [that were] put into your graveyard from your hand or library this
    // turn" (Welcome the Dead).
    // -----------------------------------------------------------------------

    const WELCOME_POSITIVE: &str =
        "the number of cards that were put into your graveyard from your hand or library this turn";

    fn put_into_graveyard_ref(from: Zone, type_filter: Option<TypeFilter>) -> QuantityExpr {
        let base = match type_filter {
            Some(tf) => TypedFilter::new(tf),
            None => TypedFilter::default(),
        };
        QuantityExpr::Ref {
            qty: QuantityRef::ZoneChangeCountThisTurn {
                from: Some(from),
                to: Some(Zone::Graveyard),
                filter: TargetFilter::Typed(base.properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::You,
                    },
                    FilterProp::NonToken,
                ])),
            },
        }
    }

    fn where_x(text: &str) -> Option<QuantityExpr> {
        crate::parser::oracle_effect::parse_where_x_quantity_expression(text)
    }

    #[test]
    fn put_into_graveyard_hand_or_library_builds_sum_of_origins() {
        let expected = QuantityExpr::Sum {
            exprs: vec![
                put_into_graveyard_ref(Zone::Hand, None),
                put_into_graveyard_ref(Zone::Library, None),
            ],
        };
        assert_eq!(parse_cda_quantity(WELCOME_POSITIVE), Some(expected.clone()));
        assert_eq!(where_x(WELCOME_POSITIVE), Some(expected));
    }

    #[test]
    fn put_into_graveyard_single_origin_collapses_to_ref() {
        for phrase in [
            "the number of cards put into your graveyard from your library this turn",
            "the number of cards that were put into your graveyard from your library this turn",
            "the number of card that was put into your graveyard from your library this turn",
        ] {
            assert_eq!(
                parse_cda_quantity(phrase),
                Some(put_into_graveyard_ref(Zone::Library, None)),
                "{phrase:?}"
            );
            // Single owner: the legacy ref parser stays "from anywhere" only.
            assert!(
                nom_quantity::parse_quantity_ref(phrase).is_err(),
                "{phrase:?} must be owned by the zone-list combinator only"
            );
        }
    }

    #[test]
    fn put_into_graveyard_origin_forms_agree_and_type_narrows() {
        assert_eq!(
            parse_cda_quantity(
                "the number of creature cards that were put into your graveyard from your hand this turn"
            ),
            Some(put_into_graveyard_ref(Zone::Hand, Some(TypeFilter::Creature)))
        );
        // Existing "from anywhere" form is unchanged, plus the new "that were".
        for phrase in [
            "the number of cards put into your graveyard from anywhere this turn",
            "the number of cards that were put into your graveyard from anywhere this turn",
        ] {
            let Some(QuantityExpr::Ref {
                qty: QuantityRef::ZoneChangeCountThisTurn { from, .. },
            }) = parse_cda_quantity(phrase)
            else {
                panic!("{phrase:?} should parse to a ZoneChangeCountThisTurn ref");
            };
            assert_eq!(from, None, "{phrase:?}");
        }
    }

    /// Hostile sentences. Each decline is paired with the positive control so a
    /// broken harness cannot make every row vacuously `None`.
    #[test]
    fn put_into_graveyard_hostile_variants_decline() {
        assert!(where_x(WELCOME_POSITIVE).is_some(), "positive control");
        for phrase in [
            "the number of cards that were put into your graveyard from your graveyard this turn",
            "the number of cards that were put into your graveyard from the battlefield or your hand this turn",
            "the number of cards that were put into your graveyard from your hand and library this turn",
            "the number of cards that were put into your graveyard from your hand or your hand this turn",
            "the number of cards that were put into your graveyard from their hand or library this turn",
            "the number of cards that were put into your graveyard from your hand or library last turn",
            "the number of cards that were put into your graveyard from your hand or library",
            "the number of cards that were put into your graveyard from your hand or library this turn and exile",
            "the number of cards that were put into your graveyard from your hand or library this turn this game",
            "when the number of cards that were put into your graveyard from your hand or library this turn",
            "the number of cards that were put into an opponent's graveyard from your hand or library this turn",
            "the number of cards that were put into their graveyard from your hand or library this turn",
            "the number of cards that were put into your graveyard from your hand or exile this turn",
            "the number of cards that were put into your graveyard from your hand, library, or exile this turn",
            "the number of frobnicated cards that were put into your graveyard from your hand or library this turn",
        ] {
            assert_eq!(where_x(phrase), None, "where-X must decline {phrase:?}");
            assert_eq!(
                parse_cards_put_into_graveyard_from_zones_quantity(phrase)
                    .ok()
                    .filter(|(rest, _)| rest.is_empty()),
                None,
                "combinator must decline {phrase:?}"
            );
        }
    }

    // ── Counter counts: the wildcard object reading is gone (CR 122.1) and the
    // context-aware counter census binds anaphoric controllers (CR 109.5).

    #[test]
    fn for_each_counter_clause_with_an_unparsed_object_fails_closed() {
        // Reach guard: Deepwood Denizen's population clause parses.
        assert!(matches!(
            parse_for_each_clause("+1/+1 counter on creatures you control"),
            Some(QuantityRef::CountersOnObjects { .. })
        ));
        // Ulasht's conjoined tail is two clauses, not one counter-on-self count.
        assert_eq!(
            parse_for_each_clause(
                "other red creature you control and a +1/+1 counter on it for each other \
                 green creature you control"
            ),
            None
        );
        // A cost-paid object has no counter-count reading here.
        assert_eq!(
            parse_for_each_clause("+1/+1 counter on the sacrificed creature"),
            None
        );
    }

    #[test]
    fn for_each_multi_word_named_counter_on_self() {
        assert_eq!(
            parse_for_each_clause("acquired taste counter on this artifact"),
            Some(QuantityRef::CountersOn {
                scope: ObjectScope::Source,
                counter_type: Some(CounterType::Generic("acquired taste".to_string())),
            })
        );
    }

    #[test]
    fn number_of_counters_on_creatures_they_control_binds_the_context_player() {
        let text = "the number of +1/+1 counters on creatures they control";
        let mut defending = ParseContext {
            relative_player_scope: Some(ControllerRef::DefendingPlayer {
                reading: AttackRelationReading::Current,
            }),
            ..Default::default()
        };
        assert_eq!(
            parse_quantity_ref_with_context(text, &mut defending),
            Some(QuantityRef::CountersOnObjects {
                counter_type: Some(CounterType::Plus1Plus1),
                filter: TargetFilter::Typed(TypedFilter::creature().controller(
                    ControllerRef::DefendingPlayer {
                        reading: AttackRelationReading::Current
                    }
                )),
            })
        );
        assert_eq!(
            parse_quantity_ref_with_context(text, &mut ParseContext::default()),
            None
        );
        // An optional actor is not a controller antecedent.
        let mut acting = ParseContext {
            actor: Some(ControllerRef::Opponent),
            ..Default::default()
        };
        assert_eq!(parse_quantity_ref_with_context(text, &mut acting), None);
        acting.relative_player_scope = Some(ControllerRef::DefendingPlayer {
            reading: AttackRelationReading::Current,
        });
        assert_eq!(
            parse_quantity_ref_with_context(text, &mut acting),
            Some(QuantityRef::CountersOnObjects {
                counter_type: Some(CounterType::Plus1Plus1),
                filter: TargetFilter::Typed(TypedFilter::creature().controller(
                    ControllerRef::DefendingPlayer {
                        reading: AttackRelationReading::Current
                    }
                )),
            })
        );
        // "the total number of" heads the same census.
        assert_eq!(
            parse_quantity_ref_with_context(
                "the total number of +1/+1 counters on creatures they control",
                &mut ParseContext {
                    relative_player_scope: Some(ControllerRef::DefendingPlayer {
                        reading: AttackRelationReading::Current
                    }),
                    ..Default::default()
                },
            ),
            Some(QuantityRef::CountersOnObjects {
                counter_type: Some(CounterType::Plus1Plus1),
                filter: TargetFilter::Typed(TypedFilter::creature().controller(
                    ControllerRef::DefendingPlayer {
                        reading: AttackRelationReading::Current
                    }
                )),
            })
        );
    }

    #[test]
    fn counter_census_reads_the_same_under_a_carried_context() {
        // The context-aware census carries the caller's context. A phrase
        // with no anaphor reads identically under a populated context and a
        // fresh one.
        for text in [
            "time counters among permanents you control",
            "counters on permanents you control",
            "+1/+1 counters on other creatures you control",
        ] {
            let fresh =
                nom_quantity::parse_counters_on_population(text, Some(ControllerRef::ScopedPlayer));
            let mut carried = ParseContext {
                card_name: Some("Kate Stewart".to_string()),
                in_trigger: true,
                subject: Some(TargetFilter::Typed(TypedFilter::creature())),
                actor: Some(ControllerRef::You),
                relative_player_scope: Some(ControllerRef::ScopedPlayer),
                ..Default::default()
            };
            let with_ctx = nom_quantity::parse_counters_on_population_with_ctx(text, &mut carried);
            assert!(fresh.is_ok(), "reach guard: {text:?} must parse");
            assert_eq!(with_ctx, fresh, "{text:?}");
        }
    }

    // -----------------------------------------------------------------------
    // CR 107.3c + CR 701.17a + CR 400.7 + CR 404.1 + CR 115.1a:
    // "the number of cards [that were] put into target player's graveyard from
    // their hand or library this turn" (Cruel Calculations).
    // -----------------------------------------------------------------------

    const CRUEL_POSITIVE: &str =
        "the number of cards that were put into target player's graveyard from their library this turn";

    fn put_into_target_player_graveyard_ref(
        from: Zone,
        type_filter: Option<TypeFilter>,
    ) -> QuantityExpr {
        let base = match type_filter {
            Some(tf) => TypedFilter::new(tf),
            None => TypedFilter::default(),
        };
        QuantityExpr::Ref {
            qty: QuantityRef::ZoneChangeCountThisTurn {
                from: Some(from),
                to: Some(Zone::Graveyard),
                filter: TargetFilter::Typed(base.properties(vec![
                    FilterProp::Owned {
                        controller: ControllerRef::TargetPlayer,
                    },
                    FilterProp::NonToken,
                ])),
            },
        }
    }

    #[test]
    fn discarded_for_each_reader_does_not_bind_a_printed_color_choice() {
        // Synthetic grammar discriminator: the discarded type-reader context
        // cannot publish the chooser it would need for IsChosenColor.
        let ctx = ParseContext {
            relative_player_scope: Some(ControllerRef::Opponent),
            chosen_color_qualifier: ChosenColorQualifierScope::ChainBound,
            ..Default::default()
        };
        assert_eq!(
            parse_for_each_clause_with_context(
                "creatures they control of the color of your choice",
                &ctx,
            ),
            None,
        );
        assert_eq!(ctx.pending_printed_color_choice, None);
        assert_eq!(
            parse_for_each_clause_with_context("creatures they control", &ctx),
            Some(QuantityRef::ObjectCount {
                filter: TargetFilter::Typed(
                    TypedFilter::creature().controller(ControllerRef::Opponent)
                ),
            }),
            "reach guard: discarding chooser authority must preserve the player binder",
        );
    }

    #[test]
    fn counter_census_carries_and_commits_the_callers_chain_context() {
        // CR 105.4 + CR 608.2c: the census reads its population under the
        // CALLER's context, not a fresh one. Only an effect-chain context
        // (`ChainBound`) may consume the printed "of the color of your choice"
        // qualifier, and the pending colour choice it records must reach that
        // caller. "they control" makes the context-free reading decline, so the
        // phrase reaches the context-aware census.
        let text =
            "the number of +1/+1 counters on creatures they control of the color of your choice";
        let mut chain = ParseContext {
            relative_player_scope: Some(ControllerRef::Opponent),
            chosen_color_qualifier: ChosenColorQualifierScope::ChainBound,
            ..Default::default()
        };
        assert_eq!(
            parse_quantity_ref_with_context(text, &mut chain),
            Some(QuantityRef::CountersOnObjects {
                counter_type: Some(CounterType::Plus1Plus1),
                filter: TargetFilter::Typed(
                    TypedFilter::creature()
                        .controller(ControllerRef::Opponent)
                        .properties(vec![FilterProp::CHOSEN_COLOR])
                ),
            })
        );
        assert_eq!(
            chain.pending_printed_color_choice,
            Some(ChoiceType::color()),
            "the chooser request is committed to the caller's context"
        );
        assert_eq!(
            chain.relative_player_scope,
            Some(ControllerRef::Opponent),
            "the census preserves the caller's player antecedent"
        );

        // The same phrase under an unbound context leaves the qualifier
        // unconsumed, so the census declines it rather than stamping a
        // chooser-less colour filter.
        let mut unbound = ParseContext {
            relative_player_scope: Some(ControllerRef::Opponent),
            ..Default::default()
        };
        assert_eq!(parse_quantity_ref_with_context(text, &mut unbound), None);
        assert_eq!(unbound.pending_printed_color_choice, None);
    }

    #[test]
    fn put_into_target_player_graveyard_single_origin_collapses_to_ref() {
        let expected = put_into_target_player_graveyard_ref(Zone::Library, None);
        for phrase in [
            CRUEL_POSITIVE,
            "the number of cards put into target player's graveyard from their library this turn",
        ] {
            assert_eq!(
                parse_cda_quantity(phrase),
                Some(expected.clone()),
                "{phrase:?}"
            );
            assert_eq!(where_x(phrase), Some(expected.clone()), "{phrase:?}");
        }
    }

    #[test]
    fn put_into_target_player_graveyard_hand_or_library_builds_sum() {
        let expected = QuantityExpr::Sum {
            exprs: vec![
                put_into_target_player_graveyard_ref(Zone::Hand, None),
                put_into_target_player_graveyard_ref(Zone::Library, None),
            ],
        };
        for phrase in [
            "the number of cards that were put into target player's graveyard from their hand or library this turn",
            "the number of cards that were put into target player's graveyard from their hand or their library this turn",
        ] {
            assert_eq!(parse_cda_quantity(phrase), Some(expected.clone()), "{phrase:?}");
            assert_eq!(where_x(phrase), Some(expected.clone()), "{phrase:?}");
        }
    }

    #[test]
    fn put_into_target_player_graveyard_type_narrows() {
        assert_eq!(
            parse_cda_quantity(
                "the number of creature cards that were put into target player's graveyard from their hand this turn"
            ),
            Some(put_into_target_player_graveyard_ref(
                Zone::Hand,
                Some(TypeFilter::Creature)
            ))
        );
    }

    /// Hostile sentences. Each decline is paired with the positive control so a
    /// broken harness cannot make every row vacuously `None`.
    #[test]
    fn put_into_target_player_graveyard_hostile_variants_decline() {
        assert!(where_x(CRUEL_POSITIVE).is_some(), "positive control");
        for phrase in [
            "the number of cards that were put into target player's graveyard from your library this turn",
            "the number of cards that were put into target player's graveyard from their hand or your library this turn",
            "the number of cards that were put into target player's graveyard from your hand or their library this turn",
            "the number of cards that were put into their graveyard from their library this turn",
            "the number of cards that were put into target player's graveyard from his or her library this turn",
            "the number of cards that were put into target player's graveyard from their hand and library this turn",
            "the number of cards that were put into target player's graveyard from their library or their library this turn",
            "the number of cards that were put into target player's graveyard from their library or library this turn",
            "the number of cards that were put into target player's graveyard from their exile this turn",
            "the number of cards that were put into target player's graveyard from their graveyard this turn",
            "the number of cards that were put into target player's graveyard from their library",
            "the number of cards that were put into target player's graveyard from their library last turn",
            "the number of cards that were put into target player's graveyard from their library this turn and exile",
            "when the number of cards that were put into target player's graveyard from their library this turn",
        ] {
            assert_eq!(where_x(phrase), None, "where-X must decline {phrase:?}");
            assert_eq!(
                parse_cards_put_into_target_player_graveyard_from_zones_quantity(phrase)
                    .ok()
                    .filter(|(rest, _)| rest.is_empty()),
                None,
                "combinator must decline {phrase:?}"
            );
        }
    }
    #[test]
    fn targeted_population_preserves_controller_domain_shape() {
        for (text, expected) in [
            (
                "black and/or red creature target opponent controls",
                ControllerRef::TargetOpponent,
            ),
            (
                "black and/or red permanent target opponent controls",
                ControllerRef::TargetOpponent,
            ),
            (
                "Mountain target opponent controls",
                ControllerRef::TargetOpponent,
            ),
            (
                "black creature target opponent controls",
                ControllerRef::TargetOpponent,
            ),
            (
                "creature target player controls",
                ControllerRef::TargetPlayer,
            ),
        ] {
            let QuantityRef::ObjectCount { filter } =
                parse_for_each_target_controlled_type(&text.to_lowercase())
                    .expect("accepted population")
            else {
                panic!("expected ObjectCount")
            };
            let filters = match &filter {
                TargetFilter::Or { filters } => filters.as_slice(),
                filter => std::slice::from_ref(filter),
            };
            assert!(!filters.is_empty());
            for leaf in filters {
                assert!(
                    matches!(leaf, TargetFilter::Typed(typed) if typed.controller.as_ref() == Some(&expected))
                );
            }
        }
        assert!(parse_for_each_target_controlled_type(
            "creature target opponent controls trailing"
        )
        .is_none());
        assert!(parse_for_each_target_controlled_type("creature you control").is_none());
    }

    /// The population of a `Ref` over an object-property aggregate.
    fn aggregate_population(expr: &QuantityExpr) -> &TargetFilter {
        let QuantityExpr::Ref {
            qty: QuantityRef::PropertyAggregate(aggregate),
        } = expr
        else {
            panic!("expected a property aggregate, got {expr:?}");
        };
        let CardTypeSetSource::Objects { filter } = aggregate.source() else {
            panic!(
                "expected an object population, got {:?}",
                aggregate.source()
            );
        };
        filter
    }

    /// CR 903.3e: what "your commanders" reads in an aggregate.
    fn your_commanders_in_every_zone() -> TargetFilter {
        TargetFilter::Typed(TypedFilter::default().properties(vec![
            FilterProp::Owned {
                controller: ControllerRef::You,
            },
            FilterProp::IsCommander,
            FilterProp::InAnyZone {
                zones: Zone::ALL.to_vec(),
            },
        ]))
    }

    /// CR 903.3e: the printed phrase of Tangleweave Armor and Cactus Preserve
    /// reaches the widened population through the CDA entry point, so the
    /// combinator route wins before the legacy aggregate block. No printed card
    /// exhibits the "twice ..." composite; the nearest printed card is Tangleweave
    /// Armor.
    #[test]
    fn cda_quantity_your_commanders_read_every_zone() {
        let printed = parse_cda_quantity("the greatest mana value among your commanders")
            .expect("the printed phrase parses");
        assert_eq!(
            *aggregate_population(&printed),
            your_commanders_in_every_zone()
        );

        let Some(QuantityExpr::Multiply { factor: 2, inner }) =
            parse_event_context_quantity("twice the greatest mana value among your commanders")
        else {
            panic!("the composite parses as Multiply by 2");
        };
        assert_eq!(
            *aggregate_population(&inner),
            your_commanders_in_every_zone()
        );
    }

    /// CR 903.3e + CR 903.3d: the verbatim Oracle text of the two printed cards
    /// that read the greatest mana value among "your commanders" reads every zone,
    /// and Command Chair's "commanders you control" keeps its controller scope.
    #[test]
    fn printed_commander_aggregate_text_reads_every_zone() {
        use crate::parser::oracle::parse_oracle_text;
        use crate::types::ability::{ContinuousModification, Effect, ManaProduction};

        let armor = parse_oracle_text(
            "Living weapon (When this Equipment enters, create a 0/0 black Phyrexian Germ creature token, then attach this to it.)\nEquipped creature gets +X/+X, where X is the greatest mana value among your commanders.\nEquip {4}",
            "Tangleweave Armor",
            &[],
            &["Artifact".to_string()],
            &["Equipment".to_string()],
        );
        let ContinuousModification::AddDynamicPower { value } = &armor.statics[0].modifications[0]
        else {
            panic!("{:?}", armor.statics[0].modifications[0]);
        };
        let QuantityExpr::ClampMin { inner, minimum: 0 } = value else {
            panic!("{value:?}");
        };
        assert_eq!(
            *aggregate_population(inner),
            your_commanders_in_every_zone()
        );
        let ContinuousModification::AddDynamicToughness { value } =
            &armor.statics[0].modifications[1]
        else {
            panic!("{:?}", armor.statics[0].modifications[1]);
        };
        let QuantityExpr::ClampMin { inner, minimum: 0 } = value else {
            panic!("{value:?}");
        };
        assert_eq!(
            *aggregate_population(inner),
            your_commanders_in_every_zone()
        );

        let land = parse_oracle_text(
            "This land enters tapped.\n{T}: Add one mana of any type that a land you control could produce.\n{3}: Until end of turn, this land becomes an X/X green Plant creature with reach, where X is the greatest mana value among your commanders. It's still a land.",
            "Cactus Preserve",
            &[],
            &["Land".to_string()],
            &["Desert".to_string()],
        );
        let Effect::GenericEffect {
            static_abilities, ..
        } = &*land.abilities[1].effect
        else {
            panic!("{:?}", land.abilities[1].effect);
        };
        let ContinuousModification::SetPowerDynamic { value } =
            &static_abilities[0].modifications[0]
        else {
            panic!("{:?}", static_abilities[0].modifications[0]);
        };
        assert_eq!(
            *aggregate_population(value),
            your_commanders_in_every_zone()
        );
        let ContinuousModification::SetToughnessDynamic { value } =
            &static_abilities[0].modifications[1]
        else {
            panic!("{:?}", static_abilities[0].modifications[1]);
        };
        assert_eq!(
            *aggregate_population(value),
            your_commanders_in_every_zone()
        );

        let chair = parse_oracle_text(
            "This artifact enters tapped.\n{T}: Add three mana of any one color.\n{T}: Add X mana of any one color, where X is the greatest mana value among commanders you control.",
            "Command Chair",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        let Effect::Mana {
            produced: ManaProduction::AnyOneColor { count, .. },
            ..
        } = &*chair.abilities[1].effect
        else {
            panic!("{:?}", chair.abilities[1].effect);
        };
        assert_eq!(
            *aggregate_population(count),
            TargetFilter::Typed(
                TypedFilter::default()
                    .controller(ControllerRef::You)
                    .properties(vec![FilterProp::IsCommander])
            )
        );
    }
}

#[cfg(test)]
mod departure_counter_binding_tests {
    use super::*;

    #[test]
    fn legacy_demonstrative_counter_count_keeps_target_scope_with_departure() {
        assert_eq!(
            parse_demonstrative_counter_count(
                "number of +1/+1 counters on that creature",
                Some(DepartureSubjectNoun::Creature),
            ),
            Ok((
                "",
                QuantityRef::CountersOn {
                    scope: ObjectScope::Target,
                    counter_type: Some(CounterType::Plus1Plus1),
                },
            )),
        );
    }

    #[test]
    fn demonstrative_counter_count_keeps_existing_scope_without_a_matching_departure() {
        let departure = ParseContext {
            departure_subject_noun: Some(DepartureSubjectNoun::Creature),
            ..Default::default()
        };
        let prior_target = ParseContext {
            prior_trigger_body_object_target:
                crate::parser::oracle_ir::context::PriorTriggerBodyTargets::ObjectTargetDeclared,
            ..departure.clone()
        };
        let mut delayed = departure.clone();
        delayed.enter_delayed_trigger_body();
        for (ctx, noun) in [
            (ParseContext::default(), "creature"),
            (departure.clone_for_independent_body(), "creature"),
            (delayed, "creature"),
            (prior_target.clone_player_antecedents(), "creature"),
            (departure, "permanent"),
        ] {
            let clause = format!("the number of +1/+1 counters on that {noun}");
            assert_eq!(
                parse_demonstrative_counter_count(&clause, ctx.departure_subject_noun()),
                Ok((
                    "",
                    QuantityRef::CountersOn {
                        scope: ObjectScope::Target,
                        counter_type: Some(CounterType::Plus1Plus1)
                    }
                )),
            );
        }
    }
}

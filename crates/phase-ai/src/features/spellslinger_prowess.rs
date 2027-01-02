//! Spellslinger / Prowess feature — structural detection over a deck's typed AST.
//!
//! Parser AST verification — VERIFIED:
//! - `CoreType::Instant` / `CoreType::Sorcery` at `card_type.rs:74-77`.
//!   CR 304.1: Instants. CR 307.1: Sorceries.
//! - `CardFace.mana_cost: ManaCost`; `ManaCost::mana_value() -> u32` at
//!   `card.rs:51`; `mana.rs:468`. CR 202.3b: mana value.
//! - `Keyword::Prowess` at `keywords.rs:311`. CR 702.108a: prowess triggered ability.
//! - `TriggerMode::SpellCast` / `SpellCastOrCopy` / `SpellAbilityCast` /
//!   `SpellAbilityCopy` at `triggers.rs:50-57`. CR 601.2i (cast) + CR 707.10 (copy).
//! - `TriggerConstraint::NthSpellThisTurn { n, comparator, filter }` at
//!   `ability.rs`. This is a CR 603.2 fire-time trigger-event constraint;
//!   `Comparator::EQ` represents an exact ordinal and `GT` represents the
//!   non-first-spell class. It is not a CR 603.4 intervening-if clause.
//! - `TriggerDefinition.valid_card: Option<TargetFilter>` at `ability.rs:4522`.
//! - `TriggerDefinition.valid_target: Option<TargetFilter>` at `ability.rs:4539`.
//! - `TriggerDefinition.constraint: Option<TriggerConstraint>` at `ability.rs:4545`.
//! - `Effect::CopySpell { target: TargetFilter }` at `ability.rs:2389`. CR 707.10.
//! - `Effect::Draw { count }` / `Effect::Dig { .. }` — card draw. CR 121.1.
//! - `Effect::DealDamage { amount, target, .. }` at `ability.rs:2085`. CR 120.3.
//!
//! **Magecraft note**: Magecraft (CR 207.2c: ability word, no dedicated TriggerMode)
//! is detected as a cast-payoff trigger: mode in
//! `{SpellCast, SpellCastOrCopy, SpellAbilityCast, SpellAbilityCopy}` with
//! `valid_target` being `None` or `Some(Controller)` and `valid_card` matching
//! Instant/Sorcery or unset.
//!
//! **Burn-to-player detection**: walks `DealDamage` effects for targets that can
//! hit players (`TargetFilter::Any`, `Player`, `Opponent`, or an `Or` containing
//! those). `DamageAll` against creatures only (Pyroclasm shape) does NOT qualify.

use engine::game::DeckEntry;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, ChosenColorBy, Effect, FilterProp, OriginConstraint,
    PlayOriginQualifier, TargetFilter, TriggerConstraint, TriggerDefinition, TypeFilter,
};
use engine::types::card::CardFace;
use engine::types::card_type::CoreType;
use engine::types::keywords::Keyword;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::ability_chain::{collect_chain_effects, collect_scoped_effects, AbilityScope};
use crate::features::commitment;
use crate::features::control::is_card_draw_parts;

/// Maximum mana value to qualify as "low curve". CR 202.3b.
pub const CHEAP_SPELL_MV: u32 = 2;

/// Tactical-policy opt-in gate.
pub const COMMITMENT_FLOOR: f32 = 0.30;

/// Mulligan-policy opt-in gate.
pub const MULLIGAN_FLOOR: f32 = 0.40;

/// CR 702.108a + CR 601.2i + CR 707.10: per-deck spellslinger/prowess
/// classification.
///
/// Populated once per game from `DeckEntry` data. Detection is structural over
/// `CardFace` triggers, effects, and keywords — never by card name.
/// `payoff_names` is an exception: it is an identity-lookup list for policies
/// that check whether an in-hand card is a *known payoff* by name.
#[derive(Debug, Clone, Default)]
pub struct SpellslingerProwessFeature {
    /// Non-land instants/sorceries with mana value ≤ `CHEAP_SPELL_MV`. CR 202.3b.
    pub low_curve_spell_count: u32,
    /// Total non-land instants + sorceries. CR 304.1 + CR 307.1.
    pub instant_sorcery_count: u32,
    /// Cards with `Keyword::Prowess`. CR 702.108a.
    pub prowess_count: u32,
    /// Cast-payoff triggers, as `is_cast_payoff_parts` classifies them:
    /// SpellCast/SpellCastOrCopy/SpellAbilityCast/SpellAbilityCopy, or an
    /// origin-unconstrained PlayCard (CR 601.1a), scoped to the caster
    /// (valid_target = None or Controller) with a valid_card filter that
    /// permits Instant/Sorcery (or unset).
    /// CR 601.2i + CR 603.1. Includes magecraft-shaped triggers.
    pub cast_payoff_count: u32,
    /// Cast triggers with the fire-time `TriggerConstraint::NthSpellThisTurn`.
    /// CR 603.2.
    pub nth_spell_payoff_count: u32,
    /// `AbilityKind::Spell` abilities whose chain contains `Effect::CopySpell`.
    /// CR 707.10: to copy a spell means to put a copy onto the stack.
    pub copy_effect_count: u32,
    /// Non-land instants/sorceries with a draw or non-impulse dig effect
    /// (cantrips). Delegates to `is_card_draw_parts` for the impulse carve-out.
    /// CR 121.1.
    pub cantrip_count: u32,
    /// Non-land instants/sorceries with `DealDamage` targeting a player
    /// (Any/Player/Opponent or Or containing those). CR 120.3.
    pub burn_player_count: u32,
    /// `low_curve_spell_count / max(instant_sorcery_count, 1)`.
    pub low_curve_ratio: f32,
    /// Weighted commitment score `0.0..=1.0`.
    pub commitment: f32,
    /// Card names of prowess + cast-payoff + nth-spell-payoff cards.
    /// Used for identity lookup in policies (not classification). One entry
    /// per unique face — counts scale with entry.count, names do not.
    pub payoff_names: Vec<String>,
}

/// Structural detection — walks each `DeckEntry`'s `CardFace` AST and
/// classifies cards across the spellslinger axes.
pub fn detect(deck: &[DeckEntry]) -> SpellslingerProwessFeature {
    if deck.is_empty() {
        return SpellslingerProwessFeature::default();
    }

    let mut low_curve_spell_count = 0u32;
    let mut instant_sorcery_count = 0u32;
    let mut prowess_count = 0u32;
    let mut cast_payoff_count = 0u32;
    let mut nth_spell_payoff_count = 0u32;
    let mut copy_effect_count = 0u32;
    let mut cantrip_count = 0u32;
    let mut burn_player_count = 0u32;
    let mut total_nonland = 0u32;
    let mut payoff_names: Vec<String> = Vec::new();

    for entry in deck {
        let face = &entry.card;
        let is_land = face.card_type.core_types.contains(&CoreType::Land);

        if !is_land {
            total_nonland = total_nonland.saturating_add(entry.count);
        }

        // Instant/sorcery axes — CR 304.1 + CR 307.1.
        let is_is = !is_land && is_instant_or_sorcery_parts(&face.card_type.core_types);
        if is_is {
            instant_sorcery_count = instant_sorcery_count.saturating_add(entry.count);
            if is_low_curve_spell_parts(&face.card_type.core_types, &face.mana_cost) {
                low_curve_spell_count = low_curve_spell_count.saturating_add(entry.count);
            }
            if is_cantrip(face) {
                cantrip_count = cantrip_count.saturating_add(entry.count);
            }
            if is_burn_to_player_parts(&face.abilities) {
                burn_player_count = burn_player_count.saturating_add(entry.count);
            }
        }

        // Prowess — CR 702.108a.
        if has_prowess_parts(&face.keywords) {
            prowess_count = prowess_count.saturating_add(entry.count);
            payoff_names.push(face.name.clone());
        }

        // Cast payoffs (magecraft + general triggers) — CR 601.2i + CR 603.1.
        if is_cast_payoff_parts(&face.triggers) {
            cast_payoff_count = cast_payoff_count.saturating_add(entry.count);
            // Only push name if not already pushed (prowess card can also have
            // a cast-payoff trigger — push once).
            if !has_prowess_parts(&face.keywords) {
                payoff_names.push(face.name.clone());
            }
        }

        // Nth-spell payoffs — CR 603.4.
        if is_nth_spell_payoff_parts(&face.triggers) {
            nth_spell_payoff_count = nth_spell_payoff_count.saturating_add(entry.count);
            // Push name only if not already pushed by prowess or cast_payoff.
            if !has_prowess_parts(&face.keywords) && !is_cast_payoff_parts(&face.triggers) {
                payoff_names.push(face.name.clone());
            }
        }

        // Copy-spell effects — CR 707.10. Only AbilityKind::Spell chains count.
        if is_copy_effect_parts(&face.abilities) {
            copy_effect_count = copy_effect_count.saturating_add(entry.count);
        }
    }

    let low_curve_ratio = low_curve_spell_count as f32 / instant_sorcery_count.max(1) as f32;

    let commitment = compute_commitment(
        prowess_count,
        cast_payoff_count,
        nth_spell_payoff_count,
        low_curve_spell_count,
        copy_effect_count,
        total_nonland,
    );

    SpellslingerProwessFeature {
        low_curve_spell_count,
        instant_sorcery_count,
        prowess_count,
        cast_payoff_count,
        nth_spell_payoff_count,
        copy_effect_count,
        cantrip_count,
        burn_player_count,
        low_curve_ratio,
        commitment,
        payoff_names,
    }
}

/// Clamped weighted commitment formula.
///
/// Calibration:
/// - Modern Izzet Prowess (~37 nonland, 16 prowess/payoffs, 20 low-curve IS):
///   commitment ≈ 0.87.
/// - Mono-Red Burn (~36 nonland, 0 payoffs, 28 low-curve IS):
///   commitment ≈ 0.44 (above COMMITMENT_FLOOR — correctly spellslinger-adjacent).
/// - Vanilla midrange (no spells): commitment < 0.10 (below floor).
fn compute_commitment(
    prowess_count: u32,
    cast_payoff_count: u32,
    nth_spell_payoff_count: u32,
    low_curve_spell_count: u32,
    copy_effect_count: u32,
    total_nonland: u32,
) -> f32 {
    let payoff_count = prowess_count
        .saturating_add(cast_payoff_count)
        .saturating_add(nth_spell_payoff_count.saturating_mul(2));
    commitment::weighted_sum(&[
        (
            1.6 / 60.0,
            commitment::density_per_60(payoff_count, total_nonland),
        ),
        (
            1.0 / 60.0,
            commitment::density_per_60(low_curve_spell_count, total_nonland),
        ),
        (
            0.5 / 60.0,
            commitment::density_per_60(copy_effect_count, total_nonland),
        ),
    ])
}

// ─── Parts predicates ────────────────────────────────────────────────────────

/// True if the card has `CoreType::Instant` or `CoreType::Sorcery`.
/// CR 304.1: Instants. CR 307.1: Sorceries.
fn is_instant_or_sorcery_parts(core_types: &[CoreType]) -> bool {
    core_types.contains(&CoreType::Instant) || core_types.contains(&CoreType::Sorcery)
}

/// Parts-based low-curve spell classifier. CR 202.3b: mana value. CR 304.1 +
/// CR 307.1: Instant and Sorcery core types.
pub(crate) fn is_low_curve_spell_parts(
    core_types: &[CoreType],
    mana_cost: &engine::types::mana::ManaCost,
) -> bool {
    is_instant_or_sorcery_parts(core_types) && mana_cost.mana_value() <= CHEAP_SPELL_MV
}

/// Parts-based prowess classifier. CR 702.108a.
pub(crate) fn has_prowess_parts(keywords: &[Keyword]) -> bool {
    keywords.contains(&Keyword::Prowess)
}

/// Parts-based cast-payoff classifier. CR 601.2i + CR 603.1 + CR 707.10.
///
/// Qualifies when ALL of:
/// 1. `mode` is in `{SpellCast, SpellCastOrCopy, SpellAbilityCast, SpellAbilityCopy, PlayCard}`
///    (CR 601.1a: playing a card includes casting it), and its play origin
///    admits the cast (`play_origin_admits`): at deck time an origin-constrained
///    `PlayCard` trigger (Klaw, Shadow of the Goblin) and a linked-exile one
///    (CR 607.2a) are not payoffs.
/// 2. `valid_target` is `None` or `Some(Controller)` — caster-scoped only.
///    Opponent-scoped triggers (Esper Sentinel shape) are NOT your payoffs.
/// 3. `valid_card` is `None` (any spell) OR matches Instant/Sorcery via filter walk.
/// 4. the trigger does more than sacrifice its own source (CR 701.21a: Juju
///    Bubble's and Illusory Demon's trigger is a drawback the cast sets off,
///    not a payoff; see `trigger_only_sacrifices_its_source`).
pub(crate) fn is_cast_payoff_parts<'a>(
    triggers: impl IntoIterator<Item = &'a TriggerDefinition>,
) -> bool {
    triggers
        .into_iter()
        .any(|t| trigger_is_cast_payoff(t, PayoffCast::AnyCast))
}

/// Live twin of [`is_cast_payoff_parts`]: whether a trigger pays off the offered cast from `origin`.
pub(crate) fn is_cast_payoff_for_cast_parts<'a>(
    triggers: impl IntoIterator<Item = &'a TriggerDefinition>,
    origin: Option<Zone>,
) -> bool {
    triggers
        .into_iter()
        .any(|t| trigger_is_cast_payoff(t, PayoffCast::From(origin)))
}

/// Which cast a cast-payoff classification answers for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PayoffCast {
    /// Deck-time: no particular cast, so only an origin-unconstrained play trigger pays it off.
    AnyCast,
    /// Live: the offered cast, from this `cast_origin_for_caster` origin (CR 601.2a).
    From(Option<Zone>),
}

/// CR 601.1a + CR 601.2a + CR 607.2a: whether a trigger's play/cast-origin
/// qualification admits `cast`. A linked-exile `PlayCard` trigger
/// ("exiled with this creature", Voltaic Visionary) admits none: no zone
/// proves the link. Live, a trigger with a cast-origin constraint ("from
/// exile": Klaw, Master of Sound; Fire Lord Zuko. "from anywhere other than
/// your hand": Shadow of the Goblin) admits only a cast from a matching
/// origin, as the runtime matcher does. At deck time no origin is named, so
/// an origin-constrained `PlayCard` trigger admits nothing; other cast modes
/// keep their deck-time credit (pre-existing, not changed here).
pub(crate) fn play_origin_admits(t: &TriggerDefinition, cast: PayoffCast) -> bool {
    match t.play_origin_qualifier {
        None => {}
        Some(PlayOriginQualifier::ExiledWithSource) => return false,
    }
    match cast {
        PayoffCast::AnyCast => {
            if t.mode != TriggerMode::PlayCard {
                return true;
            }
            match t.spell_cast_origin {
                OriginConstraint::Any => true,
                OriginConstraint::Equals(_)
                | OriginConstraint::NotEquals(_)
                | OriginConstraint::OneOf(_) => false,
            }
        }
        PayoffCast::From(origin) => t.spell_cast_origin.matches_cast_origin(origin),
    }
}

fn trigger_is_cast_payoff(t: &TriggerDefinition, cast: PayoffCast) -> bool {
    // 1. Mode must be a spell-cast trigger shape.
    // CR 601.1a: "playing a card" includes casting it as a spell, so a
    // `PlayCard` trigger ("play a land or cast a spell") pays off casts too.
    let mode_ok = matches!(
        t.mode,
        TriggerMode::SpellCast
            | TriggerMode::SpellCastOrCopy
            | TriggerMode::SpellAbilityCast
            | TriggerMode::SpellAbilityCopy
            | TriggerMode::PlayCard
    );
    if !mode_ok {
        return false;
    }
    // CR 601.2a + CR 607.2a: a trigger that watches a named origin (Klaw,
    // Master of Sound's "from exile") pays off only a cast from that origin,
    // and one scoped to cards "exiled with [this object]" (Voltaic Visionary)
    // only its linked exile.
    if !play_origin_admits(t, cast) {
        return false;
    }
    // CR 701.21a: a trigger whose only instruction sacrifices its own source
    // (Juju Bubble, Illusory Demon) is a cost the cast imposes, not a payoff.
    if trigger_only_sacrifices_its_source(t) {
        return false;
    }

    // 2. Scope: caster-scoped only (valid_target = None or Controller).
    if !matches!(&t.valid_target, None | Some(TargetFilter::Controller)) {
        return false;
    }

    // 3. valid_card: None (any spell) or a filter that allows Instant/Sorcery.
    valid_card_admits_instant_or_sorcery(t)
}

/// CR 205.2a: whether the cards a trigger watches can be instants or sorceries: it names no
/// card filter, or a filter that admits an instant or a sorcery.
pub(crate) fn valid_card_admits_instant_or_sorcery(t: &TriggerDefinition) -> bool {
    match &t.valid_card {
        None => true,
        Some(filter) => filter_matches_instant_or_sorcery(filter),
    }
}

/// CR 701.21a + CR 603.2: the trigger's every instruction, in every branch
/// (`AbilityScope::Potential`, the deck-time walk), sacrifices the object
/// that has it — "When you play a card, sacrifice this artifact" (Juju
/// Bubble), "When you cast a spell, sacrifice this creature" (Illusory
/// Demon). The event it watches only costs its controller the permanent, so
/// it is never a payoff for that event. A sacrifice that buys something
/// ("you may sacrifice this creature. If you do, draw a card", Dreamcatcher)
/// has another instruction and is not this shape.
pub(crate) fn trigger_only_sacrifices_its_source(t: &TriggerDefinition) -> bool {
    t.execute.as_deref().is_some_and(|execute| {
        collect_scoped_effects(execute, AbilityScope::Potential)
            .into_iter()
            .all(|effect| {
                matches!(
                    effect,
                    Effect::Sacrifice {
                        target: TargetFilter::SelfRef,
                        ..
                    }
                )
            })
    })
}

/// True if the face has an Nth-spell-this-turn cast trigger.
/// CR 603.4: intervening-if clause. CR 603.1.
pub(crate) fn is_nth_spell_payoff_parts<'a>(
    triggers: impl IntoIterator<Item = &'a TriggerDefinition>,
) -> bool {
    triggers.into_iter().any(|t| {
        matches!(
            t.mode,
            TriggerMode::SpellCast
                | TriggerMode::SpellCastOrCopy
                | TriggerMode::SpellAbilityCast
                | TriggerMode::SpellAbilityCopy
        ) && matches!(
            t.constraint,
            Some(TriggerConstraint::NthSpellThisTurn { .. })
        )
    })
}

/// True if any `AbilityKind::Spell` chain contains `Effect::CopySpell`.
/// Activated-ability copy effects (Dualcaster Mage shape — `AbilityKind::Activated`)
/// are excluded. CR 707.10: to copy a spell means to put a copy onto the stack.
pub(crate) fn is_copy_effect_parts(abilities: &[AbilityDefinition]) -> bool {
    abilities.iter().any(|ability| {
        ability.kind == AbilityKind::Spell
            && collect_chain_effects(ability)
                .iter()
                .any(|e| matches!(e, Effect::CopySpell { .. }))
    })
}

/// True if the face is an instant or sorcery that draws cards (cantrip shape).
/// Delegates impulse-cast carve-out to `is_card_draw_parts`. CR 121.1.
pub(crate) fn is_cantrip(face: &CardFace) -> bool {
    is_instant_or_sorcery_parts(&face.card_type.core_types) && is_card_draw_parts(&face.abilities)
}

/// True if any `AbilityKind::Spell` ability in the chain contains
/// `Effect::DealDamage` targeting a player (Any, Player, Opponent, or an Or
/// containing those). CR 120.3: damage to players.
///
/// Pyroclasm-shape (`DealDamage` to creatures only, or `DamageAll`) is excluded —
/// those are board-wipes, not player-reach burn.
pub(crate) fn is_burn_to_player_parts(abilities: &[AbilityDefinition]) -> bool {
    abilities.iter().any(|ability| {
        ability.kind == AbilityKind::Spell
            && collect_chain_effects(ability).iter().any(|e| match e {
                Effect::DealDamage { target, .. } => filter_can_target_player(target),
                _ => false,
            })
    })
}

// ─── Internal helpers ─────────────────────────────────────────────────────────

/// Walk a `TargetFilter` and return true if it can match an instant or sorcery.
/// The parser emits `TargetFilter::Or { filters: [Typed(Instant), Typed(Sorcery)] }`
/// for "instant or sorcery" — this helper handles Or/And/Typed recursion.
///
/// An `And` leg that names no type ("with a single target", "with the chosen name")
/// narrows which instants and sorceries match, not whether they can, so it is
/// neutral. At least one leg must still name the type.
///
/// Outside an `And`, the only `Typed` filter without a type that counts is "a spell of
/// the chosen color" (Diamond Mare).
fn filter_matches_instant_or_sorcery(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Any => true,
        TargetFilter::Typed(tf) => {
            tf.type_filters
                .iter()
                .any(|t| matches!(t, TypeFilter::Instant | TypeFilter::Sorcery))
                || (!names_a_type(filter)
                    && matches!(
                        tf.properties.as_slice(),
                        [FilterProp::IsChosenColor {
                            chosen_by: ChosenColorBy::SourceLinked
                        }]
                    ))
        }
        TargetFilter::Or { filters } => filters.iter().any(filter_matches_instant_or_sorcery),
        TargetFilter::And { filters } => {
            let mut typed_legs = filters.iter().filter(|leg| names_a_type(leg)).peekable();
            typed_legs.peek().is_some() && typed_legs.all(filter_matches_instant_or_sorcery)
        }
        _ => false,
    }
}

/// True if `filter` restricts the card type or subtype of what it matches.
fn names_a_type(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(tf) => tf
            .type_filters
            .iter()
            .any(|t| !matches!(t, TypeFilter::Card | TypeFilter::Any)),
        TargetFilter::Or { filters } | TargetFilter::And { filters } => {
            filters.iter().any(names_a_type)
        }
        TargetFilter::Not { filter } => names_a_type(filter),
        _ => false,
    }
}

/// True if a `TargetFilter` can target a player (Any/Player/Or containing those).
/// CR 120.3: damage can target players.
fn filter_can_target_player(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Any | TargetFilter::Player => true,
        TargetFilter::Or { filters } => filters.iter().any(filter_can_target_player),
        TargetFilter::And { filters } => filters.iter().all(filter_can_target_player),
        _ => false,
    }
}

// ─── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use engine::game::DeckEntry;
    use engine::parser::oracle::parse_oracle_text;
    use engine::types::ability::{
        AbilityCondition, AbilityDefinition, AbilityKind, ControllerRef, DigSource, Effect,
        FilterProp, OriginConstraint, QuantityExpr, SacrificeSelection, TargetFilter,
        TriggerDefinition, TypedFilter,
    };
    use engine::types::card::CardFace;
    use engine::types::card_type::{CardType, CoreType};
    use engine::types::keywords::Keyword;
    use engine::types::mana::ManaCost;
    use engine::types::triggers::TriggerMode;
    use engine::types::zones::Zone;

    // ── Test helpers ──────────────────────────────────────────────────────────

    fn face(name: &str, core_types: Vec<CoreType>) -> CardFace {
        CardFace {
            name: name.to_string(),
            card_type: CardType {
                supertypes: Vec::new(),
                core_types,
                subtypes: Vec::new(),
            },
            ..Default::default()
        }
    }

    fn entry(card: CardFace, count: u32) -> DeckEntry {
        DeckEntry { card, count }
    }

    fn instant_face(name: &str) -> CardFace {
        face(name, vec![CoreType::Instant])
    }

    fn sorcery_face(name: &str) -> CardFace {
        face(name, vec![CoreType::Sorcery])
    }

    fn creature_face(name: &str) -> CardFace {
        face(name, vec![CoreType::Creature])
    }

    fn spell_ability(effect: Effect) -> AbilityDefinition {
        AbilityDefinition::new(AbilityKind::Spell, effect)
    }

    fn deal_damage_any() -> Effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        }
    }

    fn deal_damage_player() -> Effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 3 },
            target: TargetFilter::Player,
            damage_source: None,
            excess: None,
        }
    }

    fn deal_damage_creature_only() -> Effect {
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::Typed(TypedFilter {
                type_filters: vec![engine::types::ability::TypeFilter::Creature],
                ..TypedFilter::default()
            }),
            damage_source: None,
            excess: None,
        }
    }

    fn copy_spell_effect() -> Effect {
        Effect::CopySpell {
            target: TargetFilter::Any,
            retarget: engine::types::ability::CopyRetargetPermission::KeepOriginalTargets,
            copier: None,
            additional_modifications: Vec::new(),
            starting_loyalty_from_casualty_sacrifice: false,
        }
    }

    fn cast_payoff_trigger(
        mode: TriggerMode,
        valid_card: Option<TargetFilter>,
    ) -> TriggerDefinition {
        let mut t = TriggerDefinition::new(mode);
        t.valid_card = valid_card;
        t.valid_target = Some(TargetFilter::Controller);
        t
    }

    fn instant_or_sorcery_filter() -> TargetFilter {
        TargetFilter::Or {
            filters: vec![
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![engine::types::ability::TypeFilter::Instant],
                    ..TypedFilter::default()
                }),
                TargetFilter::Typed(TypedFilter {
                    type_filters: vec![engine::types::ability::TypeFilter::Sorcery],
                    ..TypedFilter::default()
                }),
            ],
        }
    }

    // ── Feature-detection tests ────────────────────────────────────────────────

    #[test]
    fn empty_deck_produces_defaults() {
        let f = detect(&[]);
        assert_eq!(f.low_curve_spell_count, 0);
        assert_eq!(f.instant_sorcery_count, 0);
        assert_eq!(f.prowess_count, 0);
        assert_eq!(f.commitment, 0.0);
    }

    #[test]
    fn vanilla_creature_not_registered() {
        let f = detect(&[entry(creature_face("Grizzly Bears"), 4)]);
        assert_eq!(f.low_curve_spell_count, 0);
        assert_eq!(f.instant_sorcery_count, 0);
        assert_eq!(f.prowess_count, 0);
        assert_eq!(f.cast_payoff_count, 0);
        assert_eq!(f.commitment, 0.0);
    }

    #[test]
    fn detects_low_curve_instant() {
        // MV 1 instant — counts as low-curve spell. CR 202.3b + CR 304.1.
        let mut c = instant_face("Lightning Bolt");
        c.mana_cost = ManaCost::generic(1);
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.instant_sorcery_count, 4);
        assert_eq!(f.low_curve_spell_count, 4);
    }

    #[test]
    fn detects_low_curve_sorcery() {
        // MV 2 sorcery — counts as low-curve. CR 202.3b + CR 307.1.
        let mut c = sorcery_face("Gitaxian Probe Shape");
        c.mana_cost = ManaCost::generic(2);
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.low_curve_spell_count, 4);
    }

    #[test]
    fn expensive_spell_not_low_curve() {
        // MV 5 instant — IS count goes up but low-curve does not. CR 202.3b.
        let mut c = instant_face("Expensive Counterspell");
        c.mana_cost = ManaCost::generic(5);
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.instant_sorcery_count, 4);
        assert_eq!(f.low_curve_spell_count, 0);
    }

    #[test]
    fn mv_zero_spell_counted_as_low_curve() {
        // NoCost → mana_value() == 0 ≤ 2. CR 202.3b.
        let mut c = instant_face("Gitaxian Probe");
        c.mana_cost = ManaCost::NoCost;
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.low_curve_spell_count, 4);
    }

    #[test]
    fn detects_prowess_creature() {
        // Keyword::Prowess on a creature face. CR 702.108a.
        let mut c = creature_face("Monastery Swiftspear");
        c.keywords.push(Keyword::Prowess);
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.prowess_count, 4);
        assert!(f.payoff_names.iter().any(|i| i == "Monastery Swiftspear"));
    }

    #[test]
    fn detects_cast_payoff_any_spell() {
        // SpellCast + valid_card None + Controller scope — Conduit-of-Ruin shape.
        // CR 601.2i + CR 603.1.
        let mut c = creature_face("Conduit Shape");
        c.triggers
            .push(cast_payoff_trigger(TriggerMode::SpellCast, None));
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.cast_payoff_count, 2);
        assert!(f.payoff_names.iter().any(|i| i == "Conduit Shape"));
    }

    #[test]
    fn detects_cast_payoff_instant_or_sorcery_filter() {
        // SpellCastOrCopy + Or(Instant, Sorcery) — magecraft canonical shape.
        // CR 601.2i + CR 707.10 + CR 207.2c.
        let mut c = creature_face("Archmage Emeritus Shape");
        c.triggers.push(cast_payoff_trigger(
            TriggerMode::SpellCastOrCopy,
            Some(instant_or_sorcery_filter()),
        ));
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.cast_payoff_count, 2);
    }

    /// CR 601.2i + CR 115.9a: Spinerock Tyrant, Double Stroke and Iterative Analysis
    /// print a qualifier beside "instant or sorcery"; they still pay off for it.
    #[test]
    fn a_cast_payoff_qualifier_without_a_type_is_neutral() {
        let count = |filters: Vec<TargetFilter>| {
            let mut c = creature_face("Qualified Payoff Shape");
            c.triggers.push(cast_payoff_trigger(
                TriggerMode::SpellCast,
                Some(TargetFilter::And { filters }),
            ));
            detect(&[entry(c, 1)]).cast_payoff_count
        };
        let single_target = || {
            TargetFilter::Typed(
                TypedFilter::default().properties(vec![FilterProp::HasSingleTarget]),
            )
        };
        let creature = || TargetFilter::Typed(TypedFilter::creature());

        for qualifier in [single_target(), TargetFilter::HasChosenName] {
            assert_eq!(count(vec![instant_or_sorcery_filter(), qualifier]), 1);
        }
        assert_eq!(count(vec![single_target(), TargetFilter::HasChosenName]), 0);
        assert_eq!(count(vec![creature(), single_target()]), 0);
        assert_eq!(count(vec![instant_or_sorcery_filter(), creature()]), 0);
    }

    /// CR 607.2d + CR 601.2i: Diamond Mare prints "a spell of the chosen color", which an
    /// instant or sorcery can be. No other property counts without a type.
    #[test]
    fn a_chosen_color_cast_payoff_counts_without_a_type() {
        let count = |filter: TypedFilter, prop: FilterProp| {
            let mut c = creature_face("Chosen Color Payoff Shape");
            c.triggers.push(cast_payoff_trigger(
                TriggerMode::SpellCast,
                Some(TargetFilter::Typed(filter.properties(vec![prop]))),
            ));
            detect(&[entry(c, 1)]).cast_payoff_count
        };

        let linked = || FilterProp::IsChosenColor {
            chosen_by: ChosenColorBy::SourceLinked,
        };
        for untyped in [TypedFilter::default(), TypedFilter::card()] {
            assert_eq!(count(untyped.clone(), linked()), 1);
            assert_eq!(count(untyped, FilterProp::HasSingleTarget), 0);
        }
        assert_eq!(count(TypedFilter::creature(), linked()), 0);
    }

    #[test]
    fn opponent_scoped_cast_trigger_ignored() {
        // valid_target = Typed(controller=Opponent) → Esper Sentinel pattern —
        // NOT a spellslinger payoff for the AI. Must not count.
        // The parser emits TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent))
        // for opponent-scoped triggers. CR 601.2i.
        let mut c = creature_face("Esper Sentinel Shape");
        let mut t = TriggerDefinition::new(TriggerMode::SpellCast);
        t.valid_target = Some(TargetFilter::Typed(
            TypedFilter::default().controller(ControllerRef::Opponent),
        ));
        c.triggers.push(t);
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.cast_payoff_count, 0);
        assert!(!f.payoff_names.iter().any(|i| i == "Esper Sentinel Shape"));
    }

    /// CR 601.1a: "playing a card" includes casting it as a spell, so Recycle's
    /// parsed `PlayCard` trigger ("Whenever you play a card") is a cast payoff,
    /// like Inexorable Tide's parsed `SpellCast` trigger and The Endstone's
    /// `SpellCast` half of "play a land or cast a spell" (CR 603.2). Voltaic
    /// Visionary's linked-exile `PlayCard` trigger is not (CR 607.2a).
    #[test]
    fn parsed_play_card_trigger_is_cast_payoff() {
        let tide = parse_oracle_text(
            "Whenever you cast a spell, proliferate. (Choose any number of permanents and/or players, then give each another counter of each kind already there.)",
            "Inexorable Tide",
            &[],
            &["Enchantment".to_string()],
            &[],
        );
        assert!(tide
            .triggers
            .iter()
            .any(|t| t.mode == TriggerMode::SpellCast));
        assert!(is_cast_payoff_parts(&tide.triggers));

        let recycle = parse_oracle_text(RECYCLE, "Recycle", &[], &["Enchantment".to_string()], &[]);
        let play_card: Vec<_> = recycle
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::PlayCard)
            .collect();
        assert_eq!(play_card.len(), 1, "got {:?}", recycle.triggers);
        assert!(is_cast_payoff_parts(play_card));

        let endstone = parse_oracle_text(
            THE_ENDSTONE,
            "The Endstone",
            &[],
            &["Artifact".to_string()],
            &[],
        );
        assert!(
            !endstone
                .triggers
                .iter()
                .any(|t| t.mode == TriggerMode::PlayCard),
            "got {:?}",
            endstone.triggers
        );
        assert_eq!(
            endstone
                .triggers
                .iter()
                .filter(|t| t.mode == TriggerMode::SpellCast)
                .count(),
            1,
            "got {:?}",
            endstone.triggers
        );
        assert!(is_cast_payoff_parts(&endstone.triggers));

        // CR 607.2a: Voltaic Visionary's `PlayCard` trigger is scoped to cards
        // exiled with it, so it is not a cast payoff. The reach guard pins the
        // shape every earlier check accepts: caster-scoped, any card.
        let visionary = parse_oracle_text(
            "{T}: This creature deals 2 damage to you. Exile the top card of your library. You may play that card this turn. Activate only as a sorcery.\nWhen you play a card exiled with this creature, transform this creature.",
            "Voltaic Visionary",
            &[],
            &["Creature".to_string()],
            &["Human".to_string(), "Wizard".to_string()],
        );
        let linked: Vec<_> = visionary
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::PlayCard)
            .collect();
        assert_eq!(linked.len(), 1, "got {:?}", visionary.triggers);
        assert_eq!(linked[0].valid_target, Some(TargetFilter::Controller));
        assert_eq!(linked[0].valid_card, None);
        assert_eq!(
            linked[0].play_origin_qualifier,
            Some(engine::types::ability::PlayOriginQualifier::ExiledWithSource)
        );
        assert!(!trigger_is_cast_payoff(linked[0], PayoffCast::AnyCast));
        assert!(!is_cast_payoff_parts(&visionary.triggers));
    }

    /// Parses `oracle` into a face of `core_type`, the shape `detect` reads.
    fn parsed_face(oracle: &str, name: &str, core_type: CoreType) -> CardFace {
        let parsed = engine::parser::oracle::parse_oracle_text(
            oracle,
            name,
            &[],
            &[format!("{core_type:?}")],
            &[],
        );
        CardFace {
            triggers: parsed.triggers,
            ..face(name, vec![core_type])
        }
    }

    const JUJU_BUBBLE: &str = "Cumulative upkeep {1} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nWhen you play a card, sacrifice this artifact.\n{2}: You gain 1 life.";
    const ILLUSORY_DEMON: &str = "Flying\nWhen you cast a spell, sacrifice this creature.";
    const THE_ENDSTONE: &str = "Whenever you play a land or cast a spell, draw a card.\nAt the beginning of your end step, your life total becomes half your starting life total, rounded up.";
    const RECYCLE: &str =
        "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.";
    const DREAMCATCHER: &str = "Whenever you cast a Spirit or Arcane spell, you may sacrifice this creature. If you do, draw a card.";

    /// The one trigger of `mode` on `face`, caster-scoped, any card, no origin
    /// qualifier, whose instruction sacrifices its own source: the shape every
    /// check before the self-sacrifice exclusion accepts.
    fn self_sacrifice_trigger(face: &CardFace, mode: TriggerMode) -> &TriggerDefinition {
        let matching: Vec<_> = face.triggers.iter().filter(|t| t.mode == mode).collect();
        assert_eq!(matching.len(), 1, "{}: got {:?}", face.name, face.triggers);
        let t = matching[0];
        assert_eq!(
            t.valid_target,
            Some(TargetFilter::Controller),
            "{}",
            face.name
        );
        assert_eq!(t.valid_card, None, "{}", face.name);
        assert_eq!(t.play_origin_qualifier, None, "{}", face.name);
        assert!(
            matches!(
                t.execute.as_deref().map(|e| &*e.effect),
                Some(Effect::Sacrifice {
                    target: TargetFilter::SelfRef,
                    ..
                })
            ),
            "{}: got {:?}",
            face.name,
            t.execute
        );
        t
    }

    /// CR 701.21a: Juju Bubble's "When you play a card, sacrifice this
    /// artifact." and Illusory Demon's "When you cast a spell, sacrifice this
    /// creature." only move their own source to the graveyard, so the cast they
    /// watch costs their controller the permanent and pays nothing off.
    /// Recycle's "Whenever you play a card, draw a card." is a cast payoff
    /// (CR 601.1a).
    #[test]
    fn self_sacrifice_cast_trigger_is_not_a_cast_payoff() {
        let juju = parsed_face(JUJU_BUBBLE, "Juju Bubble", CoreType::Artifact);
        let demon = parsed_face(ILLUSORY_DEMON, "Illusory Demon", CoreType::Creature);
        let recycle = parsed_face(RECYCLE, "Recycle", CoreType::Enchantment);
        self_sacrifice_trigger(&juju, TriggerMode::PlayCard);
        self_sacrifice_trigger(&demon, TriggerMode::SpellCast);
        assert!(recycle
            .triggers
            .iter()
            .any(|t| t.mode == TriggerMode::PlayCard && t.play_origin_qualifier.is_none()));

        let f = detect(&[entry(juju, 4), entry(demon, 4), entry(recycle, 1)]);
        assert_eq!(f.payoff_names, vec!["Recycle".to_string()]);
        assert_eq!(f.cast_payoff_count, 1);
        assert!(!f.payoff_names.iter().any(|n| n == "Juju Bubble"));
        assert!(!f.payoff_names.iter().any(|n| n == "Illusory Demon"));
    }

    /// CR 701.21a: the predicate holds for a trigger whose only instruction
    /// sacrifices its source (Juju Bubble, Illusory Demon), and not for
    /// Recycle's draw or Dreamcatcher's "you may sacrifice this creature. If
    /// you do, draw a card.", whose sacrifice buys a card.
    #[test]
    fn trigger_only_sacrifices_its_source_keeps_a_sacrifice_that_buys_something() {
        let juju = parsed_face(JUJU_BUBBLE, "Juju Bubble", CoreType::Artifact);
        let demon = parsed_face(ILLUSORY_DEMON, "Illusory Demon", CoreType::Creature);
        let recycle = parsed_face(RECYCLE, "Recycle", CoreType::Enchantment);
        let dreamcatcher = parsed_face(DREAMCATCHER, "Dreamcatcher", CoreType::Creature);
        assert!(trigger_only_sacrifices_its_source(self_sacrifice_trigger(
            &juju,
            TriggerMode::PlayCard
        )));
        assert!(trigger_only_sacrifices_its_source(self_sacrifice_trigger(
            &demon,
            TriggerMode::SpellCast
        )));
        let recycle_play = recycle
            .triggers
            .iter()
            .find(|t| t.mode == TriggerMode::PlayCard)
            .expect("Recycle parses a PlayCard trigger");
        assert!(!trigger_only_sacrifices_its_source(recycle_play));
        let dreamcatcher_cast: Vec<_> = dreamcatcher
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::SpellCast)
            .collect();
        assert_eq!(
            dreamcatcher_cast.len(),
            1,
            "got {:?}",
            dreamcatcher.triggers
        );
        assert_dreamcatcher_shape(dreamcatcher_cast[0]);
        assert!(!trigger_only_sacrifices_its_source(dreamcatcher_cast[0]));
    }

    /// Dreamcatcher's "Whenever you cast a Spirit or Arcane spell, you may
    /// sacrifice this creature. If you do, draw a card." as parsed: an optional
    /// caster-scoped cast trigger over Spirit or Arcane, an optional sacrifice of
    /// itself (CR 701.21a), and a draw conditioned on that sacrifice (CR 608.2c:
    /// "if you do").
    fn assert_dreamcatcher_shape(t: &TriggerDefinition) {
        assert_eq!(t.mode, TriggerMode::SpellCast);
        assert_eq!(t.valid_target, Some(TargetFilter::Controller));
        let subtype = |name: &str| {
            TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Subtype(name.to_string())],
                ..TypedFilter::default()
            })
        };
        assert_eq!(
            t.valid_card,
            Some(TargetFilter::Or {
                filters: vec![subtype("Spirit"), subtype("Arcane")],
            }),
        );
        assert!(t.optional, "the trigger-level 'you may'");
        let execute = t
            .execute
            .as_deref()
            .expect("Dreamcatcher's trigger has an effect");
        assert!(execute.optional, "the sacrifice is optional");
        assert!(
            matches!(
                &*execute.effect,
                Effect::Sacrifice {
                    target: TargetFilter::SelfRef,
                    count: SacrificeSelection::Count(QuantityExpr::Fixed { value: 1 }),
                    ..
                }
            ),
            "got {:?}",
            execute.effect
        );
        let draw = execute
            .sub_ability
            .as_deref()
            .expect("the 'if you do' draw");
        assert!(
            matches!(
                &*draw.effect,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                }
            ),
            "got {:?}",
            draw.effect
        );
        assert_eq!(draw.condition, Some(AbilityCondition::effect_performed()));
    }

    const KLAW_MASTER_OF_SOUND: &str = "Deathtouch\nWhenever you play a card from exile, Klaw gains indestructible until end of turn.\nWhenever Klaw deals combat damage to a player, look at the top card of that player's library, then exile it face down. You may play it for as long as it remains exiled. Mana of any type can be spent to cast a spell this way.";
    const SHADOW_OF_THE_GOBLIN: &str = "Unreliable Visions — At the beginning of your first main phase, discard a card. If you do, draw a card.\nUndying Vengeance — Whenever you play a land or cast a spell from anywhere other than your hand, this enchantment deals 1 damage to each opponent.";

    /// The one `PlayCard` trigger on `face`, caster-scoped, any card, with no
    /// linked-exile qualifier: every conjunct but the cast origin accepts it.
    fn sole_play_card_trigger(face: &CardFace) -> &TriggerDefinition {
        let found: Vec<_> = face
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::PlayCard)
            .collect();
        assert_eq!(found.len(), 1, "{}: got {:?}", face.name, face.triggers);
        let t = found[0];
        assert_eq!(
            t.valid_target,
            Some(TargetFilter::Controller),
            "{}",
            face.name
        );
        assert_eq!(t.valid_card, None, "{}", face.name);
        assert_eq!(t.play_origin_qualifier, None, "{}", face.name);
        assert!(!trigger_only_sacrifices_its_source(t), "{}", face.name);
        t
    }

    /// CR 601.2a: Klaw, Master of Sound's "Whenever you play a card from exile"
    /// and Shadow of the Goblin's "Whenever you play a land or cast a spell from
    /// anywhere other than your hand" pay off only casts from a named origin,
    /// which a deck-time walk cannot supply, so neither is a spellslinger
    /// payoff. Recycle's unqualified trigger is (CR 601.1a).
    #[test]
    fn origin_constrained_play_trigger_is_not_a_deck_cast_payoff() {
        let klaw = parsed_face(
            KLAW_MASTER_OF_SOUND,
            "Klaw, Master of Sound",
            CoreType::Creature,
        );
        let shadow = parsed_face(
            SHADOW_OF_THE_GOBLIN,
            "Shadow of the Goblin",
            CoreType::Enchantment,
        );
        let recycle = parsed_face(RECYCLE, "Recycle", CoreType::Enchantment);
        assert_eq!(
            sole_play_card_trigger(&klaw).spell_cast_origin,
            OriginConstraint::Equals(Zone::Exile)
        );
        assert_eq!(
            sole_play_card_trigger(&shadow).spell_cast_origin,
            OriginConstraint::NotEquals(Zone::Hand)
        );
        assert_eq!(
            sole_play_card_trigger(&recycle).spell_cast_origin,
            OriginConstraint::Any
        );

        let f = detect(&[entry(klaw, 4), entry(shadow, 4), entry(recycle, 1)]);
        assert_eq!(f.payoff_names, vec!["Recycle".to_string()]);
        assert_eq!(f.cast_payoff_count, 1);
    }

    const VOLTAIC_VISIONARY: &str = "{T}: This creature deals 2 damage to you. Exile the top card of your library. You may play that card this turn. Activate only as a sorcery.\nWhen you play a card exiled with this creature, transform this creature.";
    const FIRE_LORD_ZUKO: &str = "Firebending X, where X is Fire Lord Zuko's power. (Whenever this creature attacks, add X {R}. This mana lasts until end of combat.)\nWhenever you cast a spell from exile and whenever a permanent you control enters from exile, put a +1/+1 counter on each creature you control.";

    /// CR 601.1a + CR 601.2a + CR 607.2a + CR 400.11: origin compatibility on
    /// the parsed real triggers. Klaw, Master of Sound ("from exile") and
    /// Shadow of the Goblin ("from anywhere other than your hand") admit only a
    /// matching live cast and nothing at deck time; Recycle admits every cast,
    /// as does The Endstone's `SpellCast` half; Voltaic Visionary's linked exile admits none; Fire Lord Zuko's
    /// `SpellCast` "from exile" is origin-checked live and keeps its
    /// pre-existing deck-time credit.
    #[test]
    fn origin_constrained_play_trigger_pays_off_only_a_matching_cast() {
        let klaw = parsed_face(
            KLAW_MASTER_OF_SOUND,
            "Klaw, Master of Sound",
            CoreType::Creature,
        );
        let shadow = parsed_face(
            SHADOW_OF_THE_GOBLIN,
            "Shadow of the Goblin",
            CoreType::Enchantment,
        );
        let recycle = parsed_face(RECYCLE, "Recycle", CoreType::Enchantment);
        let endstone = parsed_face(THE_ENDSTONE, "The Endstone", CoreType::Artifact);
        let visionary = parsed_face(VOLTAIC_VISIONARY, "Voltaic Visionary", CoreType::Creature);
        let zuko = parsed_face(FIRE_LORD_ZUKO, "Fire Lord Zuko", CoreType::Creature);
        let klaw_t = sole_play_card_trigger(&klaw);
        let shadow_t = sole_play_card_trigger(&shadow);
        let recycle_t = sole_play_card_trigger(&recycle);
        let visionary_t: Vec<_> = visionary
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::PlayCard)
            .collect();
        assert_eq!(visionary_t.len(), 1, "got {:?}", visionary.triggers);
        let visionary_t = visionary_t[0];
        assert_eq!(
            visionary_t.play_origin_qualifier,
            Some(PlayOriginQualifier::ExiledWithSource)
        );
        let zuko_t: Vec<_> = zuko
            .triggers
            .iter()
            .filter(|t| t.mode == TriggerMode::SpellCast)
            .collect();
        assert_eq!(zuko_t.len(), 1, "got {:?}", zuko.triggers);
        let zuko_t = zuko_t[0];
        assert_eq!(
            zuko_t.spell_cast_origin,
            OriginConstraint::Equals(Zone::Exile)
        );
        assert_eq!(zuko_t.valid_target, Some(TargetFilter::Controller));
        assert_eq!(zuko_t.valid_card, None);

        let live = |zone| PayoffCast::From(zone);
        // Klaw: "from exile".
        assert!(play_origin_admits(klaw_t, live(Some(Zone::Exile))));
        assert!(!play_origin_admits(klaw_t, live(Some(Zone::Hand))));
        assert!(!play_origin_admits(klaw_t, PayoffCast::AnyCast));
        // Shadow: "from anywhere other than your hand"; `None` is another
        // player's hand or outside the game (CR 400.11), not your hand.
        assert!(play_origin_admits(shadow_t, live(Some(Zone::Graveyard))));
        assert!(!play_origin_admits(shadow_t, live(Some(Zone::Hand))));
        assert!(play_origin_admits(shadow_t, live(None)));
        assert!(!play_origin_admits(shadow_t, PayoffCast::AnyCast));
        // Recycle: any origin.
        for cast in [
            live(Some(Zone::Hand)),
            live(Some(Zone::Exile)),
            live(None),
            PayoffCast::AnyCast,
        ] {
            assert!(play_origin_admits(recycle_t, cast), "{cast:?}");
            assert!(!play_origin_admits(visionary_t, cast), "{cast:?}");
        }
        // Fire Lord Zuko's `SpellCast` "from exile".
        assert!(play_origin_admits(zuko_t, live(Some(Zone::Exile))));
        assert!(!play_origin_admits(zuko_t, live(Some(Zone::Hand))));
        assert!(play_origin_admits(zuko_t, PayoffCast::AnyCast));

        // The live payoff walk over the whole face.
        assert!(is_cast_payoff_for_cast_parts(
            &klaw.triggers,
            Some(Zone::Exile)
        ));
        assert!(!is_cast_payoff_for_cast_parts(
            &klaw.triggers,
            Some(Zone::Hand)
        ));
        assert!(is_cast_payoff_for_cast_parts(
            &recycle.triggers,
            Some(Zone::Hand)
        ));
        assert!(is_cast_payoff_for_cast_parts(
            &endstone.triggers,
            Some(Zone::Hand)
        ));
        assert!(!is_cast_payoff_for_cast_parts(
            &zuko.triggers,
            Some(Zone::Hand)
        ));
        assert!(!is_cast_payoff_parts(&klaw.triggers));
        assert!(!is_cast_payoff_parts(&shadow.triggers));
    }

    #[test]
    fn detects_nth_spell_payoff() {
        // SpellCast + fire-time NthSpellThisTurn. CR 603.2.
        let mut c = creature_face("Spectral Sailor Shape");
        let mut t = TriggerDefinition::new(TriggerMode::SpellCast);
        t.constraint = Some(TriggerConstraint::NthSpellThisTurn {
            n: 2,
            comparator: engine::types::ability::Comparator::EQ,
            filter: None,
        });
        c.triggers.push(t);
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.nth_spell_payoff_count, 2);
    }

    #[test]
    fn detects_copy_effect_spell() {
        // AbilityKind::Spell + CopySpell → copy_effect_count. CR 707.10.
        let mut c = instant_face("Twincast Shape");
        c.mana_cost = ManaCost::generic(2);
        c.abilities.push(spell_ability(copy_spell_effect()));
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.copy_effect_count, 2);
    }

    #[test]
    fn copy_effect_on_activated_ability_excluded() {
        // AbilityKind::Activated + CopySpell → NOT counted. Dualcaster Mage shape.
        // CR 707.10: only spell-kind copies are spellslinger payoffs here.
        let mut c = creature_face("Dualcaster Mage Shape");
        c.abilities.push(AbilityDefinition::new(
            AbilityKind::Activated,
            copy_spell_effect(),
        ));
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.copy_effect_count, 0);
    }

    #[test]
    fn detects_cantrip_via_control_helper() {
        // Dig dest=None (Brainstorm shape) → cantrip. Delegates to is_card_draw_parts.
        // CR 121.1.
        let mut c = instant_face("Brainstorm Shape");
        c.mana_cost = ManaCost::generic(1);
        c.abilities.push(spell_ability(Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 3 },
            destination: None,
            keep_count: Some(3),
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: engine::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: engine::types::ability::DigRestOrder::Preserve,
            reveal: false,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint: None,
        }));
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.cantrip_count, 4);
    }

    #[test]
    fn impulse_dig_to_exile_excluded_from_cantrip() {
        // Dig dest=Exile → impulse-cast, NOT a cantrip. Same carve-out as control.rs.
        // CR 121.1: drawing moves cards to hand; exile does not.
        let mut c = sorcery_face("Light Up the Stage Shape");
        c.mana_cost = ManaCost::generic(2);
        c.abilities.push(spell_ability(Effect::Dig {
            player: TargetFilter::Controller,
            count: QuantityExpr::Fixed { value: 2 },
            destination: Some(Zone::Exile),
            keep_count: Some(2),
            keep_count_expr: None,
            up_to: false,
            filter: TargetFilter::Any,
            rest_destination: None,
            rest_remainder: engine::types::ability::DigRestRemainder::Route,
            rest_split_top_count: None,
            rest_order: engine::types::ability::DigRestOrder::Preserve,
            reveal: false,
            enter_tapped: false,
            enters_attacking: false,
            source: DigSource::Library,
            enter_with_counters: vec![],
            second_keep: None,
            constraint: None,
        }));
        let f = detect(&[entry(c, 4)]);
        // impulse-dig should NOT count as cantrip
        assert_eq!(f.cantrip_count, 0);
        // but it IS a low-curve sorcery (MV 2)
        assert_eq!(f.low_curve_spell_count, 4);
    }

    #[test]
    fn detects_burn_to_player() {
        // DealDamage target=Any hits players. CR 120.3.
        let mut c = instant_face("Lightning Bolt Shape");
        c.mana_cost = ManaCost::generic(1);
        c.abilities.push(spell_ability(deal_damage_any()));
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.burn_player_count, 4);
    }

    #[test]
    fn creature_only_damage_excluded_from_burn() {
        // DealDamage target=Typed(Creature) — Pyroclasm shape. Must NOT count as
        // burn-to-player since it cannot hit players directly. CR 120.3.
        let mut c = sorcery_face("Pyroclasm Shape");
        c.mana_cost = ManaCost::generic(2);
        c.abilities.push(spell_ability(deal_damage_creature_only()));
        let f = detect(&[entry(c, 2)]);
        assert_eq!(f.burn_player_count, 0);
    }

    #[test]
    fn commitment_clamps_to_one() {
        // Huge prowess count → commitment clamps at 1.0.
        let mut c = creature_face("Monk");
        c.keywords.push(Keyword::Prowess);
        let f = detect(&[entry(c, 60)]);
        assert!(
            f.commitment <= 1.0,
            "commitment must clamp ≤ 1.0, got {}",
            f.commitment
        );
        assert_eq!(f.commitment, 1.0);
    }

    #[test]
    fn commitment_above_floor_for_izzet_prowess_baseline() {
        // Simulate ~37-card nonland Izzet Prowess:
        // 12 prowess creatures + 20 low-curve IS spells.
        let mut prowess_c = creature_face("Prowler");
        prowess_c.keywords.push(Keyword::Prowess);
        let mut bolt = instant_face("Bolt");
        bolt.mana_cost = ManaCost::generic(1);
        let deck = vec![entry(prowess_c, 12), entry(bolt, 20)];
        let f = detect(&deck);
        assert!(
            f.commitment > 0.7,
            "Izzet Prowess baseline should commit > 0.7, got {}",
            f.commitment
        );
    }

    #[test]
    fn commitment_above_floor_for_burn() {
        // Mono-Red Burn: ~36 nonland, 0 payoffs, 28 low-curve IS.
        // spell_density = 28/36 ≈ 0.778 → commitment ≈ 0.778.
        // CR 121.1 (card-draw) baseline used elsewhere; here we lock in the
        // burn calibration anchor at > 0.40 so the doc claim stays enforced.
        let mut bolt = instant_face("Bolt");
        bolt.mana_cost = ManaCost::generic(1);
        let deck = vec![entry(bolt, 28), entry(creature_face("Bear"), 8)];
        let f = detect(&deck);
        assert!(
            f.commitment > 0.40,
            "Burn should hit calibration floor 0.40, got {}",
            f.commitment
        );
    }

    #[test]
    fn commitment_below_floor_for_midrange() {
        // Vanilla midrange: 24 creatures + 12 expensive non-IS spells.
        let mut expensive = creature_face("Titan");
        expensive.mana_cost = ManaCost::generic(6);
        let deck = vec![entry(creature_face("Bear"), 24), entry(expensive, 12)];
        let f = detect(&deck);
        assert!(
            f.commitment < 0.10,
            "Vanilla midrange should be below 0.10, got {}",
            f.commitment
        );
    }

    #[test]
    fn payoff_names_includes_prowess_and_cast_payoff_only() {
        // payoff_names must contain prowess + cast_payoff cards, NOT burn or copy cards.
        let mut prowess_c = creature_face("Monk");
        prowess_c.keywords.push(Keyword::Prowess);

        let mut payoff_c = creature_face("Archmage");
        payoff_c
            .triggers
            .push(cast_payoff_trigger(TriggerMode::SpellCast, None));

        let mut burn = instant_face("Bolt");
        burn.mana_cost = ManaCost::generic(1);
        burn.abilities.push(spell_ability(deal_damage_any()));

        let mut copier = instant_face("Twincast");
        copier.mana_cost = ManaCost::generic(2);
        copier.abilities.push(spell_ability(copy_spell_effect()));

        let f = detect(&[
            entry(prowess_c, 4),
            entry(payoff_c, 4),
            entry(burn, 4),
            entry(copier, 4),
        ]);

        assert!(f.payoff_names.iter().any(|i| i == "Monk"));
        assert!(f.payoff_names.iter().any(|i| i == "Archmage"));
        assert!(!f.payoff_names.iter().any(|i| i == "Bolt"));
        assert!(!f.payoff_names.iter().any(|i| i == "Twincast"));
    }

    #[test]
    fn payoff_names_dedup() {
        // 4 copies of the same prowess creature → one entry in payoff_names.
        let mut c = creature_face("Monastery Swiftspear");
        c.keywords.push(Keyword::Prowess);
        let f = detect(&[entry(c, 4)]);
        let count = f
            .payoff_names
            .iter()
            .filter(|n| n.as_str() == "Monastery Swiftspear")
            .count();
        assert_eq!(
            count, 1,
            "payoff_names should have exactly one entry per unique face"
        );
    }

    #[test]
    fn burn_to_player_target_filter_player_variant() {
        // TargetFilter::Player also qualifies (not just Any). CR 120.3.
        let mut c = instant_face("Direct Damage");
        c.mana_cost = ManaCost::generic(1);
        c.abilities.push(spell_ability(deal_damage_player()));
        let f = detect(&[entry(c, 4)]);
        assert_eq!(f.burn_player_count, 4);
    }
}

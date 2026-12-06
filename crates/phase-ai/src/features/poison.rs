//! Poison feature — structural detection of the alternate-win poison clock.
//!
//! Parser AST verification — VERIFIED against engine source:
//! - `Keyword::Toxic(u32)` at `crates/phase-ast/src/types/keywords.rs`
//!   (CR 702.164: "Toxic N — when this creature deals combat damage to a
//!   player, that player gets N poison counters").
//! - `Keyword::Infect` at `crates/phase-ast/src/types/keywords.rs`
//!   (CR 702.90: damage to players is dealt as poison counters).
//! - `Keyword::Poisonous(u32)` at `crates/phase-ast/src/types/keywords.rs`
//!   (CR 702.70).
//! - `Effect::GivePlayerCounter { counter_kind, count, target }` at
//!   `crates/phase-ast/src/types/ability.rs`; `PlayerCounterKind::Poison` at
//!   `crates/phase-ast/src/types/player.rs` (CR 122.1f). Note this effect scopes
//!   by `TargetFilter`, NOT by `CountScope` — the sibling `QuantityRef` arm at
//!   `ability.rs:5443` is a counter *reader*, not a granter.
//! - `Effect::Proliferate` / `Effect::ProliferateTarget { target }` at
//!   `crates/phase-ast/src/types/ability.rs` (CR 701.34a).
//!
//! No parser remediation required — every axis is expressible over existing
//! typed AST.
//!
//! ## Why this axis exists
//!
//! CR 104.3d makes ten poison counters a loss condition entirely independent of
//! life total, and `Player.poison_counters` is a dedicated engine field
//! (`crates/engine/src/types/player.rs:117`). The AI's evaluation is
//! life-total-centric, so a deck whose whole clock is poison reads as doing
//! nothing. This axis lets a policy see the second clock.
//!
//! ## Boundary with `plus_one_counters`
//!
//! `plus_one_counters` already counts `Effect::Proliferate` as a +1/+1 counter
//! enabler. That overlap is intentional and the axes stay independent: one
//! proliferate card genuinely serves both decks, and a Hardened Scales deck
//! scores high there while scoring ~0 here (no poison sources).

use engine::game::DeckEntry;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Effect, PlayerFilter, PlayerRelation, TargetFilter,
};
use engine::types::card_type::CoreType;
use engine::types::keywords::Keyword;
use engine::types::player::PlayerCounterKind;

use crate::ability_chain::{collect_scoped_effects, collect_scoped_nodes, AbilityScope};
use crate::features::commitment;

/// Commitment at or above which the poison clock is a real plan for this deck
/// rather than an incidental splash. Gates `PoisonClockPolicy::activation`.
pub const POISON_CLOCK_FLOOR: f32 = 0.35;

/// CR 104.3d + CR 122.1f: per-deck poison-clock classification.
///
/// Populated once per game from `DeckEntry` data. Detection is structural over
/// `CardFace.keywords` and `CardFace.abilities` — never by card name.
#[derive(Debug, Clone, Default)]
pub struct PoisonFeature {
    /// Creatures that convert combat damage into poison counters — CR 702.164
    /// Toxic, CR 702.90 Infect, CR 702.70 Poisonous.
    pub source_count: u32,
    /// Cards whose effect chain gives poison counters to opponents outright,
    /// without needing combat damage (CR 122.1f).
    pub direct_count: u32,
    /// Cards that proliferate (CR 701.34a) — the accelerant on an established
    /// poison clock.
    pub proliferate_count: u32,
    /// `0.0..=1.0` — how central the poison clock is to this deck. Consumed by
    /// `PoisonClockPolicy::activation` as the single scaling knob.
    pub commitment: f32,
}

/// Structural detection over each `DeckEntry`'s `CardFace` AST.
pub fn detect(deck: &[DeckEntry]) -> PoisonFeature {
    if deck.is_empty() {
        return PoisonFeature::default();
    }

    let mut source_count = 0u32;
    let mut direct_count = 0u32;
    let mut proliferate_count = 0u32;
    let mut total_nonland = 0u32;

    for entry in deck {
        let face = &entry.card;
        if !face.card_type.core_types.contains(&CoreType::Land) {
            total_nonland = total_nonland.saturating_add(entry.count);
        }

        // Deck time asks "can this card ever advance the clock", so a poison
        // mode of a modal card counts here even though the mode has not been
        // chosen. The live policy asks the narrower question at the seam where
        // the mode IS chosen — see `AbilityScope`.
        if is_poison_source_parts(&face.card_type.core_types, &face.keywords) {
            source_count = source_count.saturating_add(entry.count);
        }
        if opponent_poison_recipients_parts(&face.abilities, AbilityScope::Potential).is_some() {
            direct_count = direct_count.saturating_add(entry.count);
        }
        if proliferates_parts(&face.abilities, AbilityScope::Potential) {
            proliferate_count = proliferate_count.saturating_add(entry.count);
        }
    }

    let commitment =
        compute_commitment(source_count, direct_count, proliferate_count, total_nonland);

    PoisonFeature {
        source_count,
        direct_count,
        proliferate_count,
        commitment,
    }
}

/// Calibration: Modern Infect (12 infect creatures + 2 proliferate over 37
/// nonland) → commitment ≈ 0.90. Anti-calibration: a superfriends deck running
/// 2 proliferate cards and no poison source → ≈ 0.06, far below
/// `POISON_CLOCK_FLOOR`; UW control → 0.0.
///
/// Weighted sum rather than geometric mean: missing pillars are tolerable here.
/// A dedicated Infect deck runs zero direct-poison spells and often zero
/// proliferate, and must still read as fully committed.
fn compute_commitment(
    source_count: u32,
    direct_count: u32,
    proliferate_count: u32,
    total_nonland: u32,
) -> f32 {
    commitment::weighted_sum(&[
        // Full pillar at ~15 sources per 60 nonland — a dedicated poison deck.
        (
            0.65 / 15.0,
            commitment::density_per_60(source_count, total_nonland),
        ),
        // Direct poison is rarer per deck, so it saturates sooner.
        (
            0.20 / 6.0,
            commitment::density_per_60(direct_count, total_nonland),
        ),
        // Proliferate alone is never a poison plan — it only accelerates one.
        (
            0.15 / 8.0,
            commitment::density_per_60(proliferate_count, total_nonland),
        ),
    ])
}

/// CR 702.164 / CR 702.90 / CR 702.70: a creature whose combat damage becomes
/// poison counters. Non-creature faces never qualify — all three keywords are
/// combat-damage abilities.
pub(crate) fn is_poison_source_parts(core_types: &[CoreType], keywords: &[Keyword]) -> bool {
    if !core_types.contains(&CoreType::Creature) {
        return false;
    }
    keywords.iter().any(|k| {
        matches!(
            k,
            Keyword::Toxic(_) | Keyword::Infect | Keyword::Poisonous(_)
        )
    })
}

/// CR 702.90b / CR 702.164c / CR 702.70a: how many poison counters this
/// creature's combat damage to a PLAYER would produce.
///
/// * Infect (CR 702.90b) converts the damage itself, so it yields `power`;
///   CR 702.90f makes multiple instances redundant.
/// * Toxic (CR 702.164c) adds the creature's total toxic value, which
///   CR 702.164b defines as the SUM of every toxic ability's N.
/// * Poisonous N (CR 702.70a) is a separate triggered ability per instance.
///
/// Parts-based so the arithmetic is testable without a `GameObject`; the live
/// caller passes `obj.card_types.core_types`, `obj.keywords`, and `obj.power`.
pub(crate) fn poison_yield_parts(core_types: &[CoreType], keywords: &[Keyword], power: i32) -> u32 {
    if !is_poison_source_parts(core_types, keywords) {
        return 0;
    }
    let mut has_infect = false;
    let mut flat = 0u32;
    for keyword in keywords {
        match keyword {
            Keyword::Infect => has_infect = true,
            Keyword::Toxic(n) | Keyword::Poisonous(n) => flat = flat.saturating_add(*n),
            _ => {}
        }
    }
    // CR 702.90b: damage dealt to a player by an infect source becomes that
    // many poison counters. Negative or absent power deals no damage.
    let from_infect = if has_infect {
        u32::try_from(power).unwrap_or(0)
    } else {
        0
    };
    from_infect.saturating_add(flat)
}

/// CR 102.3 + CR 810.10: which opponents a direct-poison effect is guaranteed to reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PoisonRecipients {
    /// One opponent: a target, or a scope that may pass over some opponents.
    One,
    /// CR 810.10: every opponent, each getting its own counters.
    EachOpponent,
}

/// CR 102.3: the widest opponent reach of the poison counters an ability tree
/// gives, walked at `scope`; `None` when no recipient can be an opponent.
///
/// Under a `player_scope` the resolver rebinds `Controller` to each scoped
/// player, so "each opponent gets a poison counter" counts. An unscoped
/// `Controller` / `SelfRef` recipient is a drawback, not a payoff (Phyrexian
/// Vatmother).
pub(crate) fn opponent_poison_recipients_parts<'a>(
    abilities: impl IntoIterator<Item = &'a AbilityDefinition>,
    scope: AbilityScope,
) -> Option<PoisonRecipients> {
    abilities
        .into_iter()
        .flat_map(|ability| collect_scoped_nodes(ability, scope))
        .filter_map(|node| match &*node.effect {
            Effect::GivePlayerCounter {
                counter_kind: PlayerCounterKind::Poison,
                target,
                ..
            } => poison_recipients(target, node.player_scope.as_ref()),
            _ => None,
        })
        .max()
}

fn poison_recipients(
    target: &TargetFilter,
    scope: Option<&PlayerFilter>,
) -> Option<PoisonRecipients> {
    match (target, scope) {
        (TargetFilter::Controller, Some(PlayerFilter::Opponent)) => {
            Some(PoisonRecipients::EachOpponent)
        }
        (TargetFilter::Controller, Some(scope)) => {
            scope_reaches_only_opponents(scope).then_some(PoisonRecipients::One)
        }
        _ => filter_can_hit_opponent(target).then_some(PoisonRecipients::One),
    }
}

/// CR 102.3: whether a `player_scope` reaches only opponents of the
/// controller; a scope that can include the controller is not credited, because
/// the AI does not weigh poison it gives itself.
fn scope_reaches_only_opponents(scope: &PlayerFilter) -> bool {
    match scope {
        PlayerFilter::Opponent
        | PlayerFilter::OpponentLostLife
        | PlayerFilter::OpponentGainedLife
        | PlayerFilter::OpponentDealtDamage { .. }
        | PlayerFilter::OpponentAttacked { .. }
        | PlayerFilter::OpponentAttackingEnchantedPlayer
        | PlayerFilter::OpponentOtherThanTriggering
        | PlayerFilter::DefendingPlayer => true,
        // These narrow the `relation` population, so an `Opponent` base stays opponent-only.
        PlayerFilter::AllExcept { relation, .. }
        | PlayerFilter::PerformedActionThisWay { relation, .. }
        | PlayerFilter::ControlsCount { relation, .. }
        | PlayerFilter::PlayerAttribute { relation, .. }
        | PlayerFilter::TrackedSetPossessor { relation, .. } => {
            matches!(relation, PlayerRelation::Opponent)
        }
        PlayerFilter::AnyOf { filters } => {
            !filters.is_empty() && filters.iter().all(scope_reaches_only_opponents)
        }
        // Each can name the controller, e.g. an opponent of a triggering opponent.
        PlayerFilter::Controller
        | PlayerFilter::All
        | PlayerFilter::HasLostTheGame
        | PlayerFilter::HighestSpeed
        | PlayerFilter::ZoneChangedThisWay
        | PlayerFilter::OwnersOfCardsExiledBySource
        | PlayerFilter::TriggeringPlayer
        | PlayerFilter::TriggeringSourceController
        | PlayerFilter::OpponentOfTriggeringPlayer
        | PlayerFilter::OpponentOfTriggeringPlayerNotAttacked
        | PlayerFilter::VotedFor { .. }
        | PlayerFilter::ParentObjectTargetController
        | PlayerFilter::ChosenPlayer { .. }
        | PlayerFilter::ParentObjectTargetOwner
        | PlayerFilter::GrantingObjectCaster
        | PlayerFilter::TargetPlayer
        | PlayerFilter::DeclaredPlayers { .. } => false,
    }
}

/// True when a `TargetFilter` can resolve to a player other than the ability's
/// controller. Mirrors `landfall::filter_matches_land_you_control`'s recursion,
/// including the CR 109.3 conjunction rule for `And`.
///
/// Player-scope arms follow `game::filter::player_matches_target_filter_with`,
/// the engine's authority for matching a player against a `TargetFilter`.
fn filter_can_hit_opponent(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Opponent | TargetFilter::Player | TargetFilter::Any => true,
        TargetFilter::Typed(typed) => !matches!(typed.controller, Some(ControllerRef::You)),
        TargetFilter::Or { filters } => filters.iter().any(filter_can_hit_opponent),
        // CR 109.3: every constraint of an `And` must hold for the match.
        TargetFilter::And { filters } => filters.iter().all(filter_can_hit_opponent),
        // A negated scope hits an opponent exactly when some opponent is NOT
        // matched by the inner filter — so `Not { SelfRef }` and
        // `Not { Typed(controller: You) }` ("each other player") are poison
        // payoffs, while `Not { Opponent }` resolves to you alone and is not.
        TargetFilter::Not { filter } => !filter_matches_every_opponent(filter),
        _ => false,
    }
}

/// True when EVERY opponent matches `filter`, the complement
/// `filter_can_hit_opponent` needs to decide a negated scope. Anything this
/// function cannot prove universal answers `false`, which makes the negation
/// fail open toward "can hit an opponent" only for scopes that genuinely leave
/// an opponent unmatched.
fn filter_matches_every_opponent(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Opponent | TargetFilter::Player | TargetFilter::Any => true,
        TargetFilter::Typed(typed) => {
            typed.type_filters.is_empty()
                && matches!(typed.controller, Some(ControllerRef::Opponent))
        }
        // Universality distributes the opposite way from `filter_can_hit_opponent`:
        // an `Or` covers every opponent as soon as one branch does, an `And`
        // only when all of them do (CR 109.3).
        TargetFilter::Or { filters } => filters.iter().any(filter_matches_every_opponent),
        TargetFilter::And { filters } => filters.iter().all(filter_matches_every_opponent),
        // Double negation: `Not { X }` covers every opponent exactly when `X`
        // covers none.
        TargetFilter::Not { filter } => !filter_can_hit_opponent(filter),
        _ => false,
    }
}

/// CR 701.34a: an ability tree containing either proliferate form, walked at
/// `scope`.
pub(crate) fn proliferates_parts<'a>(
    abilities: impl IntoIterator<Item = &'a AbilityDefinition>,
    scope: AbilityScope,
) -> bool {
    abilities.into_iter().any(|ability| {
        collect_scoped_effects(ability, scope).iter().any(|effect| {
            matches!(
                effect,
                Effect::Proliferate | Effect::ProliferateTarget { .. }
            )
        })
    })
}

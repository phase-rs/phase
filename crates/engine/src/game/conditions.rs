//! Shared game-state predicate helpers used by multiple condition evaluators.
//!
//! Each function here eliminates duplication across two or more of:
//! `layers.rs` (StaticCondition), `triggers.rs` (TriggerCondition),
//! `effects/mod.rs` (AbilityCondition), and `replacement.rs` (ReplacementCondition).

use crate::game::combat::AttackTarget;
use crate::game::game_object::GameObject;
use crate::game::object_reads::Reader;
use crate::game::targeting::source_attachment_host;
use crate::types::ability::{DamageKindFilter, ResolvedAbility};
use crate::types::card_type::CoreType;
use crate::types::counter::CounterMatch;
use crate::types::game_state::{GameState, LKISnapshot};
use crate::types::identifiers::ObjectId;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::triggers::AttackTargetFilter;
use crate::types::zones::Zone;

/// CR 122.1: True when `obj` has at least `minimum` (and at most `maximum` if specified)
/// counters matching `counters`. `CounterMatch::Any` totals all counter types;
/// `CounterMatch::OfType(ct)` matches only that counter type.
/// Used for HasCounters evaluation in StaticCondition and TriggerCondition.
pub(crate) fn counter_condition_matches(
    obj: &GameObject,
    counters: &CounterMatch,
    minimum: u32,
    maximum: Option<u32>,
) -> bool {
    counter_count_within_bounds(
        counters.count_in(obj.counters(Reader::Ability)),
        minimum,
        maximum,
    )
}

/// CR 500.8 + CR 506.1 + CR 506.2: True while the turn's FIRST combat phase is
/// the phase currently in progress. The printed condition names the current
/// phase ("it's the first combat phase of the turn"), so a combat phase that
/// merely STARTED earlier this turn no longer satisfies it once that phase has
/// ended (postcombat main, end step), and an added combat phase makes it false
/// while the second one is in progress. `Phase::group` recovers the CR 506.1
/// phase from the engine's flattened step variants, so every combat step
/// (beginning of combat through end of combat) answers true. Shared by the
/// static-condition, trigger, and ability evaluators so the three cannot drift
/// apart.
pub(crate) fn first_combat_phase_in_progress(state: &GameState) -> bool {
    state.phase.group() == crate::types::phase::PhaseGroup::Combat
        && state.steps_started_this_turn.count(Phase::BeginCombat) == 1
}

/// CR 122.1 + CR 608.2h: LKI counterpart to [`counter_condition_matches`]
/// for a triggered source that no longer has an exact live object. Both
/// helpers deliberately share the same CounterMatch/count semantics.
pub(crate) fn counter_condition_matches_lki(
    lki: &LKISnapshot,
    counters: &CounterMatch,
    minimum: u32,
    maximum: Option<u32>,
) -> bool {
    counter_count_within_bounds(
        counters.count_in(lki.counters.read(Reader::Ability)),
        minimum,
        maximum,
    )
}

/// CR 122.1: Compare an exact counter total against a threshold band. The
/// comparison is done in `u64` so a total above `u32::MAX` is never equated
/// with an upper bound it actually exceeds.
pub(crate) fn counter_count_within_bounds(count: u64, minimum: u32, maximum: Option<u32>) -> bool {
    count >= u64::from(minimum) && maximum.is_none_or(|max| count <= u64::from(max))
}

/// CR 110.5b + CR 110.5d: True when the source object is on the battlefield AND tapped.
/// Use in static-condition evaluation where CR 110.5d requires the zone guard
/// (cards not on the battlefield are neither tapped nor untapped).
/// CR 702.26b + CR 702.26f: a phased-out source cannot satisfy this predicate;
/// a state-bound duration tracking it ends even though its tapped status remains.
pub(crate) fn eval_source_is_tapped_on_battlefield(state: &GameState, source_id: ObjectId) -> bool {
    state
        .objects
        .get(&source_id)
        .is_some_and(|obj| obj.is_phased_in_permanent() && obj.tapped)
}

/// CR 110.5b: True when the source object is tapped, regardless of zone.
/// Use in trigger and ability evaluation where the source's zone is already
/// constrained by the functioning-abilities path.
pub(crate) fn eval_source_is_tapped(state: &GameState, source_id: ObjectId) -> bool {
    state.objects.get(&source_id).is_some_and(|obj| obj.tapped)
}

/// CR 614.12c + CR 607.2d: True when the source object's chosen label matches
/// the given anchor word, case-insensitively.
pub(crate) fn eval_chosen_label_is(state: &GameState, source_id: ObjectId, label: &str) -> bool {
    state
        .objects
        .get(&source_id)
        .and_then(|obj| obj.chosen_label())
        .is_some_and(|chosen| chosen.eq_ignore_ascii_case(label))
}

/// CR 716.2a: True when the source Class enchantment is at or above the given level.
/// CR 716.2d: a source with no stored level reads as level 1 (`GameObject::level`),
/// so a Class copy is gated by its actual level rather than failing every gate.
/// Does NOT include a battlefield zone guard — callers that require the source to be
/// on the battlefield (e.g. `replacement.rs`) must apply the guard before calling.
pub(crate) fn eval_class_level_ge(state: &GameState, source_id: ObjectId, level: u8) -> bool {
    state
        .objects
        .get(&source_id)
        .is_some_and(|obj| obj.level() >= level)
}

/// CR 113.6b: True when the source object is in the specified zone.
pub(crate) fn eval_source_in_zone(state: &GameState, source_id: ObjectId, zone: Zone) -> bool {
    state
        .objects
        .get(&source_id)
        .is_some_and(|obj| obj.zone == zone)
}

/// CR 508.1k: True when the source creature is currently an attacking creature.
pub(crate) fn eval_source_is_attacking(state: &GameState, source_id: ObjectId) -> bool {
    state
        .combat
        .as_ref()
        .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == source_id))
}

/// CR 509.1b + CR 506.2 + CR 108.3: True when the recipient creature
/// (`attacker_id`, the per-object subject of the gating continuous effect) is
/// currently attacking a target permitted by `target`, evaluated relative to the
/// creature's OWNER (CR 108.3), not its controller. Realizes "attacking its
/// owner [or a permanent its owner controls]" for the conditional-evasion class
/// (e.g. Become the Pilot). Not attacking → false; no combat → false.
pub(crate) fn eval_recipient_attacking_owner_target(
    state: &GameState,
    attacker_id: ObjectId,
    target: &AttackTargetFilter,
) -> bool {
    let Some(attacker) = state.objects.get(&attacker_id) else {
        return false;
    };
    // CR 108.3: owner != controller — the donate/evasion class hinges on the
    // OWNER, who may not control the creature.
    let owner = attacker.owner;
    let Some(combat) = state.combat.as_ref() else {
        return false;
    };
    let Some(info) = combat.attackers.iter().find(|a| a.object_id == attacker_id) else {
        // Not an attacking creature → the exception cannot be met.
        return false;
    };

    // CR 506.2: a creature attacks a player, a planeswalker they control, or a
    // battle they protect. "Owner-controlled permanent" therefore resolves to a
    // planeswalker/battle whose controller is the owner.
    let attacks_owner_player =
        || matches!(info.attack_target, AttackTarget::Player(p) if p == owner);
    let attacks_owner_permanent = || match info.attack_target {
        AttackTarget::Planeswalker(pw) | AttackTarget::Battle(pw) => {
            state.objects.get(&pw).map(|o| o.controller) == Some(owner)
        }
        AttackTarget::Player(_) => false,
    };

    match target {
        // Bare "attacking its owner" = attacking the owning player directly.
        AttackTargetFilter::Owner => attacks_owner_player(),
        // "its owner or a permanent its owner controls".
        AttackTargetFilter::OwnerOrPlaneswalker => {
            attacks_owner_player() || attacks_owner_permanent()
        }
        // Not produced by the block-evasion parser path. Kept explicit (no
        // wildcard) so future widening is compiler-flagged.
        AttackTargetFilter::Player
        | AttackTargetFilter::Planeswalker { .. }
        | AttackTargetFilter::PlayerOrPlaneswalker
        | AttackTargetFilter::PlayerOrPermanents
        | AttackTargetFilter::Monarch
        | AttackTargetFilter::PlayerAttackedBySourceThisTurn
        | AttackTargetFilter::Battle => false,
    }
}

/// CR 725.1: True when no player holds the monarch designation.
pub(crate) fn eval_no_monarch(state: &GameState) -> bool {
    state.monarch.is_none()
}

/// CR 725.1: True when the given player is the monarch.
pub(crate) fn eval_is_monarch(state: &GameState, controller: PlayerId) -> bool {
    state.monarch == Some(controller)
}

/// CR 726.3: True when the given player has the initiative.
pub(crate) fn eval_is_initiative(state: &GameState, controller: PlayerId) -> bool {
    state.initiative == Some(controller)
}

/// CR 702.131a + CR 702.131c: True when the given player has the city's blessing.
pub(crate) fn eval_has_city_blessing(state: &GameState, controller: PlayerId) -> bool {
    state.city_blessing.contains(&controller)
}

/// CR 702.195b: True when the given player has the enduring story designation.
pub(crate) fn eval_has_enduring_story(state: &GameState, controller: PlayerId) -> bool {
    state.enduring_story.contains(&controller)
}

/// Digital-only Alchemy (no CR entry): True when the given player holds at
/// least one unconsumed one-time boon. Boons live in `delayed_triggers` as
/// `DelayedTriggerKind::Boon` entries and are removed the moment they fire,
/// so mere presence is the whole check — no consumed shell can linger.
pub(crate) fn eval_has_boon(state: &GameState, controller: PlayerId) -> bool {
    state
        .delayed_triggers
        .iter()
        .any(|trigger| trigger.kind.is_boon() && trigger.controller == controller)
}

/// CR 400.7: True when the source permanent entered the battlefield this turn.
pub(crate) fn eval_source_entered_this_turn(state: &GameState, source_id: ObjectId) -> bool {
    state
        .objects
        .get(&source_id)
        .is_some_and(|obj| obj.entered_battlefield_turn == Some(state.turn_number))
}

/// CR 120.3 + CR 120.6 + CR 702.11b: True when the source permanent has actually
/// dealt damage (combat or noncombat) since it entered the battlefield. Backs the
/// `StaticCondition::SourceHasDealtDamage` predicate; the "hasn't dealt damage yet"
/// negation wraps this via `StaticCondition::Not`. The flag is set in
/// `deal_damage` on the first nonzero amount actually dealt and cleared on a
/// battlefield exit by `zones::retire_damage_history_on_zone_change` (live
/// cleanup and zone-command replay).
///
/// CR 120.2a / CR 120.2b: `kind` selects which damage class counts. `Any` reads
/// the id set above (the unchanged path for the unqualified "hasn't dealt damage
/// yet" cards); `CombatOnly` / `NoncombatOnly` read the source object's
/// `dealt_damage_kinds` latch, which the same writer sets in the same battlefield
/// guard and `GameObject::retire_dealt_damage_kinds` clears (CR 400.7), called
/// by `zones::retire_damage_history_on_zone_change` and by
/// `GameObject::reset_for_battlefield_exit`.
pub(crate) fn eval_source_has_dealt_damage(
    state: &GameState,
    source_id: ObjectId,
    kind: DamageKindFilter,
) -> bool {
    match kind {
        DamageKindFilter::Any => state.objects_that_dealt_damage.contains(&source_id),
        DamageKindFilter::CombatOnly | DamageKindFilter::NoncombatOnly => state
            .objects
            .get(&source_id)
            .is_some_and(|obj| obj.dealt_damage_kinds.has(kind)),
    }
}

/// CR 105.2 + CR 611.3a: True when the source permanent shares a color with the
/// most common color among all battlefield permanents — counting every color
/// tied for most common. Backs
/// `StaticCondition::SharesColorWithMostCommonColorAmongPermanents` (Heroic
/// Defiance, whose static gate wraps it in `Not` for the "unless" clause).
pub(crate) fn eval_shares_color_with_most_common_color(
    state: &GameState,
    source_id: ObjectId,
) -> bool {
    use crate::types::mana::ManaColor;
    use std::collections::HashMap;

    // CR 105.2a: only the five colors count; the histogram is over every colored
    // battlefield permanent (the source itself included).
    let mut counts: HashMap<ManaColor, usize> = HashMap::new();
    for &id in crate::game::targeting::zone_object_ids(state, Zone::Battlefield).iter() {
        if let Some(obj) = state.objects.get(&id) {
            for color in &obj.color {
                *counts.entry(*color).or_insert(0) += 1;
            }
        }
    }
    let Some(&max) = crate::game::extremum::greatest(counts.values()) else {
        return false; // no colored permanent — there is no "most common color"
    };
    // A source color is most-common (or tied) iff its board-wide count equals the
    // maximum; sharing any such color satisfies the predicate.
    state
        .objects
        .get(&source_id)
        .is_some_and(|source| source.color.iter().any(|c| counts.get(c) == Some(&max)))
}

/// CR 113.7a + CR 608.2h: read the attachment of the exact source, using
/// last known information if it has left the battlefield. CR 109.2 + CR 113.8:
/// the host must still be a battlefield creature controlled by the ability's
/// controller, as in Springheart Nantuko's Landfall payment gate. CR 702.26b +
/// CR 702.26d: a phased-out host does not count as a creature the ability's
/// controller controls.
pub(crate) fn eval_source_attached_to_controlled_creature(
    state: &GameState,
    ability: &ResolvedAbility,
) -> bool {
    source_attachment_host(state, ability)
        .and_then(|host| state.objects.get(&host.object_id))
        .is_some_and(|host| {
            host.is_phased_in()
                && host.controller == ability.controller
                && host.card_types.core_types.contains(&CoreType::Creature)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::combat::{AttackerInfo, CombatState};
    use crate::game::zones::create_object;
    use crate::types::card_type::CoreType;
    use crate::types::counter::CounterType;
    use crate::types::game_state::GameState;
    use crate::types::player::PlayerId;
    use crate::types::CardId;

    /// A8 - CR 120.2a / CR 120.2b: `Any` reads the id set, `CombatOnly` /
    /// `NoncombatOnly` read the object's latch. Objects: none, combat-only,
    /// noncombat-only, both; plus an id absent from `state.objects`.
    #[test]
    fn eval_source_has_dealt_damage_selects_store_by_kind() {
        let mut state = GameState::new_two_player(42);
        let mut make = |card: u64, record: &[bool]| {
            let id = create_object(
                &mut state,
                CardId(card),
                PlayerId(0),
                "Source".to_string(),
                Zone::Battlefield,
            );
            for &is_combat in record {
                state
                    .objects
                    .get_mut(&id)
                    .unwrap()
                    .dealt_damage_kinds
                    .record(is_combat);
                state.objects_that_dealt_damage.insert(id);
            }
            id
        };
        let none = make(1, &[]);
        let combat = make(2, &[true]);
        let noncombat = make(3, &[false]);
        let both = make(4, &[false, true]);
        let absent = ObjectId(9_999);
        assert!(!state.objects.contains_key(&absent));

        use DamageKindFilter::{Any, CombatOnly, NoncombatOnly};
        let answers = |id| {
            (
                eval_source_has_dealt_damage(&state, id, Any),
                eval_source_has_dealt_damage(&state, id, CombatOnly),
                eval_source_has_dealt_damage(&state, id, NoncombatOnly),
            )
        };
        assert_eq!(answers(none), (false, false, false));
        assert_eq!(answers(combat), (true, true, false));
        assert_eq!(answers(noncombat), (true, false, true));
        assert_eq!(answers(both), (true, true, true));
        assert_eq!(answers(absent), (false, false, false));
    }

    /// CR 506.2: the subtype-defended restriction scope never participates in
    /// the "attacking its owner" block-evasion classifier — it is not
    /// owner-related. Same attack, sibling contrast: `OwnerOrPlaneswalker`
    /// answers true on the owner's own Jace, the subtype scope stays false.
    #[test]
    fn subtype_scope_never_meets_owner_evasion_exception() {
        let mut state = GameState::new_two_player(42);
        let attacker = create_object(
            &mut state,
            CardId(0x0E001),
            PlayerId(1),
            "Evasion Attacker".to_string(),
            Zone::Battlefield,
        );
        // A Jace the attacker owns (controller == owner == PlayerId(1)).
        let own_jace = create_object(
            &mut state,
            CardId(0x0E002),
            PlayerId(1),
            "Own Jace".to_string(),
            Zone::Battlefield,
        );
        for id in [attacker, own_jace] {
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types = vec![CoreType::Creature];
            obj.base_card_types = obj.card_types.clone();
        }
        {
            let obj = state.objects.get_mut(&own_jace).unwrap();
            obj.card_types.core_types = vec![CoreType::Planeswalker];
            obj.card_types.subtypes = vec!["Jace".to_string()];
            obj.base_card_types = obj.card_types.clone();
        }
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::new(
                attacker,
                AttackTarget::Planeswalker(own_jace),
                PlayerId(1),
            )],
            ..Default::default()
        });
        // Reach-guard: the sibling owner scope DOES meet the exception here.
        assert!(
            eval_recipient_attacking_owner_target(
                &state,
                attacker,
                &AttackTargetFilter::OwnerOrPlaneswalker
            ),
            "attacking your own planeswalker meets the owner exception"
        );
        // The subtype restriction scope never does — same attack, same target.
        assert!(
            !eval_recipient_attacking_owner_target(
                &state,
                attacker,
                &AttackTargetFilter::Planeswalker {
                    subtype: Some("Jace".to_string())
                }
            ),
            "the subtype-defended scope is not an owner-evasion exception"
        );
    }

    #[test]
    fn eval_is_initiative_matches_designation_holder() {
        let state = GameState {
            initiative: Some(PlayerId(0)),
            ..Default::default()
        };
        assert!(eval_is_initiative(&state, PlayerId(0)));
        assert!(!eval_is_initiative(&state, PlayerId(1)));
    }

    /// CR 122.1: an upper-bound counter predicate compares the EXACT total. With
    /// one kind at `u32::MAX` plus one more marker the object has `u32::MAX + 1`
    /// counters, which exceeds a `u32::MAX` maximum; a saturated or wrapped sum
    /// would equal (or undershoot) the bound and wrongly answer true.
    #[test]
    fn counter_condition_upper_bound_uses_exact_total() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test".to_string(),
            Zone::Battlefield,
        );
        let charge = CounterType::Generic("charge".to_string());
        let oil = CounterType::Generic("oil".to_string());
        let obj = state.objects.get_mut(&id).unwrap();
        obj.counters_mut(Reader::Outside)
            .insert(charge.clone(), u32::MAX);
        assert!(counter_condition_matches(
            obj,
            &CounterMatch::Any,
            0,
            Some(u32::MAX)
        ));
        obj.counters_mut(Reader::Outside).insert(oil, 1);
        assert!(!counter_condition_matches(
            obj,
            &CounterMatch::Any,
            0,
            Some(u32::MAX)
        ));
        let lki = obj.snapshot_public_characteristics();
        assert!(!counter_condition_matches_lki(
            &lki,
            &CounterMatch::Any,
            0,
            Some(u32::MAX)
        ));
        assert!(counter_condition_matches(obj, &CounterMatch::Any, 1, None));
    }

    /// CR 110.5d: eval_source_is_tapped_on_battlefield must return false when the
    /// object is tapped but not on the battlefield (e.g. in the graveyard). The
    /// zone-guard-free eval_source_is_tapped must return true for the same object.
    #[test]
    fn tapped_zone_guard_distinguishes_battlefield_vs_graveyard() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(1),
            PlayerId(0),
            "Test".to_string(),
            Zone::Graveyard,
        );
        state.objects.get_mut(&id).unwrap().tapped = true;

        // Zone guard: tapped but NOT on battlefield → false
        assert!(!eval_source_is_tapped_on_battlefield(&state, id));
        // No zone guard: tapped regardless of zone → true
        assert!(eval_source_is_tapped(&state, id));
    }

    #[test]
    fn tapped_on_battlefield_returns_true() {
        let mut state = GameState::new_two_player(42);
        let id = create_object(
            &mut state,
            CardId(2),
            PlayerId(0),
            "Test".to_string(),
            Zone::Battlefield,
        );
        state.objects.get_mut(&id).unwrap().tapped = true;

        assert!(eval_source_is_tapped_on_battlefield(&state, id));
        // CR 702.26b + CR 702.26f: retained tapped status cannot sustain a duration
        // while the source is phased out. The duration's retirement is tested
        // through Rubinia Soulsinger's public activation/phasing integration test.
        state.objects.get_mut(&id).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedOut {
                cause: crate::game::game_object::PhaseOutCause::Directly,
            };
        assert!(!eval_source_is_tapped_on_battlefield(&state, id));
        state.objects.get_mut(&id).unwrap().phase_status =
            crate::game::game_object::PhaseStatus::PhasedIn;
        assert!(eval_source_is_tapped_on_battlefield(&state, id));
        assert!(eval_source_is_tapped(&state, id));
    }

    /// CR 105.2 + CR 611.3a (Heroic Defiance): the most-common-color predicate is
    /// true only when a source color's board-wide count equals the maximum, and a
    /// color tied for most common still counts.
    #[test]
    fn shares_most_common_color_handles_majority_and_ties() {
        use crate::types::mana::ManaColor;

        let mut state = GameState::new_two_player(42);
        let mk = |state: &mut GameState, cid: u64, colors: Vec<ManaColor>| {
            let id = create_object(
                &mut *state,
                CardId(cid),
                PlayerId(0),
                "P".to_string(),
                Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().color = colors;
            id
        };

        let white = mk(&mut state, 1, vec![ManaColor::White]);
        mk(&mut state, 2, vec![ManaColor::White]);
        let red = mk(&mut state, 3, vec![ManaColor::Red]);

        // White is strictly most common (2 vs 1): a white source shares it; a
        // red-only source does not.
        assert!(eval_shares_color_with_most_common_color(&state, white));
        assert!(!eval_shares_color_with_most_common_color(&state, red));

        // Add a second red → White 2 / Red 2. CR 611.3a counts every tied color,
        // so the red source now shares a most-common color.
        mk(&mut state, 4, vec![ManaColor::Red]);
        assert!(eval_shares_color_with_most_common_color(&state, red));

        // A colorless source never shares a color, even at a tie.
        let colorless = mk(&mut state, 5, vec![]);
        assert!(!eval_shares_color_with_most_common_color(&state, colorless));
    }
}

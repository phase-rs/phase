//! Decision-local land forecasts. The caller supplies all issued land plays.
use super::{activates_mana_ability, candidate_actions, CandidateAction};
use crate::game::{
    casting::{can_cast_object_now_with_probe, PriorityCastProbe},
    engine::{
        apply_interaction_for_simulation, land_face_played, modal_land_face_election_available,
    },
    functioning_abilities::active_static_definitions_indexed,
    game_object::GameObject,
    replacement,
    restrictions::spell_confined_to_sorcery_timing,
    turn_control,
    visibility::{
        identity_projection_for_viewer, redact_face_down_identity_from_observer, IdentityProjection,
    },
};
use crate::types::{
    ability::{AbilityCost, ReplacementMode, ResolvedAbility, TargetFilter, TriggerDefinition},
    actions::GameAction,
    card_type::CoreType,
    game_state::{GameState, NamedChoiceSourceBinding, StackEntryKind, WaitingFor},
    identifiers::ObjectId,
    phase::Phase,
    player::PlayerId,
    triggers::TriggerMode,
    zones::{EtbTapState, Zone},
};
use crate::util::deadline::Deadline;
use std::collections::{BTreeMap, BTreeSet};

/// CR 603.6a: a printed self-entry ability can exist even when no trigger
/// remains on the stack (CR 603.3d: no legal target).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelfEntryTrigger {
    Absent,
    Present,
}

pub fn is_etb_self_trigger(trigger: &TriggerDefinition) -> bool {
    trigger.mode == TriggerMode::ChangesZone
        && trigger.destination == Some(Zone::Battlefield)
        && matches!(trigger.valid_card, Some(TargetFilter::SelfRef))
}

fn entry_definitions(face: &GameObject) -> Option<SelfEntryTrigger> {
    // CR 604.1: a static ability can change a player rule without changing
    // any object. CR 305.9: playing a creature land also adds a creature.
    if !face.base_static_definitions.is_empty()
        || !face.static_definitions.is_empty()
        || face
            .base_card_types
            .core_types
            .contains(&CoreType::Creature)
        || face.card_types.core_types.contains(&CoreType::Creature)
    {
        return None;
    }
    // CR 707.5: copying can change the entrant's abilities. CR 614.12a:
    // leave optional life payments to the actual entry choice.
    for definitions in [
        face.base_replacement_definitions.as_slice(),
        face.replacement_definitions.as_slice(),
    ] {
        if replacement::has_entry_copy(definitions)
            || definitions.iter().any(|d| {
                matches!(
                    d.mode,
                    ReplacementMode::MayCost {
                        cost: AbilityCost::PayLife { .. },
                        ..
                    }
                )
            })
        {
            return None;
        }
    }
    let mut entry = SelfEntryTrigger::Absent;
    for trigger in face.base_trigger_definitions.iter().chain(
        face.trigger_definitions
            .as_slice()
            .iter()
            .map(|t| &t.definition),
    ) {
        if is_etb_self_trigger(trigger) {
            entry = SelfEntryTrigger::Present;
        } else if trigger.mode != TriggerMode::Attacks
            || !matches!(trigger.valid_card, Some(TargetFilter::SelfRef))
        {
            // CR 603.2: later events can trigger obligations invisible at entry,
            // including cumulative upkeep (CR 702.24a) and exalted (CR 702.83a).
            // Only an attack by this land itself is exempt.
            return None;
        }
    }
    Some(entry)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpellTiming {
    SorceryOnly,
    InstantPossible,
}

/// CR 305.1: the successor of a simulated hand land play, including entry choices.
#[derive(Debug, PartialEq)]
pub struct LandPlayFacts {
    pub land: ObjectId,
    pub entry: EtbTapState,
    pub self_entry_trigger: SelfEntryTrigger,
    /// CR 603.3: all triggers left on the stack, including their sources and continuations.
    pub pending: Vec<ResolvedAbility>,
    /// Non-land, non-mana actions other than passing, as issued at actor
    /// priority with an empty stack. A pending stack leaves both lists absent.
    pub offered: Option<Vec<GameAction>>,
    pub enabled_now: Option<Vec<ObjectId>>,
    pub tapped_left_behind: Option<u8>,
    pub side_effects: LandSideEffects,
}

/// Observations at priority, excluding the entrant.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct LandSideEffects {
    /// Objects added, removed or observably changed, counted once per ID.
    pub changed_objects: usize,
    /// Seats changed beyond the hand play and land count.
    pub changed_players: usize,
    /// Player designation sets that changed outside the Player records.
    pub changed_designations: usize,
    /// Battlefield definitions that started or stopped applying.
    pub changed_statics: usize,
}

// CR 604.1: a static's condition can change without changing its source.
fn applying_statics(state: &GameState) -> BTreeSet<(ObjectId, usize)> {
    state
        .battlefield
        .iter()
        .flat_map(|&id| {
            active_static_definitions_indexed(state, &state.objects[&id], None)
                .map(move |(index, _)| (id, index))
        })
        .collect()
}

impl LandSideEffects {
    // CR 117.5: state-based actions run before priority. CR 400.7: a card
    // returning to the same zone can still be a new object.
    fn between(
        root: &GameState,
        next: &GameState,
        land: ObjectId,
        root_statics: &BTreeSet<(ObjectId, usize)>,
        root_projection: &BTreeMap<ObjectId, IdentityProjection>,
    ) -> Self {
        // CR 400.2 + CR 708.5: compare identities only when the actor may
        // see them in both states. Player records track zone membership and order.
        let next_projection = identity_projection_for_viewer(next, root.active_player);
        // CR 613.1: continuous effects can change characteristics in place.
        let changed_or_gone = root
            .objects
            .iter()
            .filter(|&(id, old)| {
                if *id == land {
                    return false;
                }
                let Some(new) = next.objects.get(id) else {
                    return true;
                };
                let projection = root_projection.get(id);
                if projection != next_projection.get(id) {
                    return true;
                }
                match projection {
                    Some(IdentityProjection::Hidden) => old.zone != new.zone,
                    // CR 708.2a + CR 708.5: face-down characteristics remain
                    // public even when the actor cannot look underneath.
                    Some(IdentityProjection::FaceDownRedacted) => {
                        let mut before = old.clone();
                        let mut after = new.clone();
                        redact_face_down_identity_from_observer(&mut before);
                        redact_face_down_identity_from_observer(&mut after);
                        before != after
                    }
                    None | Some(IdentityProjection::FaceDownRevealed) => old != new,
                }
            })
            .count();
        let appeared = next
            .objects
            .keys()
            .filter(|id| **id != land && !root.objects.contains_key(id))
            .count();
        // CR 305.1 + CR 305.2a: only the active player's hand and play count
        // change for the hand play itself. Compare every other field as-is.
        let changed_players = root.players.len().abs_diff(next.players.len())
            + root
                .players
                .iter()
                .zip(&next.players)
                .filter(|&(old, new)| {
                    if old.id != root.active_player {
                        return old != new;
                    }
                    let mut expected = old.clone();
                    expected.hand.retain(|&id| id != land);
                    expected.lands_played_this_turn += 1;
                    &expected != new
                })
                .count();
        Self {
            changed_objects: changed_or_gone + appeared,
            changed_players,
            // CR 702.131c + CR 702.195b: each designation is held independently by players.
            changed_designations: usize::from(root.city_blessing != next.city_blessing)
                + usize::from(root.enduring_story != next.enduring_story),
            changed_statics: root_statics
                .symmetric_difference(&applying_statics(next))
                .count(),
        }
    }
}

#[derive(Debug)]
pub struct LandAnalysis {
    /// Aligned with the issued plays. An unsupported entry leaves its slot empty.
    pub lands: Vec<Option<LandPlayFacts>>,
    pub work: LandAnalysisWork,
}
#[derive(Clone, Copy)]
pub struct LandAnalysisLimits {
    pub max_lands: u8,
    pub max_spell_sources: u8,
}
/// Counts calls, not payment routes or elapsed time. Priority enumerations include
/// their own cast checks. Separately, for each frozen spell source
/// we call the same cast verdict as priority candidate generation at most once
/// per empty-stack successor (at most the number of issued lands). A new
/// land can change the route tree. Deadline checks between operations cannot
/// interrupt a verdict, including its filter-land search.
#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
pub struct LandAnalysisWork {
    pub timing_checks: u32,
    pub priority_queries: u32,
    pub entry_simulations: u32,
    pub continuation_submissions: u32,
    pub cast_probes: u32,
    pub cast_checks: u32,
    pub outlook_queries: u32,
}

/// Supply every issued land play in order. A refusal or deadline discards all facts.
pub fn analyze_land_plays(
    state: &GameState,
    actor: PlayerId,
    lands: &[CandidateAction],
    limits: LandAnalysisLimits,
    deadline: Deadline,
) -> Option<LandAnalysis> {
    analyze_land_plays_with_work(
        state,
        actor,
        lands,
        limits,
        deadline,
        &mut LandAnalysisWork::default(),
    )
}

/// Like [`analyze_land_plays`], retaining work counters even on refusal or deadline.
pub fn analyze_land_plays_with_work(
    state: &GameState,
    actor: PlayerId,
    lands: &[CandidateAction],
    limits: LandAnalysisLimits,
    deadline: Deadline,
    work: &mut LandAnalysisWork,
) -> Option<LandAnalysis> {
    // CR 305.1: only the active player's main-phase priority with an empty stack.
    if lands.is_empty()
        || !lands
            .iter()
            .all(|c| matches!(c.action, GameAction::PlayLand { .. }))
        || lands.len() > usize::from(limits.max_lands)
        || state.active_player != actor
        || state.priority_player != actor
        || !matches!(state.waiting_for, WaitingFor::Priority { player } if player == actor)
        || turn_control::authorized_submitter_for_player(state, actor) != actor
        || state.format_config.topology().has_shared_team_turns()
        || !matches!(state.phase, Phase::PreCombatMain | Phase::PostCombatMain)
        || !state.stack.is_empty()
    {
        return None;
    }
    let hand = &state.players.iter().find(|p| p.id == actor)?.hand;
    let ids = lands
        .iter()
        .map(|c| {
            let GameAction::PlayLand { object_id, .. } = c.action else {
                return None;
            };
            (hand.contains(&object_id)
                && state.objects.get(&object_id)?.zone == Zone::Hand
                && c.metadata.semantic_owner == Some(actor)
                && c.metadata.actor == Some(actor))
            .then_some(object_id)
        })
        .collect::<Option<Vec<_>>>()?;
    // CR 712.12: include modal land backs even when the front is a spell.
    // Require one issued play per hand land before using the ids for outlook.
    let mut hand_lands = 0;
    for id in hand {
        let obj = state.objects.get(id)?;
        if obj.card_types.core_types.contains(&CoreType::Land)
            || modal_land_face_election_available(obj)
        {
            hand_lands += 1;
            if hand_lands > usize::from(limits.max_lands) || !ids.contains(id) {
                return None;
            }
        }
    }
    if hand_lands != ids.len() {
        return None;
    }
    // CR 903.8: include only this player's commanders. Freeze source identities before simulation.
    // CR 715.3a: include land fronts so the timing fence sees their Adventures.
    let sources = hand
        .iter()
        .copied()
        .chain(state.command_zone.iter().copied().filter(|id| {
            let o = &state.objects[id];
            state.format_config.command_zone
                && o.is_commander
                && o.owner == actor
                && o.zone == Zone::Command
        }))
        .take(usize::from(limits.max_spell_sources) + 1)
        .collect::<Vec<_>>();
    if sources.len() > usize::from(limits.max_spell_sources) {
        return None;
    }
    let mut scan = Forecast {
        actor,
        deadline,
        work,
        sources: &sources,
    };
    for &source in &sources {
        if scan.spell_timing(state, source)? == SpellTiming::InstantPossible {
            return None;
        }
    }
    if scan
        .priority_actions(state)?
        .any(|action| !matches!(action, GameAction::PlayLand { .. }))
    {
        return None;
    }
    let root_statics = applying_statics(state);
    let root_projection = identity_projection_for_viewer(state, actor);
    let mut facts = Vec::with_capacity(ids.len());
    for (&land, c) in ids.iter().zip(lands) {
        // CR 712.12: both comparisons use the same elected land face.
        let original = &state.objects[&land];
        let projected = land_face_played(original);
        let face = projected.as_ref().unwrap_or(original);
        let Some(self_entry_trigger) = entry_definitions(face) else {
            facts.push(None);
            continue;
        };
        let Some((next, entry)) = scan.enter(state, land, &c.action)? else {
            facts.push(None);
            continue;
        };
        // CR 613.1d + CR 613.1f: layers can change the entrant itself.
        let entrant = &next.objects[&land];
        if entrant.card_types != face.card_types
            || entrant.abilities != face.abilities
            || entrant.static_definitions != face.static_definitions
            || entrant.trigger_definitions != face.trigger_definitions
            || entrant.keywords != face.keywords
        {
            facts.push(None);
            continue;
        }
        let (offered, enabled_now) = if next.stack.is_empty() {
            let mut actions = Vec::new();
            for action in scan.priority_actions(&next)? {
                // CR 305.2: an additional land play exceeds this one-play forecast.
                if matches!(action, GameAction::PlayLand { .. }) {
                    return None;
                }
                actions.push(action);
            }
            (Some(actions), Some(scan.castable(&next)?))
        } else {
            (None, None)
        };
        let mut tapped_left_behind = Some(0);
        for &other in &ids {
            if other == land
                || next
                    .objects
                    .get(&other)
                    .is_none_or(|o| o.zone != Zone::Hand)
            {
                continue;
            }
            count(deadline, &mut scan.work.outlook_queries)?;
            match replacement::self_entry_tap_outlook(&next, other, actor) {
                Some(EtbTapState::Tapped) => tapped_left_behind = tapped_left_behind.map(|n| n + 1),
                Some(EtbTapState::Untapped) => {}
                None | Some(EtbTapState::Unspecified) => {
                    tapped_left_behind = None;
                    break;
                }
            }
        }
        let side_effects =
            LandSideEffects::between(state, &next, land, &root_statics, &root_projection);
        // CR 305.1: the play itself never goes on the stack. Decline the slot
        // if a non-trigger object or inconsistent source would go unreported.
        let pending = next
            .stack
            .into_iter()
            .map(|entry| match entry.kind {
                StackEntryKind::TriggeredAbility { ability, .. }
                    if entry.source_id == ability.source_id
                        && entry.controller == ability.controller =>
                {
                    Some(*ability)
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>();
        facts.push(pending.map(|pending| LandPlayFacts {
            pending,
            self_entry_trigger,
            land,
            entry,
            offered,
            enabled_now,
            tapped_left_behind,
            side_effects,
        }));
    }
    (!deadline.expired()).then_some(LandAnalysis {
        lands: facts,
        work: *work,
    })
}

fn count(deadline: Deadline, counter: &mut u32) -> Option<()> {
    if deadline.expired() {
        return None;
    }
    *counter += 1;
    Some(())
}
struct Forecast<'a> {
    actor: PlayerId,
    deadline: Deadline,
    work: &'a mut LandAnalysisWork,
    sources: &'a [ObjectId],
}
impl Forecast<'_> {
    fn priority_actions<'s>(
        &mut self,
        state: &'s GameState,
    ) -> Option<impl Iterator<Item = GameAction> + 's> {
        count(self.deadline, &mut self.work.priority_queries)?;
        Some(
            candidate_actions(state)
                .into_iter()
                .map(|c| c.action)
                .filter(|action| {
                    !matches!(action, GameAction::PassPriority)
                        && !activates_mana_ability(state, action)
                }),
        )
    }

    /// CR 304.1 + CR 702.8a: ask about instant timing on the current object at the root.
    /// Casting owns face projection. To avoid duplicating it, any second nonland
    /// face turns off the preference, including Adventure, Omen, split and modal
    /// double-faced spells. This also excludes transforming cards even when the
    /// back cannot be cast (CR 712.11). A land back leaves front timing unchanged.
    fn spell_timing(&mut self, state: &GameState, id: ObjectId) -> Option<SpellTiming> {
        let obj = state.objects.get(&id)?;
        if !obj.card_types.core_types.contains(&CoreType::Land) {
            count(self.deadline, &mut self.work.timing_checks)?;
            if !spell_confined_to_sorcery_timing(state, self.actor, id) {
                return Some(SpellTiming::InstantPossible);
            }
        }
        if obj
            .back_face
            .as_ref()
            .is_some_and(|back| !back.card_types.core_types.contains(&CoreType::Land))
        {
            return Some(SpellTiming::InstantPossible);
        }
        Some(SpellTiming::SorceryOnly)
    }

    fn castable(&mut self, state: &GameState) -> Option<Vec<ObjectId>> {
        count(self.deadline, &mut self.work.cast_probes)?;
        let probe = PriorityCastProbe::new(state, self.actor);
        let mut enabled = Vec::new();
        for &id in self.sources {
            count(self.deadline, &mut self.work.cast_checks)?;
            if can_cast_object_now_with_probe(probe.state(), self.actor, id, Some(&probe)) {
                enabled.push(id);
            }
        }
        Some(enabled)
    }

    /// Outer None aborts the analysis. An unsupported entry affects just its own slot.
    fn enter(
        &mut self,
        state: &GameState,
        land: ObjectId,
        action: &GameAction,
    ) -> Option<Option<(GameState, EtbTapState)>> {
        count(self.deadline, &mut self.work.entry_simulations)?;
        let mut next = state.clone();
        let actor = self.actor;
        if apply_interaction_for_simulation(&mut next, actor, actor, action.clone()).is_err() {
            return Some(None);
        }
        let mut named = false;
        for _ in 0..2 {
            if self.deadline.expired() {
                return None;
            }
            let answer = match &next.waiting_for {
                WaitingFor::Priority { .. } => break,
                WaitingFor::RevealChoice {
                    player,
                    optional: true,
                    decline_runs_continuation: true,
                    ..
                } if *player == actor => candidate_actions(&next)
                    .into_iter()
                    .filter_map(|c| match c.action {
                        GameAction::SelectCards { cards } if !cards.is_empty() => Some(cards),
                        _ => None,
                    })
                    .max_by_key(Vec::len)
                    .map(|cards| GameAction::SelectCards { cards }),
                WaitingFor::NamedChoice {
                    player,
                    source: Some(src),
                    ..
                } if *player == actor
                    && src.binding == NamedChoiceSourceBinding::PendingEntry
                    && src.prompt.identity.reference.object_id == land =>
                {
                    named = true;
                    candidate_actions(&next)
                        .into_iter()
                        .map(|c| c.action)
                        .find(|a| matches!(a, GameAction::ChooseOption { .. }))
                }
                _ => None,
            };
            let Some(answer) = answer else {
                return Some(None);
            };
            count(self.deadline, &mut self.work.continuation_submissions)?;
            if apply_interaction_for_simulation(&mut next, actor, actor, answer).is_err() {
                return Some(None);
            }
        }
        let Some(obj) = next.objects.get(&land) else {
            return Some(None);
        };
        // CR 117.3c: the actor regains priority after the special action.
        if !matches!(next.waiting_for, WaitingFor::Priority { player } if player == actor)
            || next.priority_player != actor
            || next.pending_trigger.is_some()
            || next.pending_trigger_entry.is_some()
            || next.pending_trigger_order.is_some()
            || !next.deferred_triggers.is_empty()
            || obj.zone != Zone::Battlefield
            || obj.controller != actor
            || (named && !obj.tapped)
        {
            return Some(None);
        }
        let entry = if obj.tapped {
            EtbTapState::Tapped
        } else {
            EtbTapState::Untapped
        };
        Some(Some((next, entry)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{
        scenario::{GameScenario, P0, P1},
        scenario_db::GameScenarioDbExt,
    };

    #[test]
    fn redacted_faces_compare_equal_across_concealed_cards() {
        let db = crate::test_support::shared_card_db();
        let position = |name| {
            let mut s = GameScenario::new_n_player(2, 42);
            s.at_phase(Phase::PreCombatMain);
            let card = s.add_real_card(P1, name, Zone::Library, db);
            let land = s.add_real_card(P0, "Forest", Zone::Hand, db);
            let mut runner = s.build();
            crate::game::morph::manifest(runner.state_mut(), P1, &mut vec![]).unwrap();
            crate::game::layers::evaluate_layers(runner.state_mut());
            (runner, card, land)
        };
        let (bears, card, land) = position("Grizzly Bears");
        let (wastes, other, _) = position("Wastes");
        assert_eq!(card, other);
        let root = bears.state();
        let next = wastes.state();
        let projection = identity_projection_for_viewer(root, P0);
        assert_eq!(projection[&card], IdentityProjection::FaceDownRedacted);
        let mut a = root.objects[&card].clone();
        let mut b = next.objects[&card].clone();
        assert_ne!(a.back_face, b.back_face);
        redact_face_down_identity_from_observer(&mut a);
        redact_face_down_identity_from_observer(&mut b);
        assert_eq!(a, b);
        let compare = |state: &GameState| {
            LandSideEffects::between(root, state, land, &applying_statics(root), &projection)
                .changed_objects
        };
        assert_eq!(compare(next), 0);
        let mut tapped = next.clone();
        tapped.objects.get_mut(&card).unwrap().tapped = true;
        assert_eq!(compare(&tapped), 1);
    }

    #[test]
    fn hidden_identities_do_not_change_land_facts() {
        let db = crate::test_support::shared_card_db();
        for (owner, zone) in [(P0, Zone::Library), (P1, Zone::Hand), (P1, Zone::Library)] {
            let position = |name| {
                let mut s = GameScenario::new_n_player(4, 42);
                s.at_phase(Phase::PreCombatMain);
                s.add_real_card(P0, "Island", Zone::Hand, db);
                s.add_real_card(P0, "Dimir Guildgate", Zone::Hand, db);
                let card = s.add_real_card(owner, name, zone, db);
                (s.build(), card)
            };
            let (root, card) = position("Forest");
            let (other, alternate) = position("Mountain");
            assert_eq!(card, alternate);
            let root = root.state();
            assert_ne!(root.objects[&card].name, other.state().objects[&card].name);
            if zone == Zone::Library {
                assert_eq!(root.library_of(owner).front(), Some(&card));
            }
            let plays = candidate_actions(root)
                .into_iter()
                .filter(|c| matches!(c.action, GameAction::PlayLand { .. }))
                .collect::<Vec<_>>();
            assert_eq!(plays.len(), 2);
            let analyze = |state| {
                analyze_land_plays(
                    state,
                    P0,
                    &plays,
                    LandAnalysisLimits {
                        max_lands: 4,
                        max_spell_sources: 16,
                    },
                    Deadline::none(),
                )
                .unwrap()
                .lands
            };
            let facts = analyze(root);
            assert_eq!(facts, analyze(other.state()));
            assert_eq!(facts.len(), 2);
            for (play, fact) in plays.iter().zip(facts) {
                let fact = fact.unwrap();
                assert_eq!(fact.side_effects, LandSideEffects::default());
                let mut next = other.state().clone();
                apply_interaction_for_simulation(&mut next, P0, P0, play.action.clone()).unwrap();
                assert_eq!(next.objects[&fact.land].zone, Zone::Battlefield);
                assert!(next.stack.is_empty());
                assert!(matches!(
                    next.waiting_for,
                    WaitingFor::Priority { player: P0 }
                ));

                // Cross the paired roots so whole-object equality would see
                // Forest vs Mountain even though neither identity is known.
                let compare = |before: &GameState, after: &GameState| {
                    LandSideEffects::between(
                        before,
                        after,
                        fact.land,
                        &applying_statics(before),
                        &identity_projection_for_viewer(before, P0),
                    )
                };
                assert_eq!(compare(root, &next), fact.side_effects);
                let mut known = other.state().clone();
                known.remember_card_identities([P0], &[card]);
                assert_eq!(compare(&known, &next).changed_objects, 1);
                let mut shown = next.clone();
                shown.remember_card_identities([P0], &[card]);
                assert_eq!(compare(other.state(), &shown).changed_objects, 1);
                assert_eq!(compare(&known, &shown), fact.side_effects);
                known = root.clone();
                known.remember_card_identities([P0], &[card]);
                assert_eq!(compare(&known, &shown).changed_objects, 1);

                if (owner, zone) == (P1, Zone::Library) {
                    // Construct the observable move separately: the forecast
                    // stops at priority before a landfall trigger resolves.
                    crate::game::zones::move_to_zone(&mut next, card, Zone::Hand, &mut Vec::new());
                    assert!(next.players[1].hand.contains(&card));
                    assert!(next.library_of(P1).is_empty());
                    let moved = compare(other.state(), &next);
                    assert_eq!(moved.changed_players, 1);
                    assert_eq!(moved.changed_objects, 1);
                }
            }
        }
    }

    #[test]
    fn refused_before_work() {
        let db = crate::test_support::shared_card_db();
        for (n, m, top) in [
            (0, 0, false),
            (5, 0, false),
            (1, 16, false),
            (1, 0, false),
            (1, 0, true),
        ] {
            let mut s = GameScenario::new_n_player(4, 42);
            s.at_phase(Phase::PreCombatMain);
            for _ in 0..n {
                s.add_real_card(P0, "Island", Zone::Hand, db);
            }
            for _ in 0..m {
                s.add_real_card(P0, "Cultivate", Zone::Hand, db);
            }
            if top {
                s.add_real_card(P0, "Future Sight", Zone::Battlefield, db);
                s.add_real_card(P0, "Forest", Zone::Library, db);
            }
            let r = s.build();
            let mut lands = candidate_actions(r.state())
                .into_iter()
                .filter(|c| matches!(c.action, GameAction::PlayLand { .. }))
                .collect::<Vec<_>>();
            lands.sort_by_key(|c| matches!(c.action, GameAction::PlayLand { object_id, .. } if r.state().objects[&object_id].zone != Zone::Hand));
            assert_eq!(lands.len(), n + usize::from(top));
            let mut work = LandAnalysisWork::default();
            let deadline = if (n, m, top) == (1, 0, false) {
                Deadline::after(0)
            } else {
                Deadline::none()
            };
            assert!(analyze_land_plays_with_work(
                r.state(),
                P0,
                &lands,
                LandAnalysisLimits {
                    max_lands: 4,
                    max_spell_sources: 16
                },
                deadline,
                &mut work
            )
            .is_none());
            assert_eq!(work, LandAnalysisWork::default());
        }
    }
}

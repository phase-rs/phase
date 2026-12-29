//! Decision-local land forecasts. The caller supplies all issued actions.
use super::{activates_mana_ability, candidate_actions, CandidateAction};
use crate::game::{
    casting::{can_cast_object_now_with_probe, PriorityCastProbe},
    engine::{
        apply_interaction_for_simulation, land_face_played, modal_land_face_election_available,
    },
    functioning_abilities::active_static_definitions_indexed,
    game_object::{GameObject, ObjectIncarnationRefExt},
    replacement,
    static_abilities::land_allowance_reached,
    turn_control,
};
use crate::types::{
    ability::TriggerDefinitionRef,
    actions::GameAction,
    card_type::CoreType,
    game_state::{GameState, NamedChoiceSourceBinding, WaitingFor},
    identifiers::ObjectId,
    phase::Phase,
    player::PlayerId,
    zones::{EtbTapState, Zone},
};
use crate::util::deadline::Deadline;

// CR 604.1: a land play can change which static abilities apply.
fn applying_statics(state: &GameState) -> impl Iterator<Item = (ObjectId, usize)> + '_ {
    state.battlefield.iter().flat_map(move |&id| {
        active_static_definitions_indexed(state, &state.objects[&id], None)
            .map(move |(index, _)| (id, index))
    })
}

fn supports_entry(face: &GameObject) -> bool {
    // CR 707.5: copying can change the entrant's abilities.
    !replacement::has_entry_copy(&face.base_replacement_definitions)
        && !replacement::has_entry_copy(face.replacement_definitions.as_slice())
}

/// CR 305.1: the successor of a simulated hand land play, including entry choices.
#[derive(Debug, PartialEq)]
pub struct LandPlayFacts {
    pub land: ObjectId,
    pub entry: EtbTapState,
    /// Only when every supported entry branch left this exact return alone on the stack.
    pub sole_return_trigger: Option<TriggerDefinitionRef>,
    /// Hand and command-zone sources castable at empty-stack priority.
    /// Empty for the land's own pending trigger, unknown (None) for other
    /// pending triggers or when entry choices lack a known common result.
    pub enabled_now: Option<Vec<ObjectId>>,
    /// How many other forecastable hand lands would then enter tapped. None
    /// when the outlook after another forecast play can't tell how this land
    /// would enter.
    pub tapped_left_behind: Option<u8>,
}

#[derive(Debug)]
pub struct LandAnalysis {
    /// One root action other than playing a land, passing or activating a mana ability.
    pub other_root_action: Option<GameAction>,
    /// Aligned with the issued land plays. An unsupported entry leaves its slot empty.
    pub lands: Vec<Option<LandPlayFacts>>,
    pub work: LandAnalysisWork,
}
#[derive(Clone, Copy)]
pub struct LandAnalysisLimits {
    pub max_lands: u8,
    pub max_spell_sources: u8,
}
/// Counts operations. A deadline cannot interrupt an individual cast verdict.
#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
pub struct LandAnalysisWork {
    pub entry_simulations: u32,
    pub continuation_submissions: u32,
    pub cast_probes: u32,
    pub cast_checks: u32,
    pub outlook_queries: u32,
}

/// Supply every issued action in order. A refusal or deadline discards all facts.
pub fn analyze_land_plays(
    state: &GameState,
    actor: PlayerId,
    issued: &[CandidateAction],
    limits: LandAnalysisLimits,
    deadline: Deadline,
) -> Option<LandAnalysis> {
    analyze_land_plays_with_work(
        state,
        actor,
        issued,
        limits,
        deadline,
        &mut LandAnalysisWork::default(),
    )
}

/// Like [`analyze_land_plays`], retaining work counters even on refusal or deadline.
pub fn analyze_land_plays_with_work(
    state: &GameState,
    actor: PlayerId,
    issued: &[CandidateAction],
    limits: LandAnalysisLimits,
    deadline: Deadline,
    work: &mut LandAnalysisWork,
) -> Option<LandAnalysis> {
    let lands = issued
        .iter()
        .filter(|c| matches!(c.action, GameAction::PlayLand { .. }))
        .collect::<Vec<_>>();
    // CR 305.1: only the active player's main-phase priority with an empty stack.
    if lands.is_empty()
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
    // CR 712.9: include modal land backs even when the front is a spell.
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
    let other_root_action = issued
        .iter()
        .map(|c| &c.action)
        .find(|a| {
            !matches!(a, GameAction::PlayLand { .. } | GameAction::PassPriority)
                && !activates_mana_ability(state, a)
        })
        .cloned();
    let statics = applying_statics(state).collect::<Vec<_>>();
    let mut facts = Vec::with_capacity(ids.len());
    for (&land, c) in ids.iter().zip(lands) {
        // CR 712.9: inspect the elected land face.
        let original = &state.objects[&land];
        let projected = land_face_played(original);
        let face = projected.as_ref().unwrap_or(original);
        if !supports_entry(face) {
            facts.push(None);
            continue;
        }
        let Some(Entry {
            next,
            entry,
            alternatives,
        }) = scan.enter(state, land, &c.action)?
        else {
            facts.push(None);
            continue;
        };
        // CR 305.2a: this forecast covers only the last allowance of the turn.
        if !land_allowance_reached(&next, actor) {
            return None;
        }
        // CR 702.131c + CR 702.195b: player designations live outside the player record.
        if state.city_blessing != next.city_blessing
            || state.enduring_story != next.enduring_story
            || applying_statics(&next).ne(statics.iter().copied())
        {
            facts.push(None);
            continue;
        }
        let mut outlook = Vec::new();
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
            outlook.push((
                other,
                replacement::self_entry_tap_outlook(&next, other, actor),
            ));
        }
        let (enabled_now, sole_return_trigger) = if let Some(alternatives) = alternatives {
            let mut common = scan.enabled_now(&next, land)?;
            let mut sole = sole_return(&next, actor, land);
            for alternative in alternatives {
                if common.is_none() && sole.is_none() {
                    break;
                }
                if common.is_some() && scan.enabled_now(&alternative, land)? != common {
                    common = None;
                }
                if sole.is_some() && sole_return(&alternative, actor, land) != sole {
                    sole = None;
                }
            }
            (common, sole)
        } else {
            (None, None)
        };
        facts.push(Some((
            land,
            entry,
            enabled_now,
            sole_return_trigger,
            outlook,
        )));
    }
    // Compare the same lands in every outlook. A land whose entry we couldn't
    // simulate or forecast must not invalidate the other plays.
    let forecastable = facts
        .iter()
        .flatten()
        .map(|f| f.0)
        .filter(|land| {
            facts.iter().flatten().all(|(_, _, _, _, outlook)| {
                outlook.iter().all(|(other, tap)| {
                    other != land
                        || matches!(tap, Some(EtbTapState::Tapped | EtbTapState::Untapped))
                })
            })
        })
        .collect::<Vec<_>>();
    let lands = facts
        .into_iter()
        .map(|slot| {
            let (land, entry, enabled_now, sole_return_trigger, outlook) = slot?;
            let tapped_left_behind = forecastable.contains(&land).then(|| {
                outlook
                    .iter()
                    .filter(|(other, tap)| {
                        forecastable.contains(other) && *tap == Some(EtbTapState::Tapped)
                    })
                    .count() as u8
            });
            Some(LandPlayFacts {
                land,
                entry,
                enabled_now,
                sole_return_trigger,
                tapped_left_behind,
            })
        })
        .collect();
    (!deadline.expired()).then_some(LandAnalysis {
        other_root_action,
        lands,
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
struct Entry {
    next: GameState,
    entry: EtbTapState,
    /// None when the named choice exceeds the simulation limit.
    alternatives: Option<Vec<GameState>>,
}

// CR 400.7 + CR 603.6a: authenticate the entering incarnation independently
// of the earlier hand face. Its snapshot can include additional definitions.
fn sole_return(state: &GameState, actor: PlayerId, land: ObjectId) -> Option<TriggerDefinitionRef> {
    if state.stack.len() != 1 {
        return None;
    }
    let reference = super::land_return::return_occurrence(state.stack.front()?, actor, land, 128)?;
    reference
        .source
        .is_current(state)
        .then(|| reference.clone())
}

impl Forecast<'_> {
    fn enabled_now(&mut self, state: &GameState, land: ObjectId) -> Option<Option<Vec<ObjectId>>> {
        // CR 603.3: triggers go on the stack before priority. Count zero for the
        // land's own trigger and avoid resolving others against hidden information.
        if state.stack.iter().any(|entry| entry.source_id == land) {
            Some(Some(Vec::new()))
        } else if state.stack.is_empty() {
            self.castable(state).map(Some)
        } else {
            Some(None)
        }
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
    ) -> Option<Option<Entry>> {
        count(self.deadline, &mut self.work.entry_simulations)?;
        let mut next = state.clone();
        // CR 117.3c: observe priority after the special action, before an automated pass.
        crate::game::priority::clear_pass_automation_for_probe(&mut next);
        let actor = self.actor;
        if apply_interaction_for_simulation(&mut next, actor, actor, action.clone()).is_err() {
            return Some(None);
        }
        #[cfg(test)]
        if let Some(entry) = tests::CAPTURED_RETURN.take() {
            assert_eq!(next.stack.len(), 1);
            assert_eq!(entry.source_id, land);
            next.stack[0] = *entry;
        }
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
                    return self.named_entry(&next, land);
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
        Some(self.entry_state(&next, land).map(|entry| Entry {
            next,
            entry,
            alternatives: Some(Vec::new()),
        }))
    }

    fn named_entry(&mut self, pending: &GameState, land: ObjectId) -> Option<Option<Entry>> {
        const MAX_OPTIONS: usize = 5;
        let mut answers = candidate_actions(pending)
            .into_iter()
            .map(|c| c.action)
            .filter(|a| matches!(a, GameAction::ChooseOption { .. }))
            .take(MAX_OPTIONS + 1)
            .collect::<Vec<_>>();
        let exhaustive = answers.len() <= MAX_OPTIONS;
        if !exhaustive {
            answers.truncate(1);
        }
        let mut branches = Vec::with_capacity(answers.len());
        for answer in answers {
            count(self.deadline, &mut self.work.continuation_submissions)?;
            let mut branch = pending.clone();
            if apply_interaction_for_simulation(&mut branch, self.actor, self.actor, answer)
                .is_err()
                || self.entry_state(&branch, land) != Some(EtbTapState::Tapped)
            {
                return Some(None);
            }
            branches.push(branch);
        }
        let mut branches = branches.into_iter();
        Some(branches.next().map(|next| Entry {
            next,
            entry: EtbTapState::Tapped,
            alternatives: exhaustive.then(|| branches.collect()),
        }))
    }

    fn entry_state(&self, next: &GameState, land: ObjectId) -> Option<EtbTapState> {
        let actor = self.actor;
        let obj = next.objects.get(&land)?;
        // CR 117.3c: the actor regains priority after the special action.
        if !matches!(next.waiting_for, WaitingFor::Priority { player } if player == actor)
            || next.priority_player != actor
            || next.pending_trigger.is_some()
            || next.pending_trigger_entry.is_some()
            || next.pending_trigger_order.is_some()
            || !next.deferred_triggers.is_empty()
            || obj.zone != Zone::Battlefield
            || obj.controller != actor
        {
            return None;
        }
        Some(if obj.tapped {
            EtbTapState::Tapped
        } else {
            EtbTapState::Untapped
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{
        scenario::{GameScenario, P0},
        scenario_db::GameScenarioDbExt,
    };

    // Replace only the snapshot-bearing stack entry after a real simulation.
    // All forecast acceptance, authentication and outlook logic stays live.
    thread_local! {
        pub(super) static CAPTURED_RETURN: std::cell::RefCell<Option<Box<crate::types::game_state::StackEntry>>> = const {std::cell::RefCell::new(None)};
    }

    #[test]
    fn sole_return_authenticates_the_entered_snapshot() {
        use crate::types::{ability::TriggerDefinitionOccurrenceRef, game_state::StackEntryKind};
        let db = crate::test_support::shared_card_db();
        for name in ["Simic Growth Chamber", "Arid Archway"] {
            let mut s = GameScenario::new_n_player(2, 42);
            s.at_phase(Phase::PreCombatMain);
            s.add_real_card(P0, "Forest", Zone::Battlefield, db);
            let land = s.add_real_card(P0, name, Zone::Hand, db);
            let mut r = s.build();
            let st = r.state();
            let analysis = analyze_land_plays(
                st,
                P0,
                &candidate_actions(st),
                LandAnalysisLimits {
                    max_lands: 7,
                    max_spell_sources: 16,
                },
                Deadline::none(),
            )
            .unwrap();
            assert_eq!(
                analysis.work,
                LandAnalysisWork {
                    entry_simulations: 1,
                    ..Default::default()
                }
            );
            let original = st.clone();
            assert_eq!(analysis.lands.len(), 1);
            let facts = analysis.lands[0].as_ref().unwrap();
            assert_eq!(facts.land, land);
            assert_eq!(facts.tapped_left_behind, Some(0));
            assert_eq!(facts.entry, EtbTapState::Tapped);
            assert_eq!(facts.enabled_now, Some(vec![]));
            let reference = facts.sole_return_trigger.as_ref().unwrap();
            assert!(!reference.source.is_current(st));
            r.act(GameAction::PlayLand {
                object_id: land,
                card_id: st.objects[&land].card_id,
            })
            .unwrap();
            let st = r.state();
            assert_eq!(sole_return(st, P0, land).as_ref(), Some(reference));
            let mut stale = st.clone();
            stale.objects.get_mut(&land).unwrap().incarnation += 1;
            assert!(!reference.source.is_current(&stale));
            assert_eq!(sole_return(&stale, P0, land), None);

            let mut successor = st.clone();
            let StackEntryKind::TriggeredAbility { ability, .. } =
                &mut successor.stack.get_mut(0).unwrap().kind
            else {
                panic!()
            };
            let entries = &mut ability.trigger_source.as_mut().unwrap().trigger_entries;
            assert_eq!(entries.len(), 1);
            let mut different = entries[0].clone();
            let TriggerDefinitionOccurrenceRef::Printed { printed_index, .. } =
                &mut different.occurrence
            else {
                panic!()
            };
            *printed_index += 1;
            entries.splice(0..0, std::iter::repeat_n(different.clone(), 127));
            assert_eq!(entries.len(), 128);
            assert_eq!(
                entries
                    .iter()
                    .position(|e| e.occurrence == reference.occurrence),
                Some(127)
            );
            for size in [128, 129] {
                if size == 129 {
                    let StackEntryKind::TriggeredAbility { ability, .. } =
                        &mut successor.stack.get_mut(0).unwrap().kind
                    else {
                        panic!()
                    };
                    let entries = &mut ability.trigger_source.as_mut().unwrap().trigger_entries;
                    entries.push(different.clone());
                    assert_eq!(entries.len(), 129);
                }
                let expected = (size == 128).then_some(reference);
                assert_eq!(sole_return(&successor, P0, land).as_ref(), expected);
                let entry = successor.stack.front().unwrap();
                assert_eq!(
                    super::super::land_return::return_occurrence(entry, P0, land, size),
                    Some(reference)
                );
                CAPTURED_RETURN.set(Some(Box::new(entry.clone())));
                let bounded = analyze_land_plays(
                    &original,
                    P0,
                    &candidate_actions(&original),
                    LandAnalysisLimits {
                        max_lands: 7,
                        max_spell_sources: 16,
                    },
                    Deadline::none(),
                )
                .unwrap();
                assert!(CAPTURED_RETURN.take().is_none());
                assert_eq!(bounded.work, analysis.work);
                assert_eq!(bounded.lands.len(), 1);
                let slot = bounded.lands[0]
                    .as_ref()
                    .expect("budget refusal must preserve the supported slot");
                assert_eq!(slot.land, land);
                assert_eq!(slot.entry, facts.entry);
                assert_eq!(slot.enabled_now, facts.enabled_now);
                assert_eq!(slot.tapped_left_behind, facts.tapped_left_behind);
                assert_eq!(slot.sole_return_trigger.as_ref(), expected);
            }
        }
    }

    #[test]
    fn forecast_ignores_standing_pass() {
        use crate::types::game_state::PriorityPassingMode;
        let db = crate::test_support::shared_card_db();
        for name in ["Forest", "Island", "Simic Growth Chamber"] {
            let mut s = GameScenario::new_n_player(2, 42);
            s.at_phase(Phase::PreCombatMain);
            s.add_real_card(P0, name, Zone::Hand, db);
            let mut r = s.build();
            let probe = |state: &GameState| {
                analyze_land_plays(
                    state,
                    P0,
                    &candidate_actions(state),
                    LandAnalysisLimits {
                        max_lands: 7,
                        max_spell_sources: 16,
                    },
                    Deadline::none(),
                )
                .unwrap()
            };
            let control = probe(r.state());
            assert!(control.lands[0].is_some());
            r.act(GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::AutoPass,
                boundary: Some(r.state().auto_pass_boundary(P0)),
            })
            .unwrap();
            assert_eq!(
                r.state().priority_passing_mode(P0),
                PriorityPassingMode::AutoPass
            );
            let automated = probe(r.state());
            assert_eq!(
                r.state().priority_passing_mode(P0),
                PriorityPassingMode::AutoPass
            );
            assert_eq!(automated.lands, control.lands, "{name}");
            assert_eq!(automated.work, control.work);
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

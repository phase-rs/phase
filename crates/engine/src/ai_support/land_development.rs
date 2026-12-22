//! Decision-local land forecasts. The caller supplies all issued land plays.
use super::{candidate_actions, CandidateAction};
use crate::game::{
    casting::{can_cast_object_now_with_probe, PriorityCastProbe},
    costs,
    effects::bounce,
    engine::{apply_interaction_for_simulation, modal_land_face_election_available},
    replacement, turn_control,
};
use crate::types::{
    ability::{
        AbilityCost, BounceSelection, ControllerRef, Effect, ResolvedAbility, TargetFilter,
        TypeFilter,
    },
    actions::GameAction,
    card_type::CoreType,
    game_state::{
        GameState, NamedChoiceSourceBinding, ResolutionPaymentOrigin, StackEntryKind, WaitingFor,
    },
    identifiers::ObjectId,
    phase::Phase,
    player::PlayerId,
    zones::{EtbTapState, Zone},
};
use crate::util::deadline::Deadline;

/// CR 305.1: the successor of a simulated hand land play, including entry choices.
#[derive(Debug)]
pub struct LandPlayFacts {
    pub land: ObjectId,
    pub entry: EtbTapState,
    /// CR 603.3: all triggers left on the stack, including their sources and continuations.
    pub pending: Vec<ResolvedAbility>,
    /// Clean priority gives a measured set. For a tapped entrant behind its own triggers
    /// the empty set is an estimate, usable only if policy understands every trigger.
    pub enabled_now: Option<Vec<ObjectId>>,
    pub tapped_left_behind: Option<u8>,
    pub rider: LandRider,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LandRider {
    None,
    /// CR 603.3 + CR 608.2d: the controller chooses the land as the trigger resolves.
    ReturnsLand {
        pool: ReturnPool,
    },
    /// CR 118.12a: declining payment causes the sacrifice.
    SacrificeUnless {
        payment: UnlessPayment,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReturnPool {
    OnlyTheEntrant,
    OtherLandsAvailable,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnlessPayment {
    Payable,
    Unpayable,
    NotModeled,
}
#[derive(Debug)]
pub struct LandAnalysis {
    pub castable_at_root: Vec<ObjectId>,
    /// Aligned with the issued plays. An unsupported entry leaves its slot empty.
    pub lands: Vec<Option<LandPlayFacts>>,
    pub work: LandAnalysisWork,
}
#[derive(Clone, Copy)]
pub struct LandAnalysisLimits {
    pub max_lands: u8,
    pub max_spell_sources: u8,
}
/// Counts calls, not payment routes or elapsed time. For each frozen spell source
/// we call the same cast verdict as priority candidate generation at most once
/// at the root and once per clean successor (at most 1 + issued lands). A new
/// land can change the route tree. Deadline checks between operations cannot
/// interrupt a verdict, including its filter-land search.
#[derive(Default, PartialEq, Eq, Debug, Clone, Copy)]
pub struct LandAnalysisWork {
    pub entry_simulations: u32,
    pub continuation_submissions: u32,
    pub cast_probes: u32,
    pub cast_checks: u32,
    pub rider_queries: u32,
    pub decline_queries: u32,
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
    analyze_into(
        state,
        actor,
        lands,
        limits,
        deadline,
        &mut LandAnalysisWork::default(),
    )
}

fn analyze_into(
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
    let sources = hand
        .iter()
        .copied()
        .filter(|id| {
            !state.objects[id]
                .card_types
                .core_types
                .contains(&CoreType::Land)
        })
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
    let castable_at_root = scan.castable(state, &[])?;
    let mut facts = Vec::with_capacity(ids.len());
    for (&land, c) in ids.iter().zip(lands) {
        let Some((next, entry)) = scan.enter(state, land, &c.action)? else {
            facts.push(None);
            continue;
        };
        let enabled_now = if next.stack.is_empty() {
            Some(scan.castable(&next, &castable_at_root)?)
        } else if entry == EtbTapState::Tapped
            && next
                .stack
                .iter()
                .all(|e| e.source_id == land && e.controller == actor)
        {
            Some(Vec::new())
        } else {
            None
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
        count(deadline, &mut scan.work.rider_queries)?;
        let rider = rider(&next, land, actor);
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
            land,
            entry,
            enabled_now,
            tapped_left_behind,
            rider,
        }));
    }
    (!deadline.expired()).then_some(LandAnalysis {
        castable_at_root,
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
    fn castable(&mut self, state: &GameState, exclude: &[ObjectId]) -> Option<Vec<ObjectId>> {
        count(self.deadline, &mut self.work.cast_probes)?;
        let probe = PriorityCastProbe::new(state, self.actor);
        let mut enabled = Vec::new();
        for &id in self.sources {
            if exclude.contains(&id) {
                continue;
            }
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
        // CR 707.5: an as-entry copy can change the entrant's abilities.
        // Use the original definitions even if the simulation offered no choice.
        if replacement::has_entry_copy(state.objects[&land].replacement_definitions.as_slice()) {
            return Some(None);
        }
        let mut named = false;
        let mut declined = false;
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
                WaitingFor::ReplacementChoice { player, .. } if *player == actor && !declined => {
                    declined = true;
                    count(self.deadline, &mut self.work.decline_queries)?;
                    replacement::entry_payment_decline_action(&next, land, actor)
                }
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
        if !matches!(next.waiting_for, WaitingFor::Priority { player } if player == actor)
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

fn rider(state: &GameState, land: ObjectId, actor: PlayerId) -> LandRider {
    for entry in &state.stack {
        if entry.source_id != land || entry.controller != actor {
            continue;
        }
        let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
            continue;
        };
        match &ability.effect {
            Effect::Bounce {
                target: target @ TargetFilter::Typed(t),
                selection: BounceSelection::AtResolution,
                ..
            } if t.controller == Some(ControllerRef::You)
                && t.type_filters == [TypeFilter::Land] =>
            {
                let pool = bounce::untargeted_battlefield_pool(state, ability, target);
                if !pool.is_empty() {
                    return LandRider::ReturnsLand {
                        pool: if pool == [land] {
                            ReturnPool::OnlyTheEntrant
                        } else {
                            ReturnPool::OtherLandsAvailable
                        },
                    };
                }
            }
            Effect::Sacrifice {
                target: TargetFilter::SelfRef,
                ..
            } => {
                let Some(unless) = &ability.unless_pay else {
                    continue;
                };
                let payment = if !matches!(unless.cost, AbilityCost::Mana { .. })
                    || !matches!(unless.payer, TargetFilter::Controller)
                {
                    UnlessPayment::NotModeled
                } else if costs::can_pay(
                    state,
                    actor,
                    land,
                    &unless.cost,
                    &costs::PaymentScope::Resolution {
                        ability,
                        cost_move_root: costs::ResolutionCostMoveRoot::EffectPayCost,
                        origin: ResolutionPaymentOrigin::FreshChoice,
                    },
                ) {
                    UnlessPayment::Payable
                } else {
                    UnlessPayment::Unpayable
                };
                return LandRider::SacrificeUnless { payment };
            }
            _ => {}
        }
    }
    LandRider::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{
        scenario::{GameScenario, P0},
        scenario_db::GameScenarioDbExt,
    };
    #[test]
    fn refused_before_work() {
        let db = crate::test_support::shared_card_db();
        for (n, m, top) in [
            (0, 0, false),
            (5, 0, false),
            (1, 17, false),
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
            assert!(analyze_into(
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

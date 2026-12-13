//! Regressions: priority passing and interactive choices under turn control.
//!
//! CR 723 ("Controlling Another Player", e.g. Mindslaver) makes one player the
//! decision-maker for another's turn: per CR 723.5 the controller makes the
//! controlled player's choices, and per CR 723.8 still makes their own. The
//! engine models this by re-deriving `priority_player` (the *authorized
//! submitter*) from `waiting_for`, so during the controlled player's turn it
//! collapses onto the controller for BOTH seats.
//!
//! The bug: `handle_priority_pass` recorded the consecutive-pass set keyed on
//! `priority_player` (the submitter). Under turn-control that value never
//! changed between seats, so `priority_passes` could never reach all players —
//! CR 117.4's "all players pass in succession" was never satisfied, the stack
//! never resolved, and the phase never advanced. The game hung forever.
//!
//! Reproduced from a real Commander game (turn 23) where P0 cast Mindslaver to
//! control P1's turn; every PassPriority returned `Priority { player: P1 }` with
//! the stack frozen.
//!
//! The same ownership rule decides standing preferences (CR 723.5): on a
//! controlled window Auto-pass follows the controller's mode, over a live response.

use std::collections::BTreeSet;

use engine::ai_support;
use engine::game::engine::{
    apply, apply_as_current, apply_interaction_for_simulation, EngineError,
};
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turn_control::{
    authorized_submitter_for_player, pending_decision_bindings, DecisionBinding,
};
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, PriorityYieldOp};
use engine::types::game_state::{
    CastPaymentMode, GameState, PriorityPassingMode, WaitingFor, YieldScope,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn assert_priority(runner: &GameRunner, seat: PlayerId) {
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: seat }
    );
}

fn passes(runner: &GameRunner) -> BTreeSet<PlayerId> {
    runner.state().priority_passes.iter().copied().collect()
}

fn pass(runner: &mut GameRunner, actor: PlayerId) {
    apply(runner.state_mut(), actor, GameAction::PassPriority).expect("the pass is accepted");
}

/// P0 activates Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You control target
/// player during that player's next turn.") on P1, and passes carry the game to
/// P1's upkeep, where P1 (decided by P0) and P2 pass. `mode_seat` then selects
/// Auto-pass, and P3 activates Prodigal Pyromancer ("{T}: This creature deals 1
/// damage to any target.") at P1, keeping priority.
fn pyromancer_response_on_a_mindslaver_turn(mode_seat: PlayerId) -> GameRunner {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2, P3] {
        for _ in 0..8 {
            scenario.add_card_to_library_top(seat, "Forest");
        }
    }
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let pyromancer = scenario.add_real_card(P3, "Prodigal Pyromancer", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    let scheduled = &runner.state().scheduled_turn_controls;
    assert_eq!(scheduled.len(), 1, "reach: the activation resolved");
    assert_eq!(scheduled[0].target_player, P1);
    assert_eq!(scheduled[0].controller, P0);

    for _ in 0..64 {
        if runner.state().active_player == P1
            && runner.state().waiting_for == (WaitingFor::Priority { player: P1 })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the window passes");
    }
    assert_eq!(runner.state().active_player, P1, "reach: P1's turn");
    assert_priority(&runner, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().turn_decision_controller, Some(P0));
    assert_eq!(authorized_submitter_for_player(runner.state(), P1), P0);

    pass(&mut runner, P0);
    pass(&mut runner, P2);
    assert_priority(&runner, P3);

    apply(
        runner.state_mut(),
        mode_seat,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::AutoPass,
        },
    )
    .expect("a seat may always set its own mode");

    // CR 602.2: the activation puts the ability on the stack.
    runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P3 activates Prodigal Pyromancer");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
    assert_eq!(runner.stack_names(), ["Prodigal Pyromancer"]);
    // CR 117.3c: the activating player receives priority afterward.
    assert_priority(&runner, P3);
    assert!(runner.state().priority_passes.is_empty());
    assert!(runner.state().priority_passing_interrupted.is_empty());
    assert!(runner.state().objects[&pyromancer].tapped);
    runner
}

/// CR 723.5 + CR 117.3d + CR 117.4: on a controlled turn the controller's
/// Auto-pass passes the controlled player's window over a live activated ability,
/// and the controlled player's own Auto-pass does not.
#[test]
fn auto_pass_on_a_mindslaver_turn_follows_the_controller_over_a_live_activation() {
    // The controller selects Auto-pass: P3's pass carries P0's and P1's.
    let mut runner = pyromancer_response_on_a_mindslaver_turn(P0);
    let life = runner.state().players[1].life;
    pass(&mut runner, P3);
    assert_eq!(passes(&runner), BTreeSet::from([P3, P0, P1]));
    assert_priority(&runner, P2);
    assert_eq!(runner.stack_names(), ["Prodigal Pyromancer"]);
    assert_eq!(runner.state().players[1].life, life);
    pass(&mut runner, P2);
    assert_eq!(runner.state().players[1].life, life - 1);
    assert!(runner.stack_names().is_empty());

    // Only the controlled player selects Auto-pass: its window waits for P0.
    let mut runner = pyromancer_response_on_a_mindslaver_turn(P1);
    assert_eq!(
        runner.state().priority_passing_mode(P1),
        PriorityPassingMode::AutoPass
    );
    assert_eq!(
        runner.state().priority_passing_mode(P0),
        PriorityPassingMode::Standard
    );
    let life = runner.state().players[1].life;
    pass(&mut runner, P3);
    pass(&mut runner, P0);
    assert_priority(&runner, P1);
    assert_eq!(passes(&runner), BTreeSet::from([P3, P0]));
    assert_eq!(
        pending_decision_bindings(runner.state()),
        vec![DecisionBinding {
            semantic_owner: P1,
            authorized_actor: P0,
        }]
    );
    assert_eq!(runner.stack_names(), ["Prodigal Pyromancer"]);
    // CR 723.5: P0 makes P1's pass.
    pass(&mut runner, P0);
    assert_eq!(passes(&runner), BTreeSet::from([P3, P0, P1]));
    assert_priority(&runner, P2);
    pass(&mut runner, P2);
    assert_eq!(runner.state().players[1].life, life - 1);
    assert!(runner.stack_names().is_empty());
}

/// P0 controls P1's turn with Mindslaver ("{4}, {T}, Sacrifice Mindslaver: You
/// control target player during that player's next turn."). P2 owns Howling Mine
/// ("At the beginning of each player's draw step, if this artifact is untapped,
/// that player draws an additional card."), and P1 holds Lightning Bolt with an
/// untapped Mountain, so P1's window is one the seat answering for it would not
/// pass by default. Returns the runner at P1's draw step, Howling Mine's trigger
/// on top of the stack, and the Mine.
fn mindslaver_turn_at_an_opposing_draw_trigger(seats: u8) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(seats, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in (0..seats).map(PlayerId) {
        for _ in 0..8 {
            scenario.add_card_to_library_top(seat, "Forest");
        }
    }
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let mine = scenario.add_real_card(P2, "Howling Mine", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    runner
        .activate(mindslaver, 0)
        .target_player(P1)
        .pay_with(&[mindslaver])
        .resolve();
    assert_eq!(
        runner.state().scheduled_turn_controls.len(),
        1,
        "reach: the activation resolved"
    );

    for _ in 0..96 {
        if runner.state().active_player == P1
            && runner.state().phase == Phase::Draw
            && !runner.state().stack.is_empty()
            && runner.state().waiting_for == (WaitingFor::Priority { player: P1 })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the window passes");
    }
    assert_eq!(runner.state().active_player, P1, "reach: P1's turn");
    assert_eq!(runner.state().phase, Phase::Draw, "reach: P1's draw step");
    assert_priority(&runner, P1);
    assert_eq!(runner.state().turn_decision_controller, Some(P0));
    assert_eq!(authorized_submitter_for_player(runner.state(), P1), P0);
    let top = runner.state().stack.back().expect("reach: a trigger is up");
    assert_eq!(
        top.source_id, mine,
        "reach: Howling Mine's trigger is on top"
    );
    assert_eq!(top.controller, P2);
    (runner, mine)
}

/// What the client asks the engine: whether `viewer` should pass this window.
fn pass_recommended(runner: &GameRunner, viewer: PlayerId) -> bool {
    let (actions, _, _) = ai_support::legal_actions_for_viewer(runner.state(), viewer);
    ai_support::auto_pass_recommended_for_viewer(runner.state(), viewer, &actions)
}

/// True when `owner`'s stored yield matches the top entry, read as the owner
/// itself (turn control cleared on a clone), so a reach guard proves the yield
/// exists and matches before the verdict under control is asserted. Under
/// control `is_priority_yielded(seat, ..)` answers for the seat's window, not
/// for storage by `seat`, so it cannot serve as this guard.
fn stored_yield_matches_top(state: &GameState, owner: PlayerId) -> bool {
    let mut probe = state.clone();
    probe.turn_decision_controller = None;
    let top = probe.stack.back().expect("a trigger is on the stack");
    probe.is_priority_yielded(owner, top)
}

/// CR 723.5 + CR 117.3d: a priority yield is a standing preference, so on a
/// controlled turn it belongs to the player who makes the decision, as Full
/// Control, the passing mode and phase stops already do. P1's yield to Howling
/// Mine's trigger must not pass P1's window for P0, and P0's yield must.
#[test]
fn a_priority_yield_on_a_mindslaver_turn_belongs_to_the_controller() {
    for seats in [3u8, 4] {
        let yield_to = |runner: &mut GameRunner, seat: PlayerId, mine: ObjectId| {
            apply(
                runner.state_mut(),
                seat,
                GameAction::SetPriorityYield {
                    op: PriorityYieldOp::Add {
                        source_id: mine,
                        scope: YieldScope::AllCopies,
                    },
                },
            )
            .expect("a seat may always set its own yield");
            // Reach: the yield was stored under the submitting seat (an
            // `AllCopies` add silently no-ops without a latched card id) and it
            // matches Howling Mine's trigger as its owner, so the verdict below
            // is decided by ownership alone.
            assert!(
                runner
                    .state()
                    .priority_yields
                    .iter()
                    .any(|y| y.player == seat),
                "{seats} seats: reach: the yield is stored under {seat:?}"
            );
            assert!(
                stored_yield_matches_top(runner.state(), seat),
                "{seats} seats: reach: {seat:?}'s stored yield matches the top trigger"
            );
        };

        // Reach: with no yield the controller keeps the window, because P1 can
        // cast Lightning Bolt.
        let (mut runner, mine) = mindslaver_turn_at_an_opposing_draw_trigger(seats);
        assert!(
            !pass_recommended(&runner, P0),
            "{seats} seats: no yield, a castable Bolt holds the window"
        );

        // The controlled player's own yield is not the decision maker's.
        yield_to(&mut runner, P1, mine);
        let top = runner.state().stack.back().expect("a trigger is up");
        assert!(
            !runner.state().is_priority_yielded(P1, top),
            "{seats} seats: P1's window reads the controller's yields, and P0 has none"
        );
        assert!(
            !pass_recommended(&runner, P0),
            "{seats} seats: P1's yield must not pass the window P0 answers"
        );

        // The controller's yield is.
        let (mut runner, mine) = mindslaver_turn_at_an_opposing_draw_trigger(seats);
        yield_to(&mut runner, P0, mine);
        let top = runner.state().stack.back().expect("a trigger is up");
        assert!(
            runner.state().is_priority_yielded(P1, top),
            "{seats} seats: P1's window reads P0's yield"
        );
        assert!(
            pass_recommended(&runner, P0),
            "{seats} seats: P0's yield passes the window P0 answers"
        );
    }
}

/// With an empty stack, two consecutive passes (the controlled seat, then the
/// controller's own seat) must complete the round and advance the phase — not
/// loop on the controlled player's priority.
#[test]
fn turn_control_empty_stack_priority_advances_phase() {
    let mut runner = {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.build()
    };
    {
        let state = runner.state_mut();
        // CR 723: P0 controls P1's turn.
        state.active_player = P1;
        state.turn_decision_controller = Some(P0);
        state.priority_passes.clear();
        // P1 holds priority; sync re-derives priority_player to the submitter (P0).
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P1 });
    }
    assert_eq!(runner.state().phase, Phase::PreCombatMain);

    // First pass is the controlled seat (P1, submitted by P0). Priority must
    // move to the other seat, not stay on P1.
    apply_as_current(runner.state_mut(), GameAction::PassPriority).unwrap();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "after the controlled seat passes, priority must move to P0's seat, got {:?}",
        runner.state().waiting_for
    );

    // Second pass completes the round; the empty-stack phase must advance.
    apply_as_current(runner.state_mut(), GameAction::PassPriority).unwrap();
    assert_ne!(
        runner.state().phase,
        Phase::PreCombatMain,
        "two passes under turn-control must advance the phase, not soft-lock"
    );
}

struct AuraHostChoice {
    runner: GameRunner,
    copy: ObjectId,
    confiscate: ObjectId,
    curse: ObjectId,
    island: ObjectId,
}

impl AuraHostChoice {
    fn assert_prompt(&self) {
        let state = self.runner.state();
        let WaitingFor::ReturnAsAuraTarget {
            player,
            source_id,
            returned_id,
            legal_targets,
            pending_effect,
        } = &state.waiting_for
        else {
            panic!("expected the entering Confiscate copy's host prompt");
        };
        // CR 303.4f + CR 723.3: host choice does not change the entrant's controller.
        assert_eq!(*player, P1);
        assert_eq!(*source_id, self.copy);
        assert_eq!(*returned_id, self.copy);
        assert_eq!(pending_effect.controller, P1);
        assert_eq!(pending_effect.source_id, self.copy);
        assert!(legal_targets.contains(&TargetRef::Object(self.curse)));
        assert!(legal_targets.contains(&TargetRef::Object(self.island)));
        assert!(!legal_targets.contains(&TargetRef::Player(P0)));
        assert_eq!(state.objects[&self.copy].name, "Confiscate");
        assert_eq!(state.objects[&self.copy].controller, P1);
        assert_eq!(state.objects[&self.copy].attached_to, None);
        self.assert_existing_attachments(state);
    }

    fn assert_existing_attachments(&self, state: &GameState) {
        assert_eq!(
            state.objects[&self.confiscate].attached_to,
            Some(AttachTarget::Object(self.island))
        );
        assert_eq!(
            state.objects[&self.curse].attached_to,
            Some(AttachTarget::Player(P0))
        );
        assert_eq!(state.objects[&self.curse].controller, P1);
    }

    fn assert_settled(&self, state: &GameState) {
        // CR 707.5 + CR 303.4f: the entrant is the Confiscate copy attached to Curse.
        let copy = &state.objects[&self.copy];
        assert_eq!(copy.zone, Zone::Battlefield);
        assert_eq!(copy.name, "Confiscate");
        assert_eq!(copy.attached_to, Some(AttachTarget::Object(self.curse)));
        // CR 723.3: controlling P1's decisions does not give P0 P1's Aura or its host.
        assert_eq!(copy.owner, P1);
        assert_eq!(copy.controller, P1);
        self.assert_existing_attachments(state);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(
            state.stack.is_empty(),
            "the paused spell must finish resolving"
        );
    }

    fn choose_curse(&mut self, actor: PlayerId) {
        apply(
            self.runner.state_mut(),
            actor,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(self.curse)),
            },
        )
        .expect("the authorized player can choose the legal Curse host");
        self.assert_settled(self.runner.state());
    }
}

fn tap_aura_fixture_lands(runner: &mut GameRunner, actor: PlayerId, lands: &[ObjectId]) {
    // CR 601.2h + CR 723.5a: pay costs with the spell/ability controller's own lands.
    for &source_id in lands {
        apply(
            runner.state_mut(),
            actor,
            GameAction::ActivateAbility {
                source_id,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        )
        .expect("activate a basic land's mana ability");
    }
}

fn aura_host_choice(turn_controller: Option<PlayerId>) -> AuraHostChoice {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let curse = scenario.add_real_card(P1, "Curse of Opulence", Zone::Hand, db);
    let confiscate = scenario.add_real_card(P1, "Confiscate", Zone::Hand, db);
    let copy = scenario.add_real_card(P1, "Copy Enchantment", Zone::Hand, db);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let p0_lands: Vec<_> = (0..4)
        .map(|_| scenario.add_real_card(P0, "Plains", Zone::Battlefield, db))
        .collect();
    let mountain = scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    let p1_islands: Vec<_> = (0..6)
        .map(|_| scenario.add_real_card(P1, "Island", Zone::Battlefield, db))
        .collect();
    let island = scenario.add_real_card(P2, "Island", Zone::Battlefield, db);
    for player in [P0, P1, P2] {
        for _ in 0..8 {
            scenario.add_real_card(player, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    assert!(!runner.state().debug_mode);

    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    tap_aura_fixture_lands(&mut runner, P1, &[mountain]);
    runner.cast(curse).target_player(P0).resolve();
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P0))
    );
    tap_aura_fixture_lands(&mut runner, P1, &p1_islands);
    runner.cast(confiscate).target_object(island).resolve();
    assert_eq!(
        runner.state().objects[&confiscate].attached_to,
        Some(AttachTarget::Object(island))
    );

    // Advance through P2 and P0 rather than installing a turn-control latch or prompt.
    for next_player in [P2, P0] {
        runner.advance_to_end_step();
        runner.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(runner.state().active_player, next_player);
        assert_eq!(runner.state().phase, Phase::PreCombatMain);
    }
    if let Some(actor) = turn_controller {
        assert_eq!(actor, P0);
        tap_aura_fixture_lands(&mut runner, actor, &p0_lands);
        runner.activate(mindslaver, 0).target_player(P1).resolve();
        assert_eq!(runner.state().objects[&mindslaver].zone, Zone::Graveyard);
    }
    runner.advance_to_end_step();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().turn_decision_controller, turn_controller);
    let actor = turn_controller.unwrap_or(P1);
    tap_aura_fixture_lands(&mut runner, actor, &p1_islands[..3]);
    runner.cast(copy).commit().stop_at_optional().resolve();

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("Copy Enchantment must offer its optional copy replacement");
    };
    assert_eq!(*player, P1);
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == copy)
        .expect("the entrant's own copy replacement is offered");
    apply(
        runner.state_mut(),
        actor,
        GameAction::ChooseReplacement { index },
    )
    .expect("accept Copy Enchantment's optional entry replacement");
    let WaitingFor::CopyTargetChoice {
        player,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("the accepted copy replacement must ask for its source");
    };
    assert_eq!(*player, P1);
    assert_eq!(*source_id, copy);
    assert!(valid_targets.contains(&confiscate));
    assert!(valid_targets.contains(&curse));
    apply(
        runner.state_mut(),
        actor,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(confiscate)),
        },
    )
    .expect("choose the original Confiscate, not Curse, as the copy source");
    let fixture = AuraHostChoice {
        runner,
        copy,
        confiscate,
        curse,
        island,
    };
    fixture.assert_prompt();
    fixture
}

#[test]
fn mindslaver_controller_attaches_copy_enchantment_to_player_attached_curse() {
    let mut fixture = aura_host_choice(Some(P0));
    // CR 723.5: AI candidates carry the submitter separately from the semantic owner.
    let candidates = engine::ai_support::validated_candidate_actions(fixture.runner.state());
    let host = candidates
        .iter()
        .find(|candidate| {
            matches!(
                &candidate.action,
                GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                    if *id == fixture.curse
            )
        })
        .expect("the validated AI candidates must include the legal Curse host");
    assert_eq!(host.metadata.actor, Some(P0));
    assert_eq!(host.metadata.semantic_owner, Some(P1));
    let mut simulation = fixture.runner.state().clone();
    apply_interaction_for_simulation(
        &mut simulation,
        host.metadata.actor.unwrap(),
        host.metadata.semantic_owner.unwrap(),
        host.action.clone(),
    )
    .expect("the split-boundary AI legality simulation accepts the legal host");
    fixture.assert_settled(&simulation);
    fixture.choose_curse(P0);
}

#[test]
fn aura_host_choice_rejects_non_submitters_before_accepting_the_controller() {
    let mut fixture = aura_host_choice(Some(P0));
    let prompt = fixture.runner.state().waiting_for.clone();
    for actor in [P1, P2] {
        assert!(matches!(
            apply(
                fixture.runner.state_mut(),
                actor,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(fixture.curse)),
                },
            ),
            Err(EngineError::WrongPlayer)
        ));
        assert_eq!(fixture.runner.state().waiting_for, prompt);
        fixture.assert_prompt();
    }
    fixture.choose_curse(P0);
}

#[test]
fn uncontrolled_player_settles_the_same_aura_host_choice() {
    let mut fixture = aura_host_choice(None);
    let prompt = fixture.runner.state().waiting_for.clone();
    assert!(matches!(
        apply(
            fixture.runner.state_mut(),
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(fixture.curse)),
            },
        ),
        Err(EngineError::WrongPlayer)
    ));
    assert_eq!(fixture.runner.state().waiting_for, prompt);
    fixture.assert_prompt();
    fixture.choose_curse(P1);
}

#[test]
fn aura_host_choice_rejects_missing_or_illegal_hosts_without_consuming_the_prompt() {
    let mut fixture = aura_host_choice(Some(P0));
    let prompt = fixture.runner.state().waiting_for.clone();
    for target in [None, Some(TargetRef::Player(P0))] {
        fixture.assert_prompt();
        // CR 303.4f: admission of P0's decision never waives Confiscate's enchant ability.
        assert!(matches!(
            apply(
                fixture.runner.state_mut(),
                P0,
                GameAction::ChooseTarget { target },
            ),
            Err(EngineError::InvalidAction(_))
        ));
        assert_eq!(fixture.runner.state().waiting_for, prompt);
        fixture.assert_prompt();
    }
    fixture.choose_curse(P0);
}

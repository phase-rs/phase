//! CR 603.3d + CR 800.4a: a triggered ability still choosing its targets keeps
//! the offer computed when its prompt opened. When another player leaves, a
//! permanent they controlled but a survivor owns returns to that owner
//! (CR 800.4a ends the control effect), so it becomes a legal choice even
//! though no required slot was emptied. The prompt must offer it and accept it;
//! otherwise the ability can never be put on the stack and the dilemma observer
//! it queued never resolves.

use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::PlayerActionKind;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

/// Verbatim Oracle text (MTGJSON AtomicCards).
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn dilemmas(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .player_actions_this_turn
        .iter()
        .filter(|(actor, kind)| *actor == player && *kind == PlayerActionKind::FaceDilemma)
        .count()
}

fn cast(runner: &mut GameRunner, spell: engine::types::identifiers::ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the spell");
}

/// Answer every prompt until the stack is empty at priority.
fn resolve_to_idle(runner: &mut GameRunner) {
    for _ in 0..256 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the stack resolves");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        }
    }
    panic!("the stack did not resolve");
}

/// CR 603.3d + CR 800.4a: P1's Charming Scoundrel trigger chooses its "Wicked
/// Role token attached to target creature you control" mode — the dilemma — and
/// is still choosing that target when P2, who controls P1's stolen creature
/// through Control Magic, concedes. The creature returns to P1 and must be
/// offered by the surviving prompt; choosing it completes the ability and
/// Seven of Nine, which triggered at the mode choice, draws exactly once.
#[test]
fn a_departure_offers_the_returned_permanent_to_the_surviving_target_prompt() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        for index in 0..5 {
            scenario.add_spell_to_library_top(
                player,
                &format!("Library {}-{index}", player.0),
                false,
            );
        }
    }
    let seven = scenario.add_real_card(P1, "Seven of Nine", Zone::Battlefield, db);
    // P1 owns the creature; P2 took it with P2's own Control Magic.
    let stolen = scenario.add_creature(P1, "Stolen Bear", 2, 2).id();
    // A real layer-2 control effect (CR 613.1b): the printed static "You control
    // enchanted creature", not a hand-mutated `controller` field.
    let magic = scenario
        .add_enchantment_from_oracle(P2, "Control Magic", CONTROL_MAGIC)
        .with_subtypes(vec!["Aura"])
        .with_color(vec![ManaColor::Blue])
        .id();
    // Two more "creature you control" targets keep the mode's prompt open
    // instead of auto-assigning its only choice.
    scenario.add_creature(P1, "Own Bear A", 2, 2);
    scenario.add_creature(P1, "Own Bear B", 2, 2);
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    let scoundrel = scenario.add_real_card(P1, "Charming Scoundrel", Zone::Hand, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        // CR 303.4: an Aura enters attached; `attach_to` performs the real
        // attachment-graph edit (legality gate, host `attachments` list,
        // CR 613.7e timestamp) and marks the layers dirty. Its `Option` return
        // is the Aura's PREVIOUS host (CR 701.3a/701.3b), not an outcome flag:
        // a first attach legitimately returns `None`, so assert the resulting
        // graph — `attached_to` is only written after the legality gate passes.
        attach_to(state, magic, stolen);
        assert_eq!(
            state.objects[&magic].attached_to,
            Some(AttachTarget::Object(stolen)),
            "fixture: Control Magic must legally attach to the stolen creature"
        );
        // P1 casts on their own main phase.
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&stolen].controller,
        P2,
        "REACH: P2 controls P1's creature through Control Magic"
    );

    let hand = hand_len(&runner, P1);
    cast(&mut runner, scoundrel);
    assert_eq!(
        hand_len(&runner, P1),
        hand - 1,
        "the Scoundrel left P1's hand"
    );
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority so the Scoundrel resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AbilityModeChoice { player: P1, .. }
        ),
        "REACH: the enters trigger asks P1 for its modes: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("choose the Wicked Role mode");
    let WaitingFor::TriggerTargetSelection {
        player, selection, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "REACH: the Role mode asks P1 for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1);
    assert!(
        !selection
            .current_legal_targets
            .contains(&TargetRef::Object(stolen)),
        "the stolen creature is not a creature P1 controls yet"
    );
    assert!(
        runner
            .state()
            .deferred_triggers
            .iter()
            .any(|context| context.pending.source_id == seven),
        "REACH: Seven's observer was matched at the mode choice and waits unplaced"
    );

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert_eq!(
        runner.state().objects[&stolen].controller,
        P1,
        "CR 800.4a: the departure ended Control Magic and the creature returned to P1"
    );
    assert_eq!(runner.state().objects[&stolen].zone, Zone::Battlefield);
    assert_ne!(
        runner.state().objects[&magic].zone,
        Zone::Battlefield,
        "CR 800.4a: P2's Aura left the game with its owner"
    );
    let WaitingFor::TriggerTargetSelection { selection, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the prompt survives because P1 still controls legal targets: {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        selection
            .current_legal_targets
            .contains(&TargetRef::Object(stolen)),
        "the returned creature is offered by the refiled prompt, got {:?}",
        selection.current_legal_targets
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(stolen)),
        })
        .expect("choose the returned creature");

    resolve_to_idle(&mut runner);
    assert_eq!(
        hand_len(&runner, P1),
        hand,
        "Seven drew exactly once after the Scoundrel left P1's hand"
    );
    assert_eq!(dilemmas(&runner, P1), 1);
    assert!(runner.state().stack.is_empty());
}

/// CR 603.3d + CR 115.6: P0's Gilded Drake enters and asks for "up to one
/// target creature an opponent controls". P1 controls the only eligible
/// creature and concedes while that prompt is open. Rebuilding the offer now
/// auto-skips the emptied optional slot, so the walk is complete and the
/// announcement must be finished — the trigger goes on the stack with zero
/// targets — instead of publishing a prompt whose only slot is gone. With no
/// exchange possible, the Drake is sacrificed and play resumes at priority.
#[test]
fn a_departure_that_empties_the_last_optional_slot_completes_the_announcement() {
    let Some(db) = shared_card_db() else { return };
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let prey = scenario.add_creature(P1, "Prey Bear", 2, 2).id();
    let drake = scenario.add_real_card(P0, "Gilded Drake", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let hand = hand_len(&runner, P0);
    cast(&mut runner, drake);
    assert_eq!(hand_len(&runner, P0), hand - 1, "the Drake left P0's hand");

    let mut prompted = None;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                prompted = Some((target_slots, selection));
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass so the Drake resolves");
            }
            other => panic!("unexpected prompt while staging Gilded Drake: {other:?}"),
        }
    }
    let (target_slots, selection) =
        prompted.expect("REACH: the Drake's enters trigger asks for a target");
    let [slot] = target_slots.as_slice() else {
        panic!("REACH: the trigger declares one slot, got {target_slots:?}");
    };
    assert!(
        slot.optional,
        "REACH: CR 115.6 makes \"up to one target\" optional (slot: {slot:?})"
    );
    assert!(
        slot.legal_targets.contains(&TargetRef::Object(prey)),
        "REACH: the opponent's only creature is a legal choice (slot: {slot:?})"
    );
    assert_eq!(selection.current_slot, 0);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes while the Drake's target prompt is open");
    assert!(runner.state().players[P1.0 as usize].is_eliminated);
    assert_ne!(
        runner.state().objects[&prey].zone,
        Zone::Battlefield,
        "CR 800.4a: the departing player's creature leaves the game"
    );

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the completed announcement must not leave a prompt with no active slot: {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "play resumes at priority: {:?}",
        runner.state().waiting_for
    );
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| {
            entry.source_id == drake
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .expect("REACH: the announcement completed onto the stack");
    assert_eq!(
        entry
            .ability()
            .expect("the trigger carries its ability")
            .targets,
        Vec::<TargetRef>::new(),
        "the completed announcement has zero declared targets"
    );

    resolve_to_idle(&mut runner);
    let drake_object = &runner.state().objects[&drake];
    assert_eq!(
        drake_object.zone,
        Zone::Graveyard,
        "CR 701.21a: with no exchange made, the Drake's controller sacrifices it"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&drake),
        "the Drake is in its owner P0's graveyard"
    );
    assert!(runner.state().stack.is_empty());
}

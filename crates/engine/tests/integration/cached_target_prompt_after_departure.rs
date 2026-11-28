//! TS-T — CR 601.2c + CR 800.4a: a spell still announcing its targets keeps a
//! live prompt, but a departure can change which targets are legal. P0 owns
//! three printed Grizzly Bears, controls two of them, and P2 controls the third
//! through P2's Control Magic. Ranger's Guile ("target creature you control")
//! therefore offers two legal targets when its prompt opens; P2 conceding ends
//! its control effect, the third Bear reverts to its owner P0, and the live
//! prompt must be rebuilt to offer it. At head the stale prompt still lists only
//! the two original targets and rejects the returned Bear ("Illegal target
//! selected").

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn cast(runner: &mut GameRunner, spell: ObjectId) {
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

#[test]
fn a_conceding_control_source_rebuilds_the_casts_target_prompt() {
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
    // P0 owns all three Bears, controls A and B, while P2 controls C. Control
    // Magic must enter while `bear_a` is the only creature on the battlefield:
    // CR 303.4f auto-attaches the sole legal host, while several hosts pause on
    // a host choice that `scenario_db` refuses. The intended pairing is wired
    // after `build`.
    let bear_a = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let control = scenario.add_real_card(P2, "Control Magic", Zone::Battlefield, db);
    let bear_b = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let returned = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let guile = scenario.add_real_card(P0, "Ranger's Guile", Zone::Hand, db);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        // Drop the CR 303.4f entry attachment to `bear_a`, then wire the
        // intended pairing (P2's Control Magic on the third Bear).
        state.objects.get_mut(&bear_a).unwrap().attachments.clear();
        state.objects.get_mut(&control).unwrap().attached_to = Some(returned.into());
        state
            .objects
            .get_mut(&returned)
            .unwrap()
            .attachments
            .push(control);
        state.layers_dirty.mark_full();
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&returned].controller,
        P2,
        "REACH: P2 controls P0's third Bear"
    );

    cast(&mut runner, guile);
    let legal_before = match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0);
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("REACH: Ranger's Guile asks P0 for its target: {other:?}"),
    };
    assert!(legal_before.contains(&TargetRef::Object(bear_a)));
    assert!(legal_before.contains(&TargetRef::Object(bear_b)));
    assert!(
        !legal_before.contains(&TargetRef::Object(returned)),
        "REACH: the P2-controlled Bear is not a legal target yet"
    );
    assert_eq!(legal_before.len(), 2, "REACH: exactly two legal targets");

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the target prompt is open");
    assert!(runner.state().players[P2.0 as usize].is_eliminated);
    assert_eq!(
        runner.state().objects[&returned].controller,
        P0,
        "CR 800.4a: P2's control effect ended and the Bear reverted to its owner"
    );
    assert_eq!(runner.state().objects[&returned].zone, Zone::Battlefield);

    let legal_after = match runner.state().waiting_for.clone() {
        WaitingFor::TargetSelection {
            player,
            target_slots,
            selection,
            ..
        } => {
            assert_eq!(player, P0, "the rebuilt prompt is still P0's");
            target_slots[selection.current_slot].legal_targets.clone()
        }
        other => panic!("the rebuilt cast prompt must survive the concession: {other:?}"),
    };
    assert_eq!(
        legal_after.len(),
        3,
        "the returned Bear joined the two already-legal Bears"
    );
    assert!(
        legal_after.contains(&TargetRef::Object(returned)),
        "the rebuilt prompt offers the returned Bear"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(returned)),
        })
        .expect("choose the returned Bear");
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority so Ranger's Guile resolves");
            }
            other => panic!("unexpected prompt while Ranger's Guile resolves: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&guile].zone,
        Zone::Graveyard,
        "REACH: Ranger's Guile resolved"
    );
    assert_eq!(
        runner.state().objects[&returned].power,
        Some(3),
        "the spell's +1/+1 went to the returned Bear"
    );
}

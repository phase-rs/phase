//! Radiant Strike — a single target with two alternative descriptions.

use engine::game::casting::can_cast_object_now;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn setup() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Enough for the spell and a possible Burst of Energy in response.
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(9000), false, vec![]); 5],
    );
    let strike = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Radiant Strike",
            true,
            "Destroy target artifact or tapped creature. You gain 3 life.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 3,
        })
        .id();
    (scenario, strike)
}

#[test]
fn offers_one_required_target_with_each_legal_permanent_once() {
    let (mut scenario, strike) = setup();
    let artifact = scenario.add_artifact_from_oracle(P1, "Relic", "").id();
    let creature = scenario.add_creature(P1, "Bear", 2, 2).id();
    let both = scenario
        .add_creature(P1, "Golem", 3, 3)
        .as_artifact_creature()
        .id();
    let land = scenario.add_land(P1, "Land").id();
    scenario.add_creature(P1, "Untapped Bear", 2, 2);
    let mut runner = scenario.build();
    for id in [creature, both, land] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    let card_id = runner.state().objects[&strike].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: strike,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();

    // CR 115.1a + CR 115.10b + CR 601.2c: choose one permanent. "You" adds no target.
    let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0 to choose a target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    // CR 205.2b + CR 110.5: the tapped Golem qualifies both ways, the
    // tapped land and untapped nonartifact creature qualify neither way.
    let legal = &selection.current_legal_targets;
    for id in [creature, artifact, both] {
        assert!(
            legal.contains(&TargetRef::Object(id)),
            "missing {id:?} from {legal:?}"
        );
    }
    assert_eq!(legal.len(), 3);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(both)),
        })
        .unwrap();
    runner.pass_both_players();
    // CR 701.8a + CR 608.2n: destruction and spell resolution both completed.
    assert_eq!(runner.state().objects[&both].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&strike].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn lone_nonartifact_creature_must_be_tapped_to_cast() {
    let (mut scenario, strike) = setup();
    let creature = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    // CR 601.2c + CR 110.5: the same funded spell needs a legal target.
    assert!(!can_cast_object_now(runner.state(), P0, strike));
    runner
        .state_mut()
        .objects
        .get_mut(&creature)
        .unwrap()
        .tapped = true;
    assert!(can_cast_object_now(runner.state(), P0, strike));
}

#[test]
fn destroys_only_the_chosen_permanent_and_gains_life_only_if_it_remains_legal() {
    for (target_creature, respond) in [(true, false), (false, false), (true, true)] {
        let (mut scenario, strike) = setup();
        let artifact = scenario.add_artifact_from_oracle(P1, "Relic", "").id();
        let creature = scenario.add_creature(P1, "Bear", 2, 2).id();
        let burst = scenario
            .add_spell_to_hand_from_oracle(P0, "Burst of Energy", true, "Untap target permanent.")
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            })
            .id();
        let mut runner = scenario.build();
        runner
            .state_mut()
            .objects
            .get_mut(&creature)
            .unwrap()
            .tapped = true;
        let (victim, other) = if target_creature {
            (creature, artifact)
        } else {
            (artifact, creature)
        };
        let cast = runner.cast(strike).target_object(victim);
        let outcome = if respond {
            let mut committed = cast.commit();
            assert_eq!(committed.state().stack[0].source_id, strike);
            assert!(committed.state().objects[&victim].tapped);
            // CR 117.3c + CR 117.4: P0 retains priority, then both pass on Burst.
            committed.cast(burst).target_object(victim).commit();
            committed.act(GameAction::PassPriority).unwrap();
            committed.act(GameAction::PassPriority).unwrap();
            // CR 701.26b: the target untaps while Radiant Strike still waits.
            assert_eq!(committed.state().objects[&burst].zone, Zone::Graveyard);
            assert!(!committed.state().objects[&victim].tapped);
            assert_eq!(committed.state().stack.len(), 1);
            assert_eq!(committed.state().stack[0].source_id, strike);
            committed.resolve()
        } else {
            cast.resolve()
        };
        // CR 608.2b: losing the only legal target stops both instructions.
        // Another legal artifact cannot substitute for the chosen object.
        outcome.assert_zone(&[other], Zone::Battlefield);
        if respond {
            outcome.assert_zone(&[victim], Zone::Battlefield);
            outcome.assert_life_delta(P0, 0);
        } else {
            // CR 701.8a + CR 608.2c: destroy the target, then gain life.
            outcome.assert_zone(&[victim], Zone::Graveyard);
            // CR 109.5 + CR 119.3: the spell's controller gains 3.
            outcome.assert_life_delta(P0, 3);
        }
        outcome.assert_life_delta(P1, 0);
        outcome.assert_zone(&[strike], Zone::Graveyard);
        assert!(outcome.state().stack.is_empty());
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
    }
}

//! PRODUCTION-PATH repro for Springheart Nantuko: loads the real card-data.json
//! ability structure via `add_real_card` + `rehydrate_game_from_card_db`, rather
//! than re-parsing the Oracle text. This exercises the exact typed structure the
//! deployed app uses (serialization → deserialization round-trip).

use super::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

fn insect_tokens(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| {
            o.is_token
                && o.zone == Zone::Battlefield
                && o.controller == P0
                && o.card_types.subtypes.iter().any(|s| s == "Insect")
        })
        .count()
}

fn grizzly_copies(runner: &engine::game::scenario::GameRunner) -> usize {
    runner
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.name == "Grizzly Bears")
        .count()
}

fn resolve_landfall(
    runner: &mut GameRunner,
    forest: ObjectId,
    nantuko: ObjectId,
    accept: Option<bool>,
) {
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .expect("play Forest");
    assert_eq!(runner.state().stack.len(), 1, "landfall triggers");
    assert_eq!(runner.state().stack[0].source_id, nantuko);
    for _ in 0..2 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("pass on landfall");
    }
    if let Some(accept) = accept {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == nantuko)
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept })
            .expect("decide on Nantuko's payment");
    }
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution left {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn springheart_realdb_attached_accept_makes_copy() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host_id = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 702.103b: attach in the real bestowed-Aura form. A printed creature
    // hand-attached to a creature is exactly what CR 704.5p sentence 1 sweeps.
    runner.attach_as_bestowed_aura(sh_id, host_id);
    // Floating mana so the pay clearly succeeds.
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, Some(true));
    assert_eq!(grizzly_copies(&runner), 1, "accept → copy of host");
    assert_eq!(
        insect_tokens(&runner),
        0,
        "no insect fallback when copy made"
    );
}

#[test]
fn springheart_realdb_attached_decline_makes_insect() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let host_id = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 702.103b: attach in the real bestowed-Aura form. A printed creature
    // hand-attached to a creature is exactly what CR 704.5p sentence 1 sweeps.
    runner.attach_as_bestowed_aura(sh_id, host_id);
    // CR 118.3 + CR 608.2d: fund the decliner with {1}{G} floating mana
    // (mirroring the accept test) so the pay prompt is reachable and the
    // decline runs the genuine decline branch instead of being suppressed.
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, Some(false));
    assert_eq!(insect_tokens(&runner), 1, "decline → insect fallback token");
    assert_eq!(grizzly_copies(&runner), 0, "no copy when declined");
}

#[test]
fn springheart_realdb_unattached_no_prompt_makes_insect() {
    let db = shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let sh_id = scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
    let forest = scenario.add_land_to_hand(P0, "Forest").id();

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for ty in [ManaType::Green, ManaType::Green] {
        runner.state_mut().players[0]
            .mana_pool
            .add(ManaUnit::new(ty, ObjectId(0), false, vec![]));
    }

    resolve_landfall(&mut runner, forest, sh_id, None);
    assert_eq!(
        insect_tokens(&runner),
        1,
        "unattached → insect fallback token"
    );
    assert_eq!(grizzly_copies(&runner), 0, "no copy when unattached");
}

#[test]
fn springheart_realdb_same_landfall_order_changes_champion_counters() {
    let db = shared_card_db().expect("integration card fixture");
    for (champion_first, expected_counters) in [(true, 1), (false, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let champion = scenario.add_real_card(P0, "Champion of the Parish", Zone::Battlefield, db);
        let vanguard = scenario.add_real_card(P0, "Elite Vanguard", Zone::Battlefield, db);
        let champion_aura =
            scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
        let vanguard_aura =
            scenario.add_real_card(P0, "Springheart Nantuko", Zone::Battlefield, db);
        let forest = scenario.add_land_to_hand(P0, "Forest").id();
        let mana = [
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Colorless,
        ];
        scenario.with_mana_pool(
            P0,
            mana.into_iter()
                .map(|ty| ManaUnit::new(ty, ObjectId(0), false, vec![]))
                .collect(),
        );

        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        runner.attach_as_bestowed_aura(champion_aura, champion);
        runner.attach_as_bestowed_aura(vanguard_aura, vanguard);
        let card_id = runner.state().objects[&forest].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: forest,
                card_id,
            })
            .expect("P0 plays one Forest");

        let WaitingFor::OrderTriggers {
            player: P0,
            triggers,
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P0 to order two Nantuko triggers, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(triggers.len(), 2);
        assert_eq!(
            runner.state().objects[&champion_aura].attached_to,
            Some(champion.into())
        );
        assert_eq!(
            runner.state().objects[&vanguard_aura].attached_to,
            Some(vanguard.into())
        );

        // CR 603.3b and CR 405.5: submit bottom to top, then resolve top first.
        let placement = if champion_first {
            [vanguard_aura, champion_aura]
        } else {
            [champion_aura, vanguard_aura]
        };
        let order = placement
            .iter()
            .map(|source| {
                triggers
                    .iter()
                    .position(|trigger| trigger.source_id == *source)
                    .expect("each Nantuko is listed in the prompt")
            })
            .collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("choose the Landfall order");

        let mut payments = placement.into_iter().rev();
        // At most five resolutions: two Landfall abilities and up to three Champion triggers.
        for _ in 0..12 {
            let waiting = &runner.state().waiting_for;
            let action = if matches!(waiting, WaitingFor::Priority { player: P0 | P1 })
                && !runner.state().stack.is_empty()
            {
                GameAction::PassPriority
            } else if matches!(waiting, WaitingFor::Priority { player: P0 }) {
                break;
            } else {
                let WaitingFor::OptionalEffectChoice {
                    player: P0,
                    source_id,
                    ..
                } = waiting
                else {
                    panic!("unexpected prompt during ordered Landfall: {waiting:?}");
                };
                assert_eq!(Some(*source_id), payments.next(), "pay in the chosen order");
                GameAction::DecideOptionalEffect { accept: true }
            };
            runner
                .act(action)
                .expect("resolve Landfall and Champion triggers");
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(payments.next(), None, "both optional payments were offered");
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            0,
            "both payments succeeded"
        );
        assert_eq!(insect_tokens(&runner), 0);

        for (name, counters) in [
            ("Champion of the Parish", expected_counters),
            ("Elite Vanguard", 0),
        ] {
            let mut copies = runner
                .state()
                .objects
                .values()
                .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.name == name);
            let copy = copies
                .next()
                .expect("each attachment produced a named token");
            assert!(copies.next().is_none(), "expected exactly one {name} token");
            assert_eq!((copy.owner, copy.controller), (P0, P0));
            assert_eq!(
                copy.counters
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                counters,
                "{name} copy, Champion resolves first: {champion_first}"
            );
        }
    }
}

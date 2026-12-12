use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::parse_counter_type;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const SUPPER: &str = r#"Put onto the battlefield under your control all creature cards in your opponents' graveyards that were put there from the battlefield this turn. They are Food artifacts with "{2}, {T}, Sacrifice this artifact: You gain 3 life." (They lose all other types and subtypes.)"#;
const ENCORE: &str = "Put onto the battlefield under your control all creature cards in all graveyards that were put there from the battlefield this turn.";
const GRIM_BETRAYAL: &str = "Myojin of Grim Betrayal enters with an indestructible counter on it if you cast it from your hand.\nRemove an indestructible counter from Myojin of Grim Betrayal: Put onto the battlefield under your control all creature cards in all graveyards that were put there from anywhere this turn.";
const NIGHTS_REACH: &str = "Myojin of Night's Reach and Grim Betrayal enters the battlefield with an indestructible counter on it if you cast it from your hand.\nRemove an indestructible counter from Myojin of Night's Reach and Grim Betrayal: Each opponent discards their hand. Put onto the battlefield under your control all creature cards in all graveyards that were put there from anywhere this turn.";

fn printed(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixtures"),
    )
}

fn scenario_at_end_step() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Swamp", "Swamp", "Swamp"]);
    }
    scenario.with_mana_pool(
        P0,
        (0..10)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(9900), false, vec![]))
            .collect(),
    );
    scenario
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn pass_to_p0(runner: &mut GameRunner) {
    if matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ) {
        runner
            .act(GameAction::PassPriority)
            .expect("P1 passes priority");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

fn kill(runner: &mut GameRunner, murder: ObjectId, victim: ObjectId) {
    pass_to_p0(runner);
    runner
        .cast(murder)
        .target_object(victim)
        .resolve()
        .assert_zone(&[victim], Zone::Graveyard);
    assert_finished(runner);
}

fn discard(runner: &mut GameRunner, charm: ObjectId, victim: ObjectId) {
    pass_to_p0(runner);
    runner
        .cast(charm)
        .modes(&[0])
        .target_player(P1)
        .discard(&[victim])
        .resolve()
        .assert_zone(&[victim], Zone::Graveyard);
    assert_finished(runner);
}

fn next_upkeep(runner: &mut GameRunner) {
    let next_turn = runner.state().turn_number + 1;
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().turn_number, next_turn);
    for color in [ManaType::Black; 12].into_iter().chain([ManaType::Blue]) {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(9900), false, vec![]));
    }
}

fn assert_food(runner: &GameRunner, card: ObjectId) {
    let object = &runner.state().objects[&card];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.controller, P0);
    assert_eq!(object.card_types.core_types, [CoreType::Artifact]);
    assert_eq!(object.card_types.subtypes, ["Food"]);
}

#[test]
fn supper_and_encore_select_the_printed_same_turn_death_population() {
    for (name, oracle, cost) in [
        ("Supper for Spiders", SUPPER, "{1}{B}"),
        ("Thrilling Encore", ENCORE, "{4}{B}"),
    ] {
        let mut scenario = scenario_at_end_step();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, true, oracle)
            .with_mana_cost(parse_mtgjson_mana_cost(cost))
            .id();
        let prior = printed(&mut scenario, P1, "Savannah Lions", Zone::Battlefield);
        let discarded = printed(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
        let own = printed(&mut scenario, P0, "Silvercoat Lion", Zone::Battlefield);
        let other = printed(&mut scenario, P1, "Runeclaw Bear", Zone::Battlefield);
        let murders = [(); 3].map(|()| printed(&mut scenario, P0, "Murder", Zone::Hand));
        let charm = printed(&mut scenario, P0, "Funeral Charm", Zone::Hand);
        let mut runner = scenario.build();

        kill(&mut runner, murders[0], prior);
        next_upkeep(&mut runner);
        kill(&mut runner, murders[1], own);
        kill(&mut runner, murders[2], other);
        discard(&mut runner, charm, discarded);

        pass_to_p0(&mut runner);
        let outcome = runner.cast(spell).resolve();
        outcome.assert_zone(&[prior, discarded], Zone::Graveyard);
        outcome.assert_zone(&[other], Zone::Battlefield);
        assert_eq!(outcome.controller(other), P0, "{name}");
        if name == "Supper for Spiders" {
            outcome.assert_zone(&[own], Zone::Graveyard);
            assert_food(&runner, other);
        } else {
            outcome.assert_zone(&[own], Zone::Battlefield);
            assert_eq!(outcome.controller(own), P0);
            assert_eq!(
                runner.state().objects[&other].card_types.core_types,
                [CoreType::Creature]
            );
        }
        assert_finished(&runner);
    }
}

#[test]
fn supper_returns_food_with_entry_and_the_grant_ends_on_a_blink() {
    let mut scenario = scenario_at_end_step();
    let supper = scenario
        .add_spell_to_hand_from_oracle(P0, "Supper for Spiders", true, SUPPER)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}"))
        .id();
    let chip = printed(&mut scenario, P1, "The Reality Chip", Zone::Battlefield);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let bystander = printed(&mut scenario, P0, "Savannah Lions", Zone::Battlefield);
    printed(&mut scenario, P0, "Reckless Fireweaver", Zone::Battlefield);
    printed(&mut scenario, P0, "Soul Warden", Zone::Battlefield);
    let murders = [(); 2].map(|()| printed(&mut scenario, P0, "Murder", Zone::Hand));
    let blink = printed(&mut scenario, P0, "Planar Incision", Zone::Hand);
    let mut runner = scenario.build();
    let chip_abilities = runner.state().objects[&chip].abilities.clone();

    kill(&mut runner, murders[0], chip);
    kill(&mut runner, murders[1], bears);
    let outcome = runner.cast(supper).resolve();
    outcome.assert_life_delta(P1, -2); // Reckless Fireweaver sees two artifacts.
    outcome.assert_life_delta(P0, 0); // Soul Warden sees zero creatures.
    assert_finished(&runner);
    for card in [chip, bears] {
        assert_food(&runner, card);
    }
    let object = &runner.state().objects[&chip];
    assert_eq!(object.card_types.supertypes, [Supertype::Legendary]);
    assert!(!chip_abilities.is_empty());
    for ability in chip_abilities.iter() {
        assert!(
            object.abilities.contains(ability),
            "printed ability lost: {ability:?}"
        );
    }
    assert_eq!(
        runner.state().objects[&bystander].card_types.core_types,
        [CoreType::Creature]
    );

    next_upkeep(&mut runner);
    for card in [chip, bears] {
        assert_food(&runner, card);
    }
    pass_to_p0(&mut runner);
    let food = &runner.state().objects[&bears];
    assert_eq!(food.abilities.len(), 1);
    assert_eq!(food.abilities[0].kind, AbilityKind::Activated);
    let mana_before = runner.state().players[P0.0 as usize].mana_pool.total();
    let outcome = runner.activate(bears, 0).resolve();
    assert_eq!(
        runner.state().players[P0.0 as usize].mana_pool.total(),
        mana_before - 2
    );
    assert!(outcome.events().iter().any(|event| {
        matches!(event, GameEvent::PermanentTapped { object_id, .. } if *object_id == bears)
    }));
    outcome.assert_life_delta(P0, 3);
    outcome.assert_zone(&[bears], Zone::Graveyard);
    assert_finished(&runner);

    pass_to_p0(&mut runner);
    let incarnation = runner.state().objects[&chip].incarnation;
    runner
        .cast(blink)
        .target_object(chip)
        .resolve()
        .assert_life_delta(P0, 1);
    assert_finished(&runner);
    let object = &runner.state().objects[&chip];
    assert_ne!(object.incarnation, incarnation);
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.controller, P1);
    assert_eq!(
        object.card_types.core_types,
        [CoreType::Artifact, CoreType::Creature]
    );
    assert_eq!(object.card_types.subtypes, ["Equipment", "Jellyfish"]);
    assert_eq!(object.abilities, chip_abilities);
}

#[test]
fn myojin_return_arrivals_from_any_origin_this_turn() {
    for (name, oracle, power, toughness) in [
        ("Myojin of Grim Betrayal", GRIM_BETRAYAL, 5, 2),
        (
            "Myojin of Night's Reach and Grim Betrayal",
            NIGHTS_REACH,
            10,
            4,
        ),
    ] {
        let mut scenario = scenario_at_end_step();
        let myojin = scenario
            .add_creature_from_oracle(P0, name, power, toughness, oracle)
            .id();
        scenario.with_counter(myojin, parse_counter_type("indestructible"), 1);
        let prior = printed(&mut scenario, P1, "Savannah Lions", Zone::Battlefield);
        let discarded = printed(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
        let own = printed(&mut scenario, P0, "Silvercoat Lion", Zone::Battlefield);
        let murders = [(); 2].map(|()| printed(&mut scenario, P0, "Murder", Zone::Hand));
        let charm = printed(&mut scenario, P0, "Funeral Charm", Zone::Hand);
        let mut runner = scenario.build();
        kill(&mut runner, murders[0], prior);
        next_upkeep(&mut runner);
        kill(&mut runner, murders[1], own);
        if name == "Myojin of Grim Betrayal" {
            discard(&mut runner, charm, discarded);
        } else {
            assert_eq!(runner.state().objects[&discarded].zone, Zone::Hand);
        }
        pass_to_p0(&mut runner);
        let outcome = runner.activate(myojin, 0).resolve();
        outcome.assert_zone(&[prior], Zone::Graveyard);
        outcome.assert_zone(&[own, discarded], Zone::Battlefield);
        if name == "Myojin of Night's Reach and Grim Betrayal" {
            assert!(outcome.events().iter().any(|event| {
                matches!(event, GameEvent::ZoneChanged {
                    object_id, from: Some(Zone::Hand), to: Zone::Graveyard, ..
                } if *object_id == discarded)
            }));
        }
        assert_eq!(outcome.controller(discarded), P0);
        assert_finished(&runner);
    }
}

#[test]
fn myojin_discards_and_returns_creatures_from_both_opponents() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::End);
    let myojin = scenario
        .add_creature_from_oracle(
            P0,
            "Myojin of Night's Reach and Grim Betrayal",
            10,
            4,
            NIGHTS_REACH,
        )
        .id();
    scenario.with_counter(myojin, parse_counter_type("indestructible"), 1);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
    let lions = printed(&mut scenario, p2, "Savannah Lions", Zone::Hand);
    let mut runner = scenario.build();

    let outcome = runner.activate(myojin, 0).resolve();
    outcome.assert_zone(&[bears, lions], Zone::Battlefield);
    for card in [bears, lions] {
        assert!(outcome.events().iter().any(|event| {
            matches!(event, GameEvent::ZoneChanged {
                object_id, from: Some(Zone::Hand), to: Zone::Graveyard, ..
            } if *object_id == card)
        }));
        assert_eq!(outcome.controller(card), P0);
    }
    assert_finished(&runner);
}

#[test]
fn grave_expectations_exiles_cards_from_both_opponents() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Black,
            ObjectId(9900),
            false,
            vec![],
        )],
    );
    let spell = printed(&mut scenario, P0, "Grave Expectations", Zone::Hand);
    let own = printed(&mut scenario, P0, "Swamp", Zone::Graveyard);
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Graveyard);
    let lions = printed(
        &mut scenario,
        PlayerId(2),
        "Savannah Lions",
        Zone::Graveyard,
    );
    let mut runner = scenario.build();
    let starting_life = runner.life(P0);

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Grave Expectations");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("choose the exile mode");

    let WaitingFor::TargetSelection {
        player: P0,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the caster's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    let mut offered = selection.current_legal_targets.clone();
    offered.sort();
    let mut expected = [TargetRef::Object(bears), TargetRef::Object(lions)];
    expected.sort();
    assert_eq!(offered, expected, "offer only the two opponents' cards");
    runner
        .act(GameAction::SelectTargets {
            targets: expected.to_vec(),
        })
        .expect("target both opponents' cards");
    runner.resolve_top();

    assert_eq!(runner.state().objects[&own].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&lions].zone, Zone::Exile);
    assert_eq!(runner.life(P0), starting_life + 3);
    assert_finished(&runner);
}

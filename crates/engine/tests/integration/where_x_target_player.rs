use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::dungeon::DungeonId;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::player_has_hexproof;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::{parse_counter_type, CounterType};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PACT: &str = "Choose a creature type. Target player draws X cards and loses X life, where X is the number of creatures they control of the chosen type.";
const MOUTH: &str = "When The Mouth of Sauron enters, target player mills three cards. Then amass Orcs X, where X is the number of instant and sorcery cards in that player's graveyard. (Put X +1/+1 counters on an Army you control. It's also an Orc. If you don't control an Army, create a 0/0 black Orc Army creature token first.)";

fn printed(scenario: &mut GameScenario, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        owner,
        name,
        zone,
        shared_card_db().expect("printed fixtures"),
    )
}

fn mana(types: &[ManaType]) -> Vec<ManaUnit> {
    types
        .iter()
        .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

fn start_cast(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin announcement");
}

fn select_spell_targets(runner: &mut GameRunner, targets: &[TargetRef]) {
    let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected spell target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), targets.len());
    for (slot, target) in target_slots.iter().zip(targets) {
        assert!(slot.legal_targets.contains(target));
        if matches!(target, TargetRef::Player(_)) {
            assert!(slot.legal_targets.contains(&TargetRef::Player(P0)));
            assert!(slot.legal_targets.contains(&TargetRef::Player(P1)));
        }
    }
    runner
        .act(GameAction::SelectTargets {
            targets: targets.to_vec(),
        })
        .expect("announce targets");
    assert_eq!(runner.state().stack.len(), 1);
}

fn finish(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn respond_with_hexproof(runner: &mut GameRunner, response: ObjectId) {
    assert!(!player_has_hexproof(runner.state(), P1));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner.pass_holding_team().expect("give P1 priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.cast(response).commit().state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    assert!(player_has_hexproof(runner.state(), P1));
}

fn inscription(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 5]));
    printed(scenario, P0, "Inscription of Abundance", Zone::Hand)
}

fn announce_inscription(runner: &mut GameRunner, spell: ObjectId, creature: Option<ObjectId>) {
    start_cast(runner, spell);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalCost {
            index: usize::from(creature.is_none()),
        })
        .expect("decide kicker");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P0, .. }
    ));
    let indices = if creature.is_some() {
        vec![0, 1]
    } else {
        vec![1]
    };
    runner
        .act(GameAction::SelectModes { indices })
        .expect("announce modes");
    let targets: Vec<_> = creature
        .into_iter()
        .map(TargetRef::Object)
        .chain([TargetRef::Player(P1)])
        .collect();
    select_spell_targets(runner, &targets);
}

// CR 107.1b + CR 608.2h: Read the target's current creatures and floor a negative result.
#[test]
fn inscription_reads_the_target_players_maximum_power() {
    for (power, life) in [(5, 25), (-2, 20)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spell = inscription(&mut scenario);
        scenario.add_creature(P0, "Caster's creature", 2, 2);
        scenario.add_creature(P1, "Target's creature", power, 5);
        let mut runner = scenario.build();

        announce_inscription(&mut runner, spell, None);
        finish(&mut runner);
        assert_eq!(runner.state().players[0].life, 20);
        assert_eq!(runner.state().players[1].life, life);
    }
}

// CR 608.2c: The counter mode changes the population before the life mode reads it.
#[test]
fn kicked_inscription_counts_power_after_the_counter_mode() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = inscription(&mut scenario);
    scenario.add_creature(P0, "Caster's creature", 2, 2);
    let creature = scenario.add_creature(P1, "Target's creature", 5, 5).id();
    let mut runner = scenario.build();

    announce_inscription(&mut runner, spell, Some(creature));
    finish(&mut runner);
    assert_eq!(
        runner.state().objects[&creature]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
    assert_eq!(runner.state().players[1].life, 27);
}

// CR 608.2b: Losing the player target leaves the independently legal creature mode.
#[test]
fn kicked_inscription_keeps_the_legal_mode_after_surge() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = inscription(&mut scenario);
    let surge = printed(&mut scenario, P1, "Surge of Salvation", Zone::Hand);
    scenario.with_mana_pool(P1, mana(&[ManaType::White]));
    let creature = scenario.add_creature(P0, "Caster's creature", 2, 2).id();
    scenario.add_creature(P1, "Target's creature", 5, 5);
    let mut runner = scenario.build();

    announce_inscription(&mut runner, spell, Some(creature));
    respond_with_hexproof(&mut runner, surge);
    finish(&mut runner);
    assert_eq!(
        runner.state().objects[&creature]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
    assert_eq!(runner.state().players[1].life, 20);
}

#[test]
fn pact_uses_the_target_players_chosen_creature_type_for_draw_and_life_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Pact of the Serpent", false, PACT)
        .id();
    printed(&mut scenario, P0, "Llanowar Elves", Zone::Battlefield);
    for _ in 0..3 {
        printed(&mut scenario, P1, "Llanowar Elves", Zone::Battlefield);
        scenario.add_card_to_library_top(P1, "Drawn card");
    }
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();

    start_cast(&mut runner, spell);
    select_spell_targets(&mut runner, &[TargetRef::Player(P1)]);
    runner.advance_until_stack_empty();
    let WaitingFor::NamedChoice {
        player: P0,
        choice_type: ChoiceType::CreatureType { .. },
        options,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected creature type choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(options.iter().any(|option| option == "Elf"));
    runner
        .act(GameAction::ChooseOption {
            choice: "Elf".into(),
        })
        .expect("choose Elf");
    finish(&mut runner);
    assert_eq!(runner.state().players[1].hand.len(), 3);
    assert_eq!(runner.state().players[1].life, 17);
    assert_eq!(runner.state().players[0].life, 20);
}

fn mouth_trigger(runner: &mut GameRunner, mouth: ObjectId) {
    assert_eq!(runner.cast(mouth).commit().state().stack.len(), 1);
    runner.advance_until_stack_empty();
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected ETB's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].legal_targets.len(), 2);
    for player in [P0, P1] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Player(player)));
    }
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("announce ETB's target");
    assert_eq!(runner.state().stack.len(), 1);
    let trigger = &runner.state().stack[0];
    assert_eq!(trigger.source_id, mouth);
    assert_eq!(
        trigger.ability().expect("ETB").targets,
        [TargetRef::Player(P1)]
    );
}

fn mouth_fixture(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    let mouth = scenario
        .add_creature_to_hand_from_oracle(P0, "The Mouth of Sauron", 3, 4, MOUTH)
        .id();
    let plating = printed(scenario, P1, "Lazotep Plating", Zone::Hand);
    scenario.with_mana_pool(P1, mana(&[ManaType::Colorless, ManaType::Blue]));

    printed(scenario, P0, "Negate", Zone::Graveyard);
    printed(scenario, P1, "Murder", Zone::Graveyard);
    printed(scenario, P1, "Forest", Zone::Graveyard);
    printed(scenario, P1, "Negate", Zone::Library);
    printed(scenario, P1, "Grizzly Bears", Zone::Library);
    printed(scenario, P1, "Divination", Zone::Library);
    (mouth, plating)
}

// CR 404.1 + CR 608.2c + CR 701.47a: Count the chosen graveyard after milling.
#[test]
fn mouth_amasses_using_only_the_target_graveyard_after_milling() {
    let mut scenario = GameScenario::new();
    let (mouth, _) = mouth_fixture(&mut scenario);
    let mut runner = scenario.build();
    mouth_trigger(&mut runner, mouth);
    assert_eq!(runner.state().players[1].graveyard.len(), 2);

    finish(&mut runner);
    assert_eq!(runner.state().players[1].graveyard.len(), 5);
    let army = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .find(|object| {
            object.is_token
                && object.controller == P0
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Army")
        })
        .expect("P0 amasses an Army");
    assert_eq!(
        army.counters(Reader::Outside).get(&CounterType::Plus1Plus1),
        Some(&3)
    );
    assert!(army
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Orc"));
}

// CR 115.1d + CR 603.3d + CR 608.2b: A trigger with an illegal sole target is removed.
#[test]
fn mouth_neither_mills_nor_amasses_after_plating() {
    let mut scenario = GameScenario::new();
    let (mouth, plating) = mouth_fixture(&mut scenario);
    let mut runner = scenario.build();
    mouth_trigger(&mut runner, mouth);

    respond_with_hexproof(&mut runner, plating);
    finish(&mut runner);
    assert_eq!(runner.state().players[1].library.len(), 3);
    assert!(!runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .any(|object| object.is_token && object.controller == P0));
}

#[test]
fn keening_stone_counts_the_targets_graveyard_before_milling() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let stone = scenario.add_artifact_from_oracle(P0, "Keening Stone",
        "{5}, {T}: Target player mills X cards, where X is the number of cards in that player's graveyard.").id();
    scenario.with_mana_pool(P0, mana(&[ManaType::Colorless; 5]));
    printed(&mut scenario, P0, "Forest", Zone::Graveyard);
    for _ in 0..5 {
        printed(&mut scenario, P1, "Forest", Zone::Graveyard);
    }
    for _ in 0..7 {
        scenario.add_card_to_library_top(P1, "Library card");
    }
    let mut runner = scenario.build();
    let outcome = runner.activate(stone, 0).target_player(P1).resolve();
    assert_eq!(outcome.state().players[1].library.len(), 2);
    assert_eq!(outcome.state().players[1].graveyard.len(), 10);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

// CR 608.2b + CR 608.2c: The resumed quantity uses the named declaration.
#[test]
fn parked_aggregate_reads_the_second_declaration_after_die_keep() {
    use engine::types::ability::{
        AbilityDefinition, AbilityKind, AggregateFunction, CardTypeSetSource, ChosenGroupId,
        ControllerRef, DieRollModifier, Effect, ObjectProperty, PropertyAggregate, QuantityExpr,
        QuantityRef, SubAbilityLink, TargetFilter, TypeFilter, TypedFilter,
    };
    use engine::types::events::GameEvent;

    // Kicked Inscription of Abundance is the nearest printed analogue. It
    // combines multiple targets and a where-X population read. No printed
    // card combines this quantity shape with two player declarations.
    let first = ChosenGroupId::declared_player(0);
    let second = ChosenGroupId::declared_player(1);
    let declaration = |group| {
        let mut ability = AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::TargetOnly {
                target: TargetFilter::Player,
            },
        );
        ability.declares_chosen_group = Some(group);
        ability.sub_link = SubAbilityLink::SequentialSibling;
        ability
    };
    let aggregate = PropertyAggregate::new(
        AggregateFunction::Max,
        ObjectProperty::Power,
        CardTypeSetSource::Objects {
            filter: TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Creature)
                    .controller(ControllerRef::DeclaredPlayer { group: second }),
            ),
        },
    )
    .expect("declared controller is valid for an object population");
    let mut roll = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::RollDie {
            count: QuantityExpr::Fixed { value: 1 },
            sides: 1,
            results: vec![],
            modifier: Some(DieRollModifier::Add {
                value: QuantityExpr::Ref {
                    qty: QuantityRef::PropertyAggregate(aggregate),
                },
            }),
        },
    );
    roll.sub_link = SubAbilityLink::SequentialSibling;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(
        P0,
        "Barbarian Class",
        "If you would roll one or more dice, instead roll that many dice plus one and ignore the lowest roll.",
    );
    scenario.add_creature(P0, "First group's creature", 2, 2);
    scenario.add_creature(P1, "Second group's creature", 5, 5);
    let spell = scenario
        .add_spell_to_hand(P0, "Declared-player roll", false)
        .with_ability_definition(
            declaration(first).sub_ability(declaration(second).sub_ability(roll)),
        )
        .id();
    let mut runner = scenario.build();
    start_cast(&mut runner, spell);
    for player in [P0, P1] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            })
            .expect("announce the player declaration");
    }
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::DieKeepChoice {
        player: P0,
        results,
        ignore_count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a die keep prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(results.as_slice(), [1, 1]);
    let result = runner
        .act(GameAction::SelectDieRolls {
            ignore_indices: vec![0],
        })
        .expect("resume the parked roll");
    let rolls: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DieRolled { result, .. } => *result,
            _ => None,
        })
        .collect();
    assert_eq!(
        rolls,
        [6],
        "natural 1 plus the second player's greatest power"
    );
    finish(&mut runner);
}

#[test]
fn legacy_parked_declaration_payload_loads_without_player_groups() {
    use engine::types::resolution::CapturedDeclarationPayload;

    let legacy = serde_json::json!({
        "targets": [TargetRef::Player(P1)],
        "target_pins": [null],
        "ahead": 1
    });
    let payload: CapturedDeclarationPayload =
        serde_json::from_value(legacy.clone()).expect("read a pre-group parked payload");
    assert_eq!(payload.targets, [TargetRef::Player(P1)]);
    assert_eq!(payload.ahead, 1);
    assert!(payload.declared_players.is_empty());
    assert_eq!(serde_json::to_value(payload).unwrap(), legacy);
}

// CR 111.2 + CR 608.2h: You create the tokens using the opponent’s artifact count.
#[test]
fn curious_herd_counts_the_target_opponents_artifacts() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let target = PlayerId(2);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Curious Herd", true,
            "Choose target opponent. You create X 3/3 green Beast creature tokens, where X is the number of artifacts that player controls.")
        .id();
    scenario.add_artifact_from_oracle(P0, "Caster's artifact", "");
    for name in ["First opposing artifact", "Second opposing artifact"] {
        scenario.add_artifact_from_oracle(target, name, "");
    }
    let mut runner = scenario.build();

    start_cast(&mut runner, spell);
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!("expected opponent target prompt");
    };
    assert_eq!(target_slots.len(), 1);
    for opponent in [P1, target] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Player(opponent)));
    }
    assert_eq!(target_slots[0].legal_targets.len(), 2);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(target)],
        })
        .expect("choose target opponent");
    finish(&mut runner);

    let beasts: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| {
            object.is_token
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Beast")
        })
        .collect();
    assert_eq!(beasts.len(), 2);
    assert!(beasts.iter().all(|beast| beast.controller == P0));
}

// CR 404.1 + CR 608.2h: Read the target opponent’s creature cards at resolution.
#[test]
fn liliana_ultimate_counts_the_target_opponents_creature_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let liliana = scenario.add_planeswalker_from_oracle(P0, "Liliana, Death Mage", "Liliana", 8,
        "[+1]: Return up to one target creature card from your graveyard to your hand.\n[−3]: Destroy target creature. Its controller loses 2 life.\n[−7]: Target opponent loses 2 life for each creature card in their graveyard.")
        .id();
    printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    for _ in 0..3 {
        printed(&mut scenario, P1, "Grizzly Bears", Zone::Graveyard);
    }
    printed(&mut scenario, P1, "Forest", Zone::Graveyard);
    let mut runner = scenario.build();

    let outcome = runner.activate(liliana, 2).target_player(P1).resolve();
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert_eq!(outcome.state().players[0].life, 20);
    assert_eq!(outcome.state().players[1].life, 14);
}

// CR 608.2c + CR 701.47a: Each player amasses for their surviving Rat population.
#[test]
fn rat_of_god_amasses_from_each_players_own_rat_count() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_spell_to_hand_from_oracle(P0, "Rat of God", false,
        "Destroy all non-Rat creatures. They can't be regenerated, of course. Then each player amasses Rats X, where X is the number of Rats they control.")
        .id();
    let caster_army = scenario
        .add_creature(P0, "Caster's Rat Army", 1, 1)
        .with_subtypes(vec!["Rat", "Army"])
        .id();
    let target_army = scenario
        .add_creature(P1, "Opponent's Rat Army", 1, 1)
        .with_subtypes(vec!["Rat", "Army"])
        .id();
    scenario
        .add_creature(P1, "Another Rat", 1, 1)
        .with_subtypes(vec!["Rat"]);
    let bear = scenario.add_creature(P1, "Non-Rat", 2, 2).id();
    let mut runner = scenario.build();

    assert_eq!(runner.cast(spell).commit().state().stack.len(), 1);
    finish(&mut runner);
    assert!(!runner.state().battlefield.contains(&bear));
    for (army, expected) in [(caster_army, 1), (target_army, 2)] {
        assert_eq!(
            runner.state().objects[&army]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&expected)
        );
    }
}

// CR 404.1 + CR 608.2c: Count the recipient’s land cards after destroying the land.
#[test]
fn roiling_terrain_counts_the_land_controllers_graveyard_after_destruction() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_spell_to_hand_from_oracle(P0, "Roiling Terrain", false,
        "Destroy target land, then Roiling Terrain deals damage to that land's controller equal to the number of land cards in that player's graveyard.")
        .id();
    let island = printed(&mut scenario, P1, "Island", Zone::Battlefield);
    printed(&mut scenario, P0, "Forest", Zone::Battlefield);
    printed(&mut scenario, P0, "Forest", Zone::Graveyard);
    printed(&mut scenario, P1, "Forest", Zone::Graveyard);
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Graveyard);
    let mut runner = scenario.build();

    start_cast(&mut runner, spell);
    select_spell_targets(&mut runner, &[TargetRef::Object(island)]);
    finish(&mut runner);
    assert!(runner.state().players[1]
        .graveyard
        .iter()
        .any(|id| { runner.state().objects[id].name == "Island" }));
    assert_eq!(runner.state().players[0].life, 20);
    assert_eq!(runner.state().players[1].life, 18);
}

// CR 404.1 + CR 714.2b: Chapter III counts each opponent’s own creature cards.
#[test]
fn one_ring_chapter_three_counts_each_opponents_own_graveyard() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::Upkeep);
    scenario.add_card_to_library_top(P0, "Forest");
    let saga = scenario.add_creature(P0, "One Ring to Rule Them All", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text("(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI — The Ring tempts you, then each player mills cards equal to your Ring-bearer's power.\nII — Destroy all nonlegendary creatures.\nIII — Each opponent loses 1 life for each creature card in that player's graveyard.")
        .id();
    scenario.with_counter(saga, CounterType::Lore, 2);
    let other_opponent = PlayerId(2);
    for (player, creatures) in [(P0, 1), (P1, 2), (other_opponent, 3)] {
        for _ in 0..creatures {
            printed(&mut scenario, player, "Grizzly Bears", Zone::Graveyard);
        }
        printed(&mut scenario, player, "Forest", Zone::Graveyard);
    }
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, saga);
    finish(&mut runner);
    assert_eq!(runner.state().players[0].life, 20);
    assert_eq!(runner.state().players[1].life, 18);
    assert_eq!(runner.state().players[2].life, 17);
    assert!(!runner.state().battlefield.contains(&saga));
}

// CR 508.5 + CR 115.10a: The defender supplies the graveyard and needs no target.
#[test]
fn guiltfeeder_counts_the_defending_players_graveyard_without_targeting() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P1, mana(&[ManaType::Blue]));
    let draw = printed(&mut scenario, P1, "Island", Zone::Library);
    let opt = printed(&mut scenario, P1, "Opt", Zone::Hand);
    let attacker = scenario.add_creature(P0, "Guiltfeeder", 0, 4)
        .from_oracle_text("Fear (This creature can't be blocked except by artifact creatures and/or black creatures.)\nWhenever this creature attacks and isn't blocked, defending player loses 1 life for each card in their graveyard.")
        .id();
    let mut runner = scenario.build();

    runner.pass_holding_team().expect("give P1 priority");
    start_cast(&mut runner, opt);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ScryChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![draw] })
        .expect("keep the card on top");
    finish(&mut runner);
    assert!(runner.state().players[1].hand.contains(&draw));
    assert_eq!(runner.state().players[1].graveyard.len(), 1);
    assert_eq!(runner.state().players[1].graveyard[0], opt);
    assert!(runner.state().players[0].graveyard.is_empty());

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("attack P1 with Guiltfeeder");
    for _ in 0..8 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("advance combat");
            }
            WaitingFor::DeclareBlockers { player: P1, .. } => {
                runner
                    .declare_blockers(&[])
                    .expect("leave Guiltfeeder unblocked");
            }
            ref prompt => panic!("unexpected combat prompt: {prompt:?}"),
        }
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, attacker);
    assert!(runner.state().stack[0]
        .ability()
        .expect("unblocked trigger")
        .targets
        .is_empty());
    finish(&mut runner);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(runner.life(P1), 19);
}

#[test]
fn ravenloft_adventurer_counts_the_defending_players_exiled_hit_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mut pool = vec![ManaType::Colorless; 16];
    pool.extend([ManaType::Black; 3]);
    scenario.with_mana_pool(P0, mana(&pool));

    printed(
        &mut scenario,
        P0,
        "Mari, the Killing Quill",
        Zone::Battlefield,
    );
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let murder = printed(&mut scenario, P0, "Murder", Zone::Hand);
    printed(&mut scenario, P0, "Swamp", Zone::Library);
    printed(&mut scenario, P0, "Swamp", Zone::Library);
    let maps = [(); 4].map(|()| printed(&mut scenario, P0, "Dungeon Map", Zone::Battlefield));

    let greaves = printed(&mut scenario, P0, "Lightning Greaves", Zone::Battlefield);
    let attacker = printed(&mut scenario, P0, "Ravenloft Adventurer", Zone::Hand);
    let mut runner = scenario.build();

    runner.cast(murder).target_objects(&[bears]).resolve();
    finish(&mut runner);
    let hit = parse_counter_type("hit");
    let hit_cards = runner
        .state()
        .exile
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| {
            object
                .counters(Reader::Outside)
                .get(&hit)
                .is_some_and(|&count| count > 0)
        })
        .collect::<Vec<_>>();
    assert_eq!(hit_cards.len(), 1);
    assert_eq!(hit_cards[0].owner, P1);
    assert_eq!(hit_cards[0].name, "Grizzly Bears");

    let dungeon = DungeonId::LostMineOfPhandelver;
    runner.activate(maps[0], 1).resolve();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ChooseDungeon { player: P0, options }
            if options.iter().any(|option| option.dungeon == dungeon)
    ));
    runner.act(GameAction::ChooseDungeon { dungeon }).unwrap();
    runner.advance_until_stack_empty();
    let WaitingFor::ScryChoice { player: P0, cards } = &runner.state().waiting_for else {
        panic!("expected P0's Cave Entrance scry prompt");
    };
    runner
        .act(GameAction::SelectCards {
            cards: cards.clone(),
        })
        .unwrap();
    finish(&mut runner);

    for (map, room_index) in [(maps[1], 1), (maps[2], 4)] {
        runner.activate(map, 1).resolve();
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::ChooseDungeonRoom { player: P0, dungeon: DungeonId::LostMineOfPhandelver, options, .. }
                if options.iter().any(|option| option.index == room_index)
        ));
        runner
            .act(GameAction::ChooseDungeonRoom { room_index })
            .unwrap();
        finish(&mut runner);
    }

    runner.activate(maps[3], 1).resolve();
    finish(&mut runner);
    // CR 309.6 + CR 309.7: The dungeon completes when it is removed from the
    // game, after its final room is reached and no room ability from it
    // remains on the stack.
    assert!(runner.state().dungeon_progress[&P0]
        .completed
        .contains(&dungeon));

    runner.cast(attacker).search_first_legal().resolve();
    finish(&mut runner);
    runner
        .activate(greaves, 0)
        .target_objects(&[attacker])
        .resolve();
    finish(&mut runner);

    let attacker_life = runner.life(P0);
    let defender_life = runner.life(P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("attack P1 with Ravenloft Adventurer");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, attacker);
    finish(&mut runner);

    // CR 508.5 + CR 608.2h: Count the defender's exiled hit cards at resolution.
    assert_eq!(runner.life(P1), defender_life - 1);
    assert_eq!(runner.life(P0), attacker_life);
}

//! CR 603.4 + CR 607.2a (#12435): "Whenever ... , if it shares a <quality> with
//! <reference>" is an intervening-if on the triggering event's object, and "the
//! exiled card" is the card exiled by this permanent's own enters trigger.
//!
//! Every Cemetery row exiles through the real enters trigger.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const PROTECTOR: &str = "Flash\nWhen this creature enters, exile a card from a graveyard.\nWhenever you play a land or cast a spell, if it shares a card type with the exiled card, create a 1/1 white Human creature token.";
const GATEKEEPER: &str = "First strike\nWhen this creature enters, exile a card from a graveyard.\nWhenever a player plays a land or casts a spell, if it shares a card type with the exiled card, this creature deals 2 damage to that player.";
const PLANE_MERGE_ELF: &str = "Landship — At the beginning of your upkeep, you may look at the top card of your library. If it's a land, you may reveal it. If you do, create a 1/1 green Elf Warrior creature token.\nKinfall — Whenever a creature enters the battlefield under your control, if it shares a creature type with Plane-Merge Elf, creatures you control get +1/+1 until end of turn.";
const PULL_FROM_ETERNITY: &str = "Put target face-up exiled card into its owner's graveyard.";
const MURDER: &str = "Destroy target creature.";
const PANHARMONICON: &str = "If an artifact or creature entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn protector_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Cemetery Protector", 3, 4)
        .from_oracle_text_with_keywords(&["Flash"], PROTECTOR)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn creature_in_hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, 1, 1)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn instant_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand(player, "Plain Instant", true)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

fn pull_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Pull from Eternity", true, PULL_FROM_ETERNITY)
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

/// Cast `source` and let its real enters trigger exile `exile`.
fn cast_and_exile(runner: &mut GameRunner, source: ObjectId, exile: &[ObjectId]) {
    runner.cast(source).effect_zone(exile).resolve();
    assert_eq!(runner.state().objects[&source].zone, Zone::Battlefield);
    for card in exile {
        assert_eq!(runner.state().objects[card].zone, Zone::Exile);
    }
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land is playable");
}

fn triggers_on_stack(state: &engine::types::game_state::GameState, source: ObjectId) -> usize {
    state
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

/// Cast `spell`, report how many triggers from `source` went on the stack with
/// it, then resolve everything.
fn cast_counting(runner: &mut GameRunner, spell: ObjectId, source: ObjectId) -> usize {
    let commit = runner.cast(spell).commit();
    let count = triggers_on_stack(commit.state(), source);
    commit.resolve();
    count
}

fn human_tokens(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter(|id| {
            let obj = &state.objects[*id];
            obj.is_token && obj.card_types.subtypes.iter().any(|s| s == "Human")
        })
        .count()
}

/// R1 (the reported bug) and R6's control: a land play that shares a type.
#[test]
fn land_play_sharing_the_exiled_type_makes_one_token() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), protector), 1);
    runner.advance_until_stack_empty();
    assert_eq!(human_tokens(&runner), 1);
}

/// R2: the spell half.
#[test]
fn creature_spell_sharing_the_exiled_type_makes_one_token() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario
        .add_creature_to_graveyard(P0, "Exiled Creature", 1, 1)
        .id();
    let spell = creature_in_hand(&mut scenario, "Creature Spell");
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    assert_eq!(cast_counting(&mut runner, spell, protector), 1);
    assert_eq!(human_tokens(&runner), 1);
}

/// R3: CR 603.4, a false condition at the event puts nothing on the stack.
#[test]
fn unshared_spell_does_not_trigger() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let instant = instant_in_hand(&mut scenario, P0);
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    assert_eq!(cast_counting(&mut runner, instant, protector), 0);
    assert_eq!(human_tokens(&runner), 0);
    play_land(&mut runner, land);
    runner.advance_until_stack_empty();
    assert_eq!(human_tokens(&runner), 1);
}

/// R4: CR 205.2b, any overlap of several card types, and only one token.
#[test]
fn any_one_of_several_types_makes_exactly_one_token() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario
        .add_creature_to_graveyard(P0, "Exiled Artifact Creature", 1, 1)
        .as_artifact_creature()
        .id();
    let artifact = scenario
        .add_creature_to_hand(P0, "Artifact Spell", 0, 0)
        .as_artifact()
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let creature = creature_in_hand(&mut scenario, "Creature Spell");
    let both = scenario
        .add_creature_to_hand(P0, "Artifact Creature Spell", 1, 1)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let instant = instant_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    for (spell, expected_total) in [(artifact, 1), (creature, 2), (both, 3), (instant, 3)] {
        runner.cast(spell).resolve();
        assert_eq!(human_tokens(&runner), expected_total);
    }
}

/// R5: nothing was exiled, so there is nothing to share a type with.
#[test]
fn nothing_exiled_does_not_trigger() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[]);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), protector), 0);
}

/// R6: CR 607.2a, a card that left exile is no longer "the exiled card".
#[test]
fn card_that_left_exile_before_the_event_is_not_read() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let pull = pull_in_hand(&mut scenario);
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    runner.cast(pull).target_object(exiled).resolve();
    assert_eq!(runner.state().objects[&exiled].zone, Zone::Graveyard);
    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), protector), 0);
}

/// R7: CR 603.4, the condition is checked again on resolution.
#[test]
fn card_leaving_exile_in_response_stops_the_token() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let pull = pull_in_hand(&mut scenario);
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), protector), 1);
    runner.cast(pull).target_object(exiled).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&exiled].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
    assert_eq!(human_tokens(&runner), 0);
}

/// R8: each Protector reads only the card it exiled.
#[test]
fn each_protector_reads_its_own_exiled_card() {
    let mut scenario = scenario();
    let first = protector_in_hand(&mut scenario);
    let second = protector_in_hand(&mut scenario);
    let exiled_land = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let exiled_instant = scenario
        .add_spell_to_graveyard(P0, "Exiled Instant", true)
        .id();
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let instant = instant_in_hand(&mut scenario, P0);
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, first, &[exiled_land]);
    cast_and_exile(&mut runner, second, &[exiled_instant]);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), first), 1);
    assert_eq!(triggers_on_stack(runner.state(), second), 0);
    runner.advance_until_stack_empty();
    assert_eq!(human_tokens(&runner), 1);

    let commit = runner.cast(instant).commit();
    assert_eq!(triggers_on_stack(commit.state(), first), 0);
    assert_eq!(triggers_on_stack(commit.state(), second), 1);
    commit.resolve();
    assert_eq!(human_tokens(&runner), 2);
}

/// R9: CR 607.3, with several exiled cards any of them can share the type.
#[test]
fn every_exiled_card_is_read() {
    let mut scenario = scenario();
    scenario.add_artifact_from_oracle(P0, "Panharmonicon", PANHARMONICON);
    let protector = protector_in_hand(&mut scenario);
    let exiled_land = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let exiled_instant = scenario
        .add_spell_to_graveyard(P0, "Exiled Instant", true)
        .id();
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let instant = instant_in_hand(&mut scenario, P0);
    let creature = creature_in_hand(&mut scenario, "Creature Spell");
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled_land, exiled_instant]);

    play_land(&mut runner, land);
    runner.advance_until_stack_empty();
    assert_eq!(human_tokens(&runner), 1);
    runner.cast(instant).resolve();
    assert_eq!(human_tokens(&runner), 2);
    assert_eq!(cast_counting(&mut runner, creature, protector), 0);
    assert_eq!(human_tokens(&runner), 2);
}

/// R10: the trigger still resolves after its source has left the battlefield.
#[test]
fn source_leaving_before_resolution_still_makes_the_token() {
    let mut scenario = scenario();
    let protector = protector_in_hand(&mut scenario);
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let land = scenario.add_land_to_hand(P0, "Played Land").id();
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, protector, &[exiled]);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), protector), 1);
    runner.cast(murder).target_object(protector).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&protector].zone, Zone::Graveyard);
    assert_eq!(human_tokens(&runner), 1);
}

/// R11: Cemetery Gatekeeper reads any player's land play or spell.
#[test]
fn gatekeeper_damages_the_opponent_who_shares_the_type() {
    let mut scenario = scenario();
    let gatekeeper = scenario
        .add_creature_to_hand(P0, "Cemetery Gatekeeper", 2, 1)
        .from_oracle_text_with_keywords(&["First strike"], GATEKEEPER)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let exiled = scenario.add_land_to_graveyard(P0, "Exiled Land").id();
    let land = scenario.add_land_to_hand(P1, "Opposing Land").id();
    let instant = instant_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    cast_and_exile(&mut runner, gatekeeper, &[exiled]);
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let own_life = runner.life(P0);
    let opposing_life = runner.life(P1);

    play_land(&mut runner, land);
    assert_eq!(triggers_on_stack(runner.state(), gatekeeper), 1);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P1), opposing_life - 2);
    assert_eq!(runner.life(P0), own_life);

    assert_eq!(cast_counting(&mut runner, instant, gatekeeper), 0);
    assert_eq!(runner.life(P1), opposing_life - 2);
    assert_eq!(runner.life(P0), own_life);
}

/// R12: Plane-Merge Elf reads the entering creature's types against its own.
#[test]
fn plane_merge_elf_pumps_only_for_a_shared_creature_type() {
    for (subtype, expected_power) in [("Elf", 4), ("Goblin", 3)] {
        let mut scenario = scenario();
        let elf = scenario
            .add_creature(P0, "Plane-Merge Elf", 3, 3)
            .with_subtypes(vec!["Elf", "Warrior"])
            .from_oracle_text(PLANE_MERGE_ELF)
            .id();
        let entering = scenario
            .add_creature_to_hand(P0, "Entering Creature", 1, 1)
            .with_subtypes(vec![subtype])
            .with_mana_cost(ManaCost::generic(0))
            .id();
        let mut runner = scenario.build();
        runner.state_mut().all_creature_types =
            ["Elf", "Goblin", "Warrior"].map(String::from).to_vec();

        runner.cast(entering).resolve();
        assert_eq!(runner.state().objects[&entering].zone, Zone::Battlefield);
        assert_eq!(
            runner.state().objects[&elf].power(Reader::Outside),
            Some(expected_power),
            "entering {subtype}"
        );
    }
}

//! Necromancy, cast from hand through the real pipeline: the ETB reanimation
//! (CR 201.5a names Necromancy inside the granted enchant restriction), the
//! leaves-the-battlefield sacrifice, and the CR 514.3a cleanup-step sacrifice
//! owed only to a cast made through the card's own "as though it had flash".

use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// Verbatim Oracle text.
const NECROMANCY: &str = "You may cast this spell as though it had flash. If you cast it any time a sorcery couldn't have been cast, the controller of the permanent it becomes sacrifices it at the beginning of the next cleanup step.\nWhen this enchantment enters, if it's on the battlefield, it becomes an Aura with \"enchant creature put onto the battlefield with Necromancy.\" Put target creature card from a graveyard onto the battlefield under your control and attach this enchantment to it. When this enchantment leaves the battlefield, that creature's controller sacrifices it.";
const SOAR: &str = "You may cast this spell as though it had flash. If you cast it any time a sorcery couldn't have been cast, the controller of the permanent it becomes sacrifices it at the beginning of the next cleanup step.\nEnchant creature\nEnchanted creature gets +0/+1 and has flying.";
const ORRERY: &str = "You may cast spells as though they had flash.";
const CAGE: &str = "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.";
const GLINT_HORN_BUCCANEER: &str = "Haste\nWhenever you discard a card, this creature deals 1 damage to each opponent.\n{1}{R}, Discard a card: Draw a card. Activate only if this creature is attacking.";
const WHITE_KNIGHT: &str = "First strike\nProtection from black";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const DONATE: &str = "Target player gains control of target permanent you control.";

fn generic_and(color: ManaCostShard, generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: vec![color],
        generic,
    }
}

fn scenario_at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["A", "B", "C", "D", "E", "F"]);
        for color in [ManaColor::Black, ManaColor::Blue, ManaColor::White] {
            for _ in 0..3 {
                scenario.add_basic_land(player, color);
            }
        }
    }
    scenario
}

fn add_necromancy(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_to_hand_from_oracle(P0, "Necromancy", NECROMANCY)
        .with_mana_cost(generic_and(ManaCostShard::Black, 2))
        .with_color(vec![ManaColor::Black])
        .id()
}

fn add_instant(
    scenario: &mut GameScenario,
    name: &str,
    text: &str,
    color: ManaCostShard,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(generic_and(color, 0))
        .id()
}

fn bears(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn attached(runner: &GameRunner, aura: ObjectId, host: ObjectId) -> bool {
    zone(runner, aura) == Zone::Battlefield
        && zone(runner, host) == Zone::Battlefield
        && runner.state().objects[&aura].attached_to == Some(AttachTarget::Object(host))
}

fn is_aura(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .any(|s| s == "Aura")
}

/// Cast `spell` and resolve it and everything it triggers.
fn cast(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    runner.cast(spell).target_objects(targets).resolve();
    runner.advance_until_stack_empty();
}

/// Pass until the turn changes.
fn finish_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..60 {
        runner.advance_until_stack_empty();
        if runner.state().turn_number != turn {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: Vec::new(),
                        bands: Vec::new(),
                    })
                    .expect("declare no attackers");
            }
            _ => {
                runner.pass_holding_team().expect("pass priority");
            }
        }
    }
    panic!("turn did not end: {:?}", runner.state().waiting_for);
}

#[test]
fn necromancy_reanimates_and_a_sorcery_timed_cast_stays() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, necro, &[]);

    assert!(attached(&runner, necro, creature));
    assert!(is_aura(&runner, necro));
    assert_eq!(runner.state().objects[&creature].controller, P0);

    finish_turn(&mut runner);
    finish_turn(&mut runner);
    assert!(attached(&runner, necro, creature));
}

#[test]
fn necromancy_with_no_creature_card_stays_a_plain_enchantment() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, necro, &[]);

    assert!(
        runner.state().objects[&necro]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| matches!(
                entry
                    .definition
                    .execute
                    .as_deref()
                    .map(|a| a.effect.as_ref()),
                Some(Effect::ChangeZone { .. })
            )),
        "reach-guard: the ETB reanimation trigger exists"
    );
    assert_eq!(zone(&runner, necro), Zone::Battlefield);
    assert!(!is_aura(&runner, necro));
}

#[test]
fn necromancy_etb_fizzles_when_its_target_leaves_the_graveyard() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(necro).commit();
    runner.pass_holding_team().expect("pass priority");
    runner.pass_holding_team().expect("pass priority");
    assert_eq!(zone(&runner, necro), Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1, "ETB trigger on the stack");
    move_to_zone(runner.state_mut(), creature, Zone::Exile, &mut Vec::new());
    runner.advance_until_stack_empty();

    assert_eq!(zone(&runner, creature), Zone::Exile);
    assert_eq!(zone(&runner, necro), Zone::Battlefield);
    assert!(!is_aura(&runner, necro));
}

#[test]
fn destroying_necromancy_sacrifices_the_creature_then_a_recast_starts_over() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let bounce = add_instant(&mut scenario, "Boomerang", BOOMERANG, ManaCostShard::Blue);
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();
    cast(&mut runner, necro, &[]);
    assert!(attached(&runner, necro, creature));

    cast(&mut runner, bounce, &[necro]);

    assert_eq!(zone(&runner, necro), Zone::Hand);
    assert!(!is_aura(&runner, necro));
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&creature));

    finish_turn(&mut runner);
    finish_turn(&mut runner);
    runner.advance_to_phase(Phase::PreCombatMain);
    cast(&mut runner, necro, &[]);
    assert!(attached(&runner, necro, creature));
}

#[test]
fn the_creatures_new_controller_sacrifices_it() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let donate = add_instant(&mut scenario, "Donate", DONATE, ManaCostShard::Blue);
    let destroy = add_instant(
        &mut scenario,
        "Disenchant",
        DISENCHANT,
        ManaCostShard::White,
    );
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();
    cast(&mut runner, necro, &[]);
    runner
        .cast(donate)
        .target_player(P1)
        .target_object(creature)
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&creature].controller, P1);

    cast(&mut runner, destroy, &[necro]);

    assert_eq!(zone(&runner, necro), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
}

#[test]
fn a_blinked_creature_survives_necromancy_leaving() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let blink = add_instant(
        &mut scenario,
        "Cloudshift",
        CLOUDSHIFT,
        ManaCostShard::White,
    );
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();
    cast(&mut runner, necro, &[]);
    assert!(attached(&runner, necro, creature));

    cast(&mut runner, blink, &[creature]);

    assert_eq!(zone(&runner, necro), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Battlefield);
}

#[test]
fn protection_from_black_sends_necromancy_and_the_creature_to_the_graveyard() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    let creature = scenario
        .add_creature_to_graveyard(P1, "White Knight", 2, 2)
        .from_oracle_text_with_keywords(&["First strike", "Protection"], WHITE_KNIGHT)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(necro).resolve();
    let mut events = outcome.events().to_vec();
    for _ in 0..10 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(runner.pass_holding_team().expect("pass priority"));
    }

    assert!(
        events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == creature)),
        "reach-guard: the creature entered"
    );
    assert_eq!(zone(&runner, necro), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
}

#[test]
fn grafdiggers_cage_leaves_necromancy_in_the_graveyard() {
    let mut scenario = scenario_at(Phase::PreCombatMain);
    let necro = add_necromancy(&mut scenario);
    scenario.add_artifact_from_oracle(P1, "Grafdigger's Cage", CAGE);
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, necro, &[]);

    assert_eq!(zone(&runner, creature), Zone::Graveyard);
    assert_eq!(zone(&runner, necro), Zone::Graveyard);
}

#[test]
fn an_instant_speed_cast_is_sacrificed_at_that_turns_cleanup() {
    let mut scenario = scenario_at(Phase::End);
    let necro = add_necromancy(&mut scenario);
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, necro, &[]);
    assert!(attached(&runner, necro, creature));
    finish_turn(&mut runner);

    assert_eq!(zone(&runner, necro), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
}

/// CR 514.3a: cast while a cleanup step holds priority, it is sacrificed in the
/// additional cleanup step that follows.
#[test]
fn a_cleanup_step_cast_is_sacrificed_in_the_repeated_cleanup() {
    let mut scenario = scenario_at(Phase::End);
    let necro = add_necromancy(&mut scenario);
    scenario
        .add_creature(P0, "Glint-Horn Buccaneer", 2, 4)
        .from_oracle_text_with_keywords(&["Haste"], GLINT_HORN_BUCCANEER);
    let filler: Vec<ObjectId> = (0..7)
        .map(|i| scenario.add_card_to_hand(P0, &format!("Filler {i}")))
        .collect();
    let creature = bears(&mut scenario);
    let mut runner = scenario.build();
    for _ in 0..10 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardToHandSize { .. }
        ) {
            break;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![filler[0]],
        })
        .expect("discard to hand size");
    let turn = runner.state().turn_number;
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(runner.state().stack.len(), 1, "discard trigger in cleanup");

    cast(&mut runner, necro, &[]);

    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert!(attached(&runner, necro, creature));

    finish_turn(&mut runner);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(zone(&runner, necro), Zone::Graveyard);
    assert_eq!(zone(&runner, creature), Zone::Graveyard);
}

/// Ruling: the sacrifice applies only to a cast made through the card's own
/// permission, not one another effect allowed.
#[test]
fn a_cast_another_effect_allowed_is_not_sacrificed() {
    for orrery in [true, false] {
        let mut scenario = scenario_at(Phase::End);
        let necro = add_necromancy(&mut scenario);
        if orrery {
            scenario.add_artifact_from_oracle(P0, "Vedalken Orrery", ORRERY);
        }
        let creature = bears(&mut scenario);
        let mut runner = scenario.build();

        cast(&mut runner, necro, &[]);
        assert!(attached(&runner, necro, creature));
        finish_turn(&mut runner);

        assert_eq!(
            attached(&runner, necro, creature),
            orrery,
            "orrery: {orrery}"
        );
    }
}

#[test]
fn soar_is_sacrificed_only_when_cast_through_its_own_permission() {
    for orrery in [true, false] {
        let mut scenario = scenario_at(Phase::End);
        let soar = scenario
            .add_spell_to_hand(P0, "Soar", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["Enchant"], SOAR)
            .with_mana_cost(generic_and(ManaCostShard::Blue, 1))
            .id();
        if orrery {
            scenario.add_artifact_from_oracle(P0, "Vedalken Orrery", ORRERY);
        }
        let creature = scenario.add_vanilla(P0, 2, 2);
        let mut runner = scenario.build();

        cast(&mut runner, soar, &[creature]);
        assert!(attached(&runner, soar, creature));
        finish_turn(&mut runner);

        assert_eq!(
            attached(&runner, soar, creature),
            orrery,
            "orrery: {orrery}"
        );
        assert_eq!(zone(&runner, creature), Zone::Battlefield);
    }
}

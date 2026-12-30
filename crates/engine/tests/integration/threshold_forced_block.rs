//! "Threshold — As long as there are seven or more cards in your graveyard, all creatures able to
//! block enchanted creature / this creature do so." (Seton's Desire, Stone-Tongue Basilisk)
//!
//! CR 509.1c: a block declaration must obey as many requirements as it can. CR 611.3a: the static
//! ability applies only while its condition holds. CR 109.5: "your" graveyard is the graveyard of
//! the player who controls the permanent with the ability, whoever controls the enchanted creature.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SETONS_DESIRE: &str = "Enchant creature\nEnchanted creature gets +2/+2.\n\
     Threshold — As long as there are seven or more cards in your graveyard, all creatures able to block enchanted creature do so.";
const STONE_TONGUE_BASILISK: &str = "Whenever this creature deals combat damage to a creature, destroy that creature at end of combat.\n\
     Threshold — As long as there are seven or more cards in your graveyard, all creatures able to block this creature do so.";

fn fill_graveyard(scenario: &mut GameScenario, player: PlayerId, cards: usize) {
    for _ in 0..cards {
        scenario.add_land_to_graveyard(player, "Forest");
    }
}

fn libraries(scenario: &mut GameScenario) {
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_card_to_library_top(player, "Forest");
        }
    }
}

/// Attacks with `attacker` on `player`'s turn and stops at the declaration of blockers.
fn attack(runner: &mut GameRunner, player: PlayerId, attacker: ObjectId) {
    let defender = if player == P0 { P1 } else { P0 };
    for _ in 0..200 {
        match runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => return,
            WaitingFor::DeclareAttackers { player: active, .. } => {
                let attacks = [(attacker, AttackTarget::Player(defender))];
                let attacks: &[_] = if active == player { &attacks } else { &[] };
                runner.declare_attackers(attacks).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("never reached the declaration of blockers");
}

/// Both blockers must block: neither none nor one of them is a legal declaration.
fn assert_both_must_block(runner: &mut GameRunner, attacker: ObjectId, blockers: [ObjectId; 2]) {
    assert!(runner.declare_blockers(&[]).is_err());
    assert!(runner.declare_blockers(&[(blockers[0], attacker)]).is_err());
    runner
        .declare_blockers(&blockers.map(|blocker| (blocker, attacker)))
        .expect("every creature able to block does");
}

/// P0 attacks with Stone-Tongue Basilisk into two creatures.
fn basilisk(graveyard: usize) -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    libraries(&mut scenario);
    fill_graveyard(&mut scenario, P0, graveyard);
    let attacker = scenario
        .add_creature_from_oracle(P0, "Stone-Tongue Basilisk", 4, 5, STONE_TONGUE_BASILISK)
        .id();
    let blockers = [(); 2].map(|()| scenario.add_creature(P1, "Grizzly Bears", 2, 2).id());
    (scenario.build(), attacker, blockers)
}

#[test]
fn stone_tongue_basilisk_forces_blocks_at_seven_cards() {
    let (mut runner, attacker, blockers) = basilisk(7);
    attack(&mut runner, P0, attacker);
    assert_both_must_block(&mut runner, attacker, blockers);
}

#[test]
fn stone_tongue_basilisk_forces_nothing_at_six_cards() {
    let (mut runner, attacker, _) = basilisk(6);
    attack(&mut runner, P0, attacker);
    runner.declare_blockers(&[]).expect("no one has to block");
}

#[test]
fn stone_tongue_basilisk_stops_forcing_blocks_when_the_seventh_card_leaves() {
    let (mut runner, attacker, _) = basilisk(7);
    attack(&mut runner, P0, attacker);
    assert!(runner.declare_blockers(&[]).is_err());
    let card = runner.state().players[0].graveyard[0];
    move_to_zone(runner.state_mut(), card, Zone::Exile, &mut Vec::new());
    runner.declare_blockers(&[]).expect("no one has to block");
}

/// P0 casts Seton's Desire on a creature `attacking` controls, then that player attacks with it.
fn setons_desire(
    attacking: PlayerId,
    graveyards: [usize; 2],
) -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let defending = if attacking == P0 { P1 } else { P0 };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    libraries(&mut scenario);
    fill_graveyard(&mut scenario, P0, graveyards[0]);
    fill_graveyard(&mut scenario, P1, graveyards[1]);
    let attacker = scenario.add_creature(attacking, "Grizzly Bears", 2, 2).id();
    let blockers = [(); 2].map(|()| scenario.add_creature(defending, "Runeclaw Bear", 2, 2).id());
    let desire = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Seton's Desire", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], SETONS_DESIRE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
        .id();
    let green = ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![green; 3]);
    let mut runner = scenario.build();
    runner.cast(desire).target_object(attacker).resolve();
    assert_eq!(
        runner.state().objects[&attacker].power(Reader::Outside),
        Some(4)
    );
    attack(&mut runner, attacking, attacker);
    (runner, attacker, blockers)
}

#[test]
fn setons_desire_forces_blocks_at_seven_cards() {
    let (mut runner, attacker, blockers) = setons_desire(P0, [7, 0]);
    assert_both_must_block(&mut runner, attacker, blockers);
}

#[test]
fn setons_desire_forces_nothing_at_six_cards() {
    let (mut runner, _, _) = setons_desire(P0, [6, 0]);
    runner.declare_blockers(&[]).expect("no one has to block");
}

/// The Aura's controller counts their own graveyard even when an opponent's creature wears it.
#[test]
fn setons_desire_on_an_opponents_creature_reads_its_own_controllers_graveyard() {
    let (mut runner, attacker, blockers) = setons_desire(P1, [7, 0]);
    assert_both_must_block(&mut runner, attacker, blockers);

    let (mut runner, _, _) = setons_desire(P1, [0, 7]);
    runner.declare_blockers(&[]).expect("no one has to block");
}

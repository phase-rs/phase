//! CR 608.2c + CR 615.12: "The damage can't be prevented." names the damage its own spell deals.
//!
//! The rider modifies the damage printed before it (CR 608.2c), so that damage passes through an
//! existing prevention shield; and "Existing damage prevention shields won't be reduced by damage
//! that can't be prevented" (CR 615.12), so the shield still prevents the next damage from a
//! different source. Covered for both recipient kinds: a player (Flames of the Blood Hand) and a
//! creature (Pinpoint Avalanche).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

const FLAMES: &str = "Flames of the Blood Hand deals 4 damage to target player or planeswalker. The damage can't be prevented. If that player or that planeswalker's controller would gain life this turn, that player gains no life instead.";
const PINPOINT_AVALANCHE: &str =
    "Pinpoint Avalanche deals 4 damage to target creature. The damage can't be prevented.";
const MENDING_HANDS: &str =
    "Prevent the next 4 damage that would be dealt to any target this turn.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";

fn instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id()
}

#[track_caller]
fn assert_at_rest(waiting_for: &WaitingFor) {
    assert!(
        matches!(waiting_for, WaitingFor::Priority { .. }),
        "got {waiting_for:?}"
    );
}

#[test]
fn flames_deals_four_through_a_shield_that_still_prevents_the_next_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hands = instant(&mut scenario, "Mending Hands", MENDING_HANDS);
    let flames = instant(&mut scenario, "Flames of the Blood Hand", FLAMES);
    let bolt = instant(&mut scenario, "Lightning Bolt", BOLT);
    let mut runner = scenario.build();

    let shielded = runner.cast(hands).target_player(P1).resolve();
    shielded.assert_life_delta(P1, 0);
    assert_at_rest(shielded.final_waiting_for());

    let flamed = runner.cast(flames).target_player(P1).resolve();
    flamed.assert_life_delta(P1, -4);
    assert_at_rest(flamed.final_waiting_for());
    assert!(runner.state().stack.is_empty());

    // The shield was not reduced, so it prevents all 3 of Lightning Bolt's damage.
    let bolted = runner.cast(bolt).target_player(P1).resolve();
    bolted.assert_life_delta(P1, 0);
    assert_at_rest(bolted.final_waiting_for());
    assert_eq!(runner.state().players[P1.0 as usize].life, 16);
}

#[test]
fn pinpoint_avalanche_damages_a_shielded_creature_and_leaves_its_shield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario
        .add_creature_from_oracle(P1, "Wall of Stone", 0, 8, "Defender")
        .id();
    let hands = instant(&mut scenario, "Mending Hands", MENDING_HANDS);
    let avalanche = instant(&mut scenario, "Pinpoint Avalanche", PINPOINT_AVALANCHE);
    let bolt = instant(&mut scenario, "Lightning Bolt", BOLT);
    let mut runner = scenario.build();

    let shielded = runner.cast(hands).target_object(wall).resolve();
    assert_at_rest(shielded.final_waiting_for());
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        0
    );

    let avalanched = runner.cast(avalanche).target_object(wall).resolve();
    assert_at_rest(avalanched.final_waiting_for());
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        4
    );

    let bolted = runner.cast(bolt).target_object(wall).resolve();
    assert_at_rest(bolted.final_waiting_for());
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        4,
        "the retained shield prevents Lightning Bolt's 3 damage"
    );
}

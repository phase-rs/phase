//! Issue #9126: Goblin Sharpshooter's `{T}` ping under Ojer Axonil, Deepest Might.
//!
//! Ojer Axonil: "If a red source you control would deal an amount of noncombat
//! damage less than Ojer Axonil's power to an opponent, that source deals damage
//! equal to Ojer Axonil's power instead." (CR 614.1a + CR 120.3)
//!
//! Driven through the real activation pipeline with verbatim Oracle text.

use engine::game::scenario::GameScenario;
use engine::types::ability::AbilityCost;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

const GOBLIN_SHARPSHOOTER: &str = "This creature doesn't untap during your untap step.\n\
                                   Whenever a creature dies, untap this creature.\n\
                                   {T}: This creature deals 1 damage to any target.";
const OJER_AXONIL: &str = "Trample\n\
    If a red source you control would deal an amount of noncombat damage less than Ojer Axonil's power to an opponent, that source deals damage equal to Ojer Axonil's power instead.\n\
    When Ojer Axonil dies, return it to the battlefield tapped and transformed under its owner's control.";

fn ping_life_lost(with_ojer: bool) -> i32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sharpshooter = scenario
        .add_creature_from_oracle(P0, "Goblin Sharpshooter", 1, 1, GOBLIN_SHARPSHOOTER)
        .with_color(vec![ManaColor::Red])
        .id();
    if with_ojer {
        scenario
            .add_creature_from_oracle(P0, "Ojer Axonil, Deepest Might", 4, 4, OJER_AXONIL)
            .with_color(vec![ManaColor::Red]);
    }
    let mut runner = scenario.build();
    let before = runner.state().players[1].life;
    let index = runner.state().objects[&sharpshooter]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Tap)))
        .expect("Sharpshooter {T} ability");
    runner
        .activate(sharpshooter, index)
        .target_player(P1)
        .resolve();
    runner.advance_until_stack_empty();
    before - runner.state().players[1].life
}

#[test]
fn sharpshooter_ping_without_ojer_deals_one() {
    assert_eq!(ping_life_lost(false), 1);
}

#[test]
fn sharpshooter_ping_with_ojer_deals_ojer_power() {
    assert_eq!(ping_life_lost(true), 4);
}

/// CR 614.1a: Ojer Axonil only modifies damage "to an opponent" (a player), not
/// to a permanent, so a ping at an opponent's creature stays at 1 damage.
#[test]
fn sharpshooter_ping_at_creature_with_ojer_stays_one() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sharpshooter = scenario
        .add_creature_from_oracle(P0, "Goblin Sharpshooter", 1, 1, GOBLIN_SHARPSHOOTER)
        .with_color(vec![ManaColor::Red])
        .id();
    scenario
        .add_creature_from_oracle(P0, "Ojer Axonil, Deepest Might", 4, 4, OJER_AXONIL)
        .with_color(vec![ManaColor::Red]);
    let victim = scenario.add_creature(P1, "Victim", 1, 5).id();
    let mut runner = scenario.build();
    let index = runner.state().objects[&sharpshooter]
        .abilities
        .iter()
        .position(|a| matches!(a.cost, Some(AbilityCost::Tap)))
        .expect("Sharpshooter {T} ability");
    runner
        .activate(sharpshooter, index)
        .target_object(victim)
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&victim].damage_marked, 1);
}

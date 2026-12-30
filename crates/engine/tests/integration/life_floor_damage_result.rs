//! CR 120.4c — "damage that would reduce your life total to less than N reduces
//! it to N instead" (Worship, Ali from Cairo, Angel's Grace) replaces what the
//! damage does to the life total. The damage itself is dealt in full, and damage
//! from several sources at once cannot together pass the floor.

use engine::game::combat::AttackTarget;
use engine::game::effects::deal_damage::DivisionDamage;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::format::FormatConfig;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const WORSHIP: &str = "If you control a creature, damage that would reduce your life total to less than 1 reduces it to 1 instead.";
const ALI_FROM_CAIRO: &str =
    "Damage that would reduce your life total to less than 1 reduces it to 1 instead.";

/// Declare `attackers` against P1 and drive combat damage with no blocks.
fn attack_p1(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack is legal");
    runner.pass_both_players();
    runner.declare_blockers(&[]).expect("no blocks is legal");
    runner.combat_damage();
}

/// Two 3/3 attackers into a player at 3: each hit alone would leave less than 1,
/// and so would both together.
#[test]
fn worship_holds_against_two_simultaneous_attackers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_vanilla(P0, 3, 3);
    let second = scenario.add_vanilla(P0, 3, 3);
    scenario.add_enchantment_from_oracle(P1, "Worship", WORSHIP);
    scenario.add_vanilla(P1, 0, 1);
    scenario.with_life(P1, 3);
    let mut runner = scenario.build();

    attack_p1(&mut runner, &[first, second]);

    assert_eq!(runner.life(P1), 1);
    assert!(!runner.state().players[1].is_eliminated);
}

/// CR 702.15b: the damage is dealt in full, so lifelink gains all of it even
/// though the life total stops at the floor.
#[test]
fn life_floor_leaves_lifelink_the_full_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario
        .add_creature(P0, "Lifelinker", 5, 5)
        .with_keyword(Keyword::Lifelink)
        .id();
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P0, 20).with_life(P1, 3);
    let mut runner = scenario.build();

    attack_p1(&mut runner, &[attacker]);

    assert_eq!(runner.life(P1), 1);
    assert_eq!(runner.life(P0), 25);
}

/// CR 810.9a: a Two-Headed Giant team shares one life total, so a floor on one
/// teammate also covers damage dealt to the other.
#[test]
fn life_floor_covers_a_two_headed_giant_teammate() {
    const TEAMMATE: PlayerId = PlayerId(1);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P0, 2).with_life(TEAMMATE, 1);
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(TEAMMATE).resolve();

    assert_eq!(
        engine::game::players::team_life_total(runner.state(), P0),
        1
    );
}

/// The forecast that judges a divided or targeted hit reads the floor too, so a
/// floored player is not reported as killable.
#[test]
fn damage_forecast_reads_the_life_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_vanilla(P0, 1, 1);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P1, 3);
    let runner = scenario.build();

    let forecast = DivisionDamage::from_source(runner.state(), source)
        .try_forecast(&TargetRef::Player(P1), 5)
        .expect("a first probe is within budget");

    assert_eq!(forecast.life_loss, 2);
    assert!(!forecast.lethal_to_player);
}

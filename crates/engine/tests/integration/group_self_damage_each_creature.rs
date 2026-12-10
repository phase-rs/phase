//! "Each creature deals damage to itself equal to its power." (Solar Blaze,
//! Wave of Reckoning) used to resolve with no effect: the group subject's
//! "itself" was lowered to a declared-target recipient that no announcement
//! ever filled (issue #11567). It now lowers to `EachSourceDealsDamage` with
//! the per-source `EachDamageRecipient::Itself` recipient.
//!
//! CR 120.1: each creature is the source of its own damage.
//! CR 120.3: that damage is dealt to the creature itself.
//! CR 208.1: the amount is that creature's own power, read at resolution.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Wave of Reckoning / Solar Blaze, verbatim Oracle text.
const EACH_CREATURE_SELF_DAMAGE: &str = "Each creature deals damage to itself equal to its power.";

fn free_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: 0,
    }
}

/// CR 120.1 + CR 120.3 + CR 208.1: every creature on the battlefield, under
/// either player's control, is dealt damage equal to its own power; a
/// creature whose power is at least its toughness dies (CR 704.5g).
#[test]
fn wave_of_reckoning_damages_each_creature_by_its_own_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario.add_creature(P0, "Wall", 2, 4).id();
    let bear = scenario.add_creature(P1, "Bear", 3, 3).id();
    let pacifist = scenario.add_creature(P1, "Pacifist", 0, 2).id();
    let wave = scenario
        .add_spell_to_hand_from_oracle(P0, "Wave of Reckoning", true, EACH_CREATURE_SELF_DAMAGE)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = scenario.build();

    runner.cast(wave).resolve();

    assert_eq!(
        runner.state().objects[&wall].damage_marked,
        2,
        "the 2/4 deals 2 damage to itself and survives"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "the 3/3 deals lethal damage to itself"
    );
    assert_eq!(
        runner.state().objects[&pacifist].damage_marked,
        0,
        "a 0-power creature deals no damage"
    );
}

/// CR 120.1 + CR 702.15b: each creature is the source of its own damage, so
/// a lifelinking creature's controller gains life equal to the damage that
/// creature dealt to itself, and a creature without lifelink gains nothing
/// for its controller.
#[test]
fn self_damage_source_is_each_creature_lifelink() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let healer = scenario
        .add_creature(P1, "Healer", 2, 5)
        .with_keyword(Keyword::Lifelink)
        .id();
    let plain = scenario.add_creature(P0, "Plain", 1, 3).id();
    let blaze = scenario
        .add_spell_to_hand_from_oracle(P0, "Solar Blaze", true, EACH_CREATURE_SELF_DAMAGE)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let p1_before = runner.life(P1);

    runner.cast(blaze).resolve();

    assert_eq!(runner.state().objects[&healer].damage_marked, 2);
    assert_eq!(runner.state().objects[&plain].damage_marked, 1);
    assert_eq!(
        runner.life(P1),
        p1_before + 2,
        "the lifelink creature's controller gains the damage it dealt"
    );
    assert_eq!(runner.life(P0), p0_before, "no lifelink, no life gained");
}

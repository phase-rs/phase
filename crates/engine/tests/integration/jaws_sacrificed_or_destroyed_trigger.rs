//! Jaws, Relentless Predator (MTGJSON `AtomicCards.json`, verbatim):
//!
//! > Trample, haste
//! > Whenever Jaws deals combat damage to a player, create that many Blood
//! > tokens. (They're artifacts with "{1}, {T}, Discard a card, Sacrifice this
//! > token: Draw a card.")
//! > Whenever a noncreature artifact is sacrificed or destroyed, Jaws deals 1
//! > damage to each opponent.
//!
//! The third line names two trigger events (CR 603.1 + CR 603.2): a noncreature
//! artifact being sacrificed (CR 701.21a) and one being destroyed (CR 701.8a).
//! Sacrificing a permanent doesn't destroy it (CR 701.21a), so one event never
//! fires both. The parser used to keep only the sacrifice leg, so a destroyed
//! artifact dealt no damage.
//!
//! Every card is printed: Jaws, Shatter ("Destroy target artifact."), Mind
//! Stone (a noncreature artifact with a sacrifice cost), Ornithopter (an
//! artifact creature), Smuggler's Copter (a Vehicle), Grizzly Bears (its crew)
//! and Liquimetal Coating (makes a land an artifact). The tests use public
//! actions only (cast, activate and crew).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, Effect};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const JAWS: &str = "Trample, haste\nWhenever Jaws deals combat damage to a player, create that many Blood tokens. (They're artifacts with \"{1}, {T}, Discard a card, Sacrifice this token: Draw a card.\")\nWhenever a noncreature artifact is sacrificed or destroyed, Jaws deals 1 damage to each opponent.";
const SHATTER: &str = "Destroy target artifact.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const ORNITHOPTER: &str = "Flying";
const SMUGGLERS_COPTER: &str = "Flying\nWhenever this Vehicle attacks or blocks, you may draw a card. If you do, discard a card.\nCrew 1 (Tap any number of creatures you control with total power 1 or more: This Vehicle becomes an artifact creature until end of turn.)";
const LIQUIMETAL_COATING: &str =
    "{T}: Target permanent becomes an artifact in addition to its other types until end of turn.";

fn mana(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|unit| ManaUnit::new(*unit, ObjectId(0), false, vec![]))
        .collect()
}

/// P0's Jaws on the battlefield, Shatter in P0's hand and {1}{R} floating.
fn board() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(&[ManaType::Red, ManaType::Colorless]));
    let jaws = scenario
        .add_creature(P0, "Jaws, Relentless Predator", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Shark"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .from_oracle_text_with_keywords(&["Trample", "Haste"], JAWS)
        .id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    (scenario, jaws, shatter)
}

fn mind_stone(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Mind Stone", MIND_STONE)
        .with_mana_cost(ManaCost::generic(2))
        .id()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.life(player)
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// CR 701.8a + CR 603.2: Shatter destroys P0's own Mind Stone, a noncreature
/// artifact. The destroy leg triggers and Jaws deals 1 damage to each opponent
/// (P1); P0, its controller, takes none.
#[test]
fn destroying_a_noncreature_artifact_deals_one_damage_to_each_opponent() {
    let (mut scenario, _jaws, shatter) = board();
    let stone = mind_stone(&mut scenario, P0);
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(stone).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone destroyed"
    );
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
    assert_eq!(
        life(&runner, P0),
        20,
        "Jaws deals no damage to its controller"
    );
}

/// The subject is "a noncreature artifact", with no controller: an opponent's
/// destroyed Mind Stone triggers Jaws too.
#[test]
fn destroying_an_opponents_noncreature_artifact_also_triggers() {
    let (mut scenario, _jaws, shatter) = board();
    let stone = mind_stone(&mut scenario, P1);
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(stone).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone destroyed"
    );
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
}

/// CR 701.21a + CR 603.2c: sacrificing Mind Stone to its own ability triggers
/// the sacrifice leg once. A sacrifice is not a destruction, so the destroy leg
/// does not also fire: P1 loses exactly 1 life.
#[test]
fn sacrificing_a_noncreature_artifact_triggers_exactly_once() {
    let (mut scenario, _jaws, _shatter) = board();
    let stone = mind_stone(&mut scenario, P0);
    let mut runner = scenario.build();
    let draw_ability = runner.state().objects[&stone]
        .abilities
        .iter()
        .position(|ability| {
            matches!(ability.kind, AbilityKind::Activated)
                && matches!(*ability.effect, Effect::Draw { .. })
        })
        .expect("Mind Stone's sacrifice-to-draw ability");

    runner.activate(stone, draw_ability).resolve();

    assert_eq!(
        zone(&runner, stone),
        Zone::Graveyard,
        "Mind Stone sacrificed"
    );
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    assert_eq!(life(&runner, P1), 19, "exactly one Jaws trigger");
}

/// "noncreature": destroying Ornithopter, an artifact creature, triggers
/// neither leg. Reach guard: Ornithopter is in the graveyard.
#[test]
fn destroying_an_artifact_creature_does_not_trigger() {
    let (mut scenario, _jaws, shatter) = board();
    let thopter = scenario
        .add_creature(P1, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
        .id();
    let mut runner = scenario.build();

    runner.cast(shatter).target_object(thopter).resolve();

    assert_eq!(
        zone(&runner, thopter),
        Zone::Graveyard,
        "Ornithopter destroyed"
    );
    assert_eq!(
        life(&runner, P1),
        20,
        "no Jaws trigger for an artifact creature"
    );
}

fn is_creature(runner: &GameRunner, object: ObjectId) -> bool {
    runner.state().objects[&object]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

/// CR 701.8a + CR 603.6c + CR 603.10a: a destroy trigger looks back in time. A
/// crewed Smuggler's Copter is an artifact creature on the battlefield
/// (CR 702.122a), so destroying it is not a noncreature artifact being
/// destroyed, even though the Vehicle card in the graveyard is a noncreature
/// artifact. Reach guards: the Copter was a creature when Shatter resolved and
/// is a noncreature artifact card in the graveyard.
#[test]
fn destroying_a_crewed_vehicle_reads_it_as_it_last_existed_on_the_battlefield() {
    let (mut scenario, _jaws, shatter) = board();
    let copter = scenario
        .add_creature(P0, "Smuggler's Copter", 3, 3)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .with_mana_cost(ManaCost::generic(2))
        .from_oracle_text(SMUGGLERS_COPTER)
        .id();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![],
        })
        .expect("enter crew selection");
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![bears],
        })
        .expect("pay the crew cost");
    runner.advance_until_stack_empty();
    assert!(
        is_creature(&runner, copter),
        "the crewed Copter is a creature"
    );

    runner.cast(shatter).target_object(copter).resolve();

    assert_eq!(zone(&runner, copter), Zone::Graveyard, "Copter destroyed");
    assert!(
        !is_creature(&runner, copter),
        "a noncreature card in the graveyard"
    );
    assert_eq!(
        life(&runner, P1),
        20,
        "a creature was destroyed: no trigger"
    );
}

/// CR 603.10a: the other direction. Liquimetal Coating makes P1's Forest an
/// artifact until end of turn; Shatter destroys it. It was a noncreature
/// artifact on the battlefield, so Jaws triggers, although the Forest card in
/// the graveyard is no artifact.
#[test]
fn destroying_a_land_made_an_artifact_triggers() {
    let (mut scenario, _jaws, shatter) = board();
    let coating = scenario
        .add_artifact_from_oracle(P0, "Liquimetal Coating", LIQUIMETAL_COATING)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();
    let coat = runner.state().objects[&coating]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Liquimetal Coating's ability");

    runner
        .activate(coating, coat)
        .target_object(forest)
        .resolve();
    runner.cast(shatter).target_object(forest).resolve();

    assert_eq!(zone(&runner, forest), Zone::Graveyard, "Forest destroyed");
    assert_eq!(life(&runner, P1), 19, "Jaws dealt 1 damage to P1");
}

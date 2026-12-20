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
//! Stone (a noncreature artifact with a sacrifice cost) and Ornithopter (an
//! artifact creature). The tests use public actions only (cast and activate).

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, Effect};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const JAWS: &str = "Trample, haste\nWhenever Jaws deals combat damage to a player, create that many Blood tokens. (They're artifacts with \"{1}, {T}, Discard a card, Sacrifice this token: Draw a card.\")\nWhenever a noncreature artifact is sacrificed or destroyed, Jaws deals 1 damage to each opponent.";
const SHATTER: &str = "Destroy target artifact.";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const ORNITHOPTER: &str = "Flying";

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

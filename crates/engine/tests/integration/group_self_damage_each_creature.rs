//! "Each creature deals damage to itself equal to its power." (Solar Blaze,
//! Wave of Reckoning) used to resolve with no effect: the group subject's
//! "itself" was lowered to a declared-target recipient that no announcement
//! ever filled (issue #11567). It now lowers to `EachSourceDealsDamage` with
//! the per-source `EachDamageRecipient::Itself` recipient. The spells are
//! cast as the sorceries they are.
//!
//! CR 120.1: each creature is the source of its own damage.
//! CR 120.3: that damage is dealt to the creature itself.
//! CR 208.1: the amount is that creature's own power, read at resolution.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Wave of Reckoning / Solar Blaze, verbatim Oracle text.
const EACH_CREATURE_SELF_DAMAGE: &str = "Each creature deals damage to itself equal to its power.";

/// The Akroan War, verbatim Oracle text.
const THE_AKROAN_WAR: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} Gain control of target creature for as long as this Saga remains on the battlefield.\nII \u{2014} Until your next turn, creatures your opponents control attack each combat if able.\nIII \u{2014} Each tapped creature deals damage to itself equal to its power.";

fn free_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![],
        generic: 0,
    }
}

/// CR 120.1 + CR 120.3 + CR 208.1: every creature on the battlefield, under
/// either player's control, is dealt damage equal to its own power; the 3/3
/// in this fixture is destroyed after 3 damage is marked on it (CR 704.5g).
#[test]
fn wave_of_reckoning_damages_each_creature_by_its_own_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario.add_creature(P0, "Wall", 2, 4).id();
    let bear = scenario.add_creature(P1, "Bear", 3, 3).id();
    let pacifist = scenario.add_creature(P1, "Pacifist", 0, 2).id();
    let wave = scenario
        .add_spell_to_hand_from_oracle(P0, "Wave of Reckoning", false, EACH_CREATURE_SELF_DAMAGE)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = scenario.build();

    runner.cast(wave).resolve();

    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        2,
        "the 2/4 deals 2 damage to itself and survives"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "the 3/3 deals lethal damage to itself"
    );
    assert_eq!(
        runner.state().objects[&pacifist].damage_marked(Reader::Outside),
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
        .add_spell_to_hand_from_oracle(P0, "Solar Blaze", false, EACH_CREATURE_SELF_DAMAGE)
        .with_mana_cost(free_cost())
        .id();
    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let p1_before = runner.life(P1);

    runner.cast(blaze).resolve();

    assert_eq!(
        runner.state().objects[&healer].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(
        runner.state().objects[&plain].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(
        runner.life(P1),
        p1_before + 2,
        "the lifelink creature's controller gains the damage it dealt"
    );
    assert_eq!(runner.life(P0), p0_before, "no lifelink, no life gained");
}

/// CR 714.3c + CR 714.2b: the third lore counter fires The Akroan War's
/// chapter III. CR 120.1 + CR 120.3 + CR 208.1: each tapped creature, under
/// either player's control, is dealt damage equal to its own power by itself;
/// an untapped creature is not a source and is dealt nothing.
#[test]
fn the_akroan_war_chapter_three_damages_each_tapped_creature_by_its_own_power() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let saga = scenario
        .add_creature(P0, "The Akroan War", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(THE_AKROAN_WAR)
        .id();
    let mine = scenario.add_creature(P0, "Tapped Wall", 2, 4).id();
    let theirs = scenario.add_creature(P1, "Tapped Giant", 3, 5).id();
    let idle = scenario.add_creature(P1, "Untapped Beast", 4, 4).id();
    scenario.with_library_top(P0, &["Plains"; 10]);
    scenario.with_library_top(P1, &["Plains"; 10]);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&mine).unwrap().tapped = true;
    runner.state_mut().objects.get_mut(&theirs).unwrap().tapped = true;
    runner
        .state_mut()
        .objects
        .get_mut(&saga)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Lore, 2);
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(
        runner.state().objects[&saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(3),
        "reach: CR 714.3c adds the third lore counter, firing chapter III"
    );
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("chapter III has no target; unexpected prompt: {other:?}"),
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach: chapter III resolved"
    );

    assert_eq!(
        runner.state().objects[&mine].damage_marked(Reader::Outside),
        2,
        "the tapped 2/4 deals 2 damage to itself"
    );
    assert_eq!(
        runner.state().objects[&theirs].damage_marked(Reader::Outside),
        3,
        "the opponent's tapped 3/5 deals 3 damage to itself"
    );
    assert_eq!(runner.state().objects[&theirs].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&idle].damage_marked(Reader::Outside),
        0,
        "an untapped creature deals no damage to itself"
    );
    assert_eq!(runner.state().objects[&idle].zone, Zone::Battlefield);
}

/// CR 120.1 + CR 120.3: the current-peer half of the wire contract. A game
/// state holding the self-damage ability crosses the wire with its own
/// recipient tag, and the restored state resolves it with each creature dealt
/// damage equal to its own power. The prior-version half (refusal before
/// adopting state) is carried by the protocol version bump and the existing
/// handshake refusal tests.
#[test]
fn self_damage_ability_round_trips_the_game_wire() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wall = scenario.add_creature(P0, "Wall", 2, 4).id();
    let bear = scenario.add_creature(P1, "Bear", 3, 3).id();
    let pacifist = scenario.add_creature(P1, "Pacifist", 0, 2).id();
    let wave = scenario
        .add_spell_to_hand_from_oracle(P0, "Wave of Reckoning", false, EACH_CREATURE_SELF_DAMAGE)
        .with_mana_cost(free_cost())
        .id();
    let runner = scenario.build();

    let wire = serde_json::to_string(runner.state()).expect("serialize the game state");
    assert!(
        wire.contains(r#""recipient":{"type":"Itself"}"#),
        "the self-damage recipient crosses the wire as its own tag"
    );
    let restored: GameState = serde_json::from_str(&wire).expect("deserialize the game state");
    let mut runner = GameRunner::from_state(restored);

    runner.cast(wave).resolve();

    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        2,
        "the 2/4 deals 2 damage to itself and survives"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "the 3/3 deals lethal damage to itself"
    );
    assert_eq!(
        runner.state().objects[&pacifist].damage_marked(Reader::Outside),
        0,
        "a 0-power creature deals no damage"
    );
}

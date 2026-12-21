//! CR 611.3a: a continuous static that reads player state (counters, speed, completed dungeons)
//! applies to the new value as soon as an action changes it.

use engine::game::dungeon::{is_bottommost, room_count, DungeonId, DungeonProgress};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const MYCOSYNTH_FIEND: &str =
    "This creature gets +1/+1 for each poison counter your opponents have.";
const KALEMNE: &str = "Double strike, vigilance\nWhenever you cast a creature spell with mana value 5 or greater, you get an experience counter.\nKalemne gets +1/+1 for each experience counter you have.";
const CLOISTER_GARGOYLE: &str = "When this creature enters, venture into the dungeon. (Enter the first room or advance to the next room.)\nAs long as you've completed a dungeon, this creature gets +3/+0 and has flying.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(color, ObjectId(9_999), false, vec![]); count]
}

/// Casts `spell` (and, when `target` is set, targets that player), then resolves it and every
/// trigger it causes, ending at P0's priority with an empty stack.
fn cast_and_settle(runner: &mut GameRunner, spell: ObjectId, target: Option<PlayerId>) {
    let _ = match target {
        Some(player) => runner.cast(spell).target_player(player).resolve(),
        None => runner.cast(spell).resolve(),
    };
    runner.advance_until_stack_empty();
    let state = runner.state();
    assert!(state.stack.is_empty(), "the stack has resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        state.waiting_for
    );
}

/// Adds Ichor Rats ("When this creature enters, each player gets a poison counter.") to P0's hand
/// with {B}{B}{B} floating.
fn add_ichor_rats(scenario: &mut GameScenario) -> ObjectId {
    let db = shared_card_db().expect("the checked-in fixture holds Ichor Rats");
    let rats = scenario.add_real_card(P0, "Ichor Rats", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Black, 3));
    rats
}

fn poison(runner: &GameRunner) -> Vec<u32> {
    runner
        .state()
        .players
        .iter()
        .map(|player| player.poison_counters)
        .collect()
}

/// CR 122.1f + CR 611.3a: Viridian Betrayers ("This creature has infect as long as an opponent is
/// poisoned.") has infect as soon as Ichor Rats' enter trigger poisons its opponent.
#[test]
fn betrayers_has_infect_once_the_ichor_rats_trigger_resolves() {
    let db = shared_card_db().expect("the checked-in fixture holds Viridian Betrayers");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let betrayers = scenario.add_real_card(P0, "Viridian Betrayers", Zone::Battlefield, db);
    let rats = add_ichor_rats(&mut scenario);
    let mut runner = scenario.build();
    assert!(!runner.state().objects[&betrayers].has_keyword(&Keyword::Infect));

    cast_and_settle(&mut runner, rats, None);

    assert_eq!(runner.state().objects[&rats].zone, Zone::Battlefield);
    assert_eq!(poison(&runner), [1, 1]);
    assert!(runner.state().objects[&betrayers].has_keyword(&Keyword::Infect));
}

/// CR 122.1 + CR 613.4c: Mycosynth Fiend ("This creature gets +1/+1 for each poison counter your
/// opponents have.") is 3/3 once Ichor Rats' trigger gives its opponent a poison counter.
#[test]
fn mycosynth_fiend_grows_once_the_ichor_rats_trigger_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fiend = scenario
        .add_creature_from_oracle(P0, "Mycosynth Fiend", 2, 2, MYCOSYNTH_FIEND)
        .id();
    let rats = add_ichor_rats(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&fiend].power(Reader::Outside),
        Some(2)
    );

    cast_and_settle(&mut runner, rats, None);

    assert_eq!(poison(&runner), [1, 1]);
    let fiend = &runner.state().objects[&fiend];
    assert_eq!(
        (
            fiend.power(Reader::Outside),
            fiend.toughness(Reader::Outside)
        ),
        (Some(3), Some(3))
    );
}

/// CR 122.1 + CR 613.4c: Kalemne, Disciple of Iroas ("Kalemne gets +1/+1 for each experience
/// counter you have.") is 4/4 once its own cast trigger gives P0 an experience counter.
#[test]
fn kalemne_grows_once_its_experience_trigger_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kalemne = scenario
        .add_creature_from_oracle(P0, "Kalemne, Disciple of Iroas", 3, 3, KALEMNE)
        .id();
    // Gigantosaurus: {G}{G}{G}{G}{G}, 10/10, no rules text.
    let gigantosaurus = scenario
        .add_creature_to_hand_from_oracle(P0, "Gigantosaurus", 10, 10, "")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green; 5],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, mana(ManaType::Green, 5));
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&kalemne].power(Reader::Outside),
        Some(3)
    );

    cast_and_settle(&mut runner, gigantosaurus, None);

    assert_eq!(
        runner.state().objects[&gigantosaurus].zone,
        Zone::Battlefield
    );
    assert_eq!(
        runner.state().players[0].player_counter(&PlayerCounterKind::Experience),
        1
    );
    assert_eq!(
        runner.state().objects[&kalemne].power(Reader::Outside),
        Some(4)
    );
}

/// CR 702.179d + CR 702.179e: Gastal Raider ("Max speed — This creature gets +1/+1 and has
/// menace.") gets the bonus once Shock's life loss raises P0's speed from 3 to 4.
#[test]
fn gastal_raider_has_max_speed_once_speed_reaches_four() {
    let db = shared_card_db().expect("the checked-in fixture holds Gastal Raider and Shock");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let raider = scenario.add_real_card(P0, "Gastal Raider", Zone::Battlefield, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 1));
    let mut runner = scenario.build();
    runner.state_mut().players[0].speed = Some(3);
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
    let before = &runner.state().objects[&raider];
    assert_eq!(
        (
            before.power(Reader::Outside),
            before.has_keyword(&Keyword::Menace)
        ),
        (Some(2), false)
    );

    cast_and_settle(&mut runner, shock, Some(P1));

    assert_eq!(runner.state().players[1].life, 18);
    assert_eq!(runner.state().players[0].speed, Some(4));
    let raider = &runner.state().objects[&raider];
    assert_eq!(
        (
            raider.power(Reader::Outside),
            raider.has_keyword(&Keyword::Menace)
        ),
        (Some(3), true)
    );
}

/// CR 704.5t + CR 309.7: Cloister Gargoyle ("As long as you've completed a dungeon, this creature
/// gets +3/+0 and has flying.") gets the bonus when the state-based action completes the dungeon
/// its controller's venture marker sits at the bottom of.
#[test]
fn cloister_gargoyle_has_its_bonus_once_an_sba_completes_the_dungeon() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gargoyle = scenario
        .add_creature_from_oracle(P0, "Cloister Gargoyle", 0, 4, CLOISTER_GARGOYLE)
        .id();
    let mut runner = scenario.build();
    let dungeon = DungeonId::LostMineOfPhandelver;
    let bottom = (0..room_count(dungeon))
        .find(|room| is_bottommost(dungeon, *room))
        .expect("Lost Mine of Phandelver has a bottommost room");
    runner.state_mut().dungeon_progress.insert(
        P0,
        DungeonProgress {
            current_dungeon: Some(dungeon),
            current_room: bottom,
            completed: Default::default(),
        },
    );
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&gargoyle].power(Reader::Outside),
        Some(0)
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().dungeon_progress[&P0]
        .completed
        .contains(&dungeon));
    let gargoyle = &runner.state().objects[&gargoyle];
    assert_eq!(
        (
            gargoyle.power(Reader::Outside),
            gargoyle.has_keyword(&Keyword::Flying)
        ),
        (Some(3), true)
    );
}

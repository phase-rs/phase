//! When a trigger condition names the ability's own source after the object the
//! event is about, a bare "it" / "him" in the body is the source: the English
//! reading (CR 608.2c) of an effect that refers back to the trigger condition
//! (CR 608.2k).

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const HERO: &str = "Double strike\nHeroic \u{2014} Whenever you cast a spell that targets this \
creature, put a +1/+1 counter on it.";
const CARYATID: &str = "When an opponent casts a creature spell, if this permanent is an \
enchantment, it becomes a 2/2 Soldier creature.";
const HERD: &str = "When an opponent plays a nonbasic land, if this permanent is an enchantment, \
it becomes a 3/3 Beast creature.";
const SKIRGE: &str = "When a creature is put into an opponent's graveyard from the battlefield, \
if this permanent is an enchantment, it becomes a 3/2 Phyrexian Imp creature with flying.";
const LEGOLAS: &str = "Reach\nWhenever you scry, if Legolas is tapped, you may untap it. Do this \
only once each turn.\nWhenever a creature an opponent controls dies, put a +1/+1 counter on \
Legolas.";
const BIRD: &str = "Cloaking Device \u{2014} As long as this Spacecraft isn't a creature, it has \
hexproof.\nWhenever you cast a noncreature spell, if this Spacecraft isn't a creature, put two \
charge counters on it.\nStation\n8+ | Flying";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
    scenario
}

fn add_real(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("card fixture");
    scenario.add_real_card(player, name, zone, db)
}

fn lands(scenario: &mut GameScenario, player: PlayerId, name: &str, count: usize) {
    for _ in 0..count {
        add_real(scenario, player, name, Zone::Battlefield);
    }
}

/// Make `player` the active player holding priority in their main phase.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

fn settle(runner: &mut GameRunner) {
    for _ in 0..60 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected {}", other.variant_name()),
        };
        runner.act(action).expect("pass priority");
    }
    panic!("the stack did not empty");
}

fn triggers_on_stack(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn on_stack(runner: &GameRunner, spell: ObjectId) -> bool {
    runner.state().stack.iter().any(|entry| entry.id == spell)
}

fn counters(runner: &GameRunner, id: ObjectId, counter: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(counter)
        .copied()
        .unwrap_or(0)
}

fn charge() -> CounterType {
    CounterType::Generic("charge".to_string())
}

/// (is a creature, power, toughness)
fn shape(runner: &GameRunner, id: ObjectId) -> (bool, Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.card_types.core_types.contains(&CoreType::Creature),
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

#[test]
fn heroic_counter_lands_on_the_creature_before_the_spell_resolves() {
    let mut scenario = scenario();
    let hero = scenario
        .add_creature_from_oracle(P0, "Fabled Hero", 2, 2, HERO)
        .id();
    let other = scenario
        .add_creature_from_oracle(P0, "Fabled Hero", 2, 2, HERO)
        .id();
    let growth = add_real(&mut scenario, P0, "Giant Growth", Zone::Hand);
    lands(&mut scenario, P0, "Forest", 1);
    let mut runner = scenario.build();

    runner.cast(growth).target_object(hero).commit();
    assert_eq!(triggers_on_stack(&runner, hero), 1);
    assert_eq!(triggers_on_stack(&runner, other), 0);
    runner.resolve_top();

    assert!(on_stack(&runner, growth));
    assert_eq!(counters(&runner, hero, &CounterType::Plus1Plus1), 1);
    settle(&mut runner);
    assert_eq!(shape(&runner, hero), (true, Some(6), Some(6)));
    assert_eq!(counters(&runner, other, &CounterType::Plus1Plus1), 0);
}

struct CaryatidBoard {
    runner: GameRunner,
    caryatid: ObjectId,
    bears: ObjectId,
    counter: ObjectId,
}

fn caryatid_board() -> CaryatidBoard {
    let mut scenario = scenario();
    let caryatid = scenario
        .add_enchantment_from_oracle(P0, "Opal Caryatid", CARYATID)
        .id();
    let bears = add_real(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
    lands(&mut scenario, P1, "Forest", 2);
    let counter = add_real(&mut scenario, P2, "Counterspell", Zone::Hand);
    lands(&mut scenario, P2, "Island", 2);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    CaryatidBoard {
        runner,
        caryatid,
        bears,
        counter,
    }
}

#[test]
fn opal_caryatid_itself_becomes_a_soldier_before_the_spell_resolves() {
    let mut board = caryatid_board();
    board.runner.cast(board.bears).commit();
    assert_eq!(triggers_on_stack(&board.runner, board.caryatid), 1);
    board.runner.resolve_top();

    assert!(on_stack(&board.runner, board.bears));
    assert_eq!(
        shape(&board.runner, board.caryatid),
        (true, Some(2), Some(2))
    );
    assert!(board.runner.state().objects[&board.caryatid]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Soldier"));
    settle(&mut board.runner);
    assert_eq!(shape(&board.runner, board.bears), (true, Some(2), Some(2)));
    assert!(!board.runner.state().objects[&board.bears]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Soldier"));
}

#[test]
fn opal_caryatid_still_changes_when_the_spell_is_countered() {
    let mut board = caryatid_board();
    board.runner.cast(board.bears).commit();
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("P1 passes to P2");
    board
        .runner
        .cast(board.counter)
        .target_object(board.bears)
        .commit();
    board.runner.resolve_top();
    assert_eq!(
        board.runner.state().objects[&board.bears].zone,
        Zone::Graveyard
    );
    settle(&mut board.runner);

    assert_eq!(
        shape(&board.runner, board.caryatid),
        (true, Some(2), Some(2))
    );
}

#[test]
fn your_own_creature_spell_leaves_opal_caryatid_alone() {
    let mut scenario = scenario();
    let caryatid = scenario
        .add_enchantment_from_oracle(P0, "Opal Caryatid", CARYATID)
        .id();
    let bears = add_real(&mut scenario, P0, "Grizzly Bears", Zone::Hand);
    lands(&mut scenario, P0, "Forest", 2);
    let mut runner = scenario.build();

    runner.cast(bears).commit();

    assert!(on_stack(&runner, bears));
    assert_eq!(triggers_on_stack(&runner, caryatid), 0);
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("play land");
}

#[test]
fn hidden_herd_becomes_the_beast_not_the_land() {
    for (land_name, triggers) in [("Tropical Island", true), ("Mountain", false)] {
        let mut scenario = scenario();
        let herd = scenario
            .add_enchantment_from_oracle(P0, "Hidden Herd", HERD)
            .id();
        let land = add_real(&mut scenario, P1, land_name, Zone::Hand);
        let mut runner = scenario.build();
        give_turn(&mut runner, P1);

        play_land(&mut runner, land);
        assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
        assert_eq!(triggers_on_stack(&runner, herd), usize::from(triggers));
        settle(&mut runner);

        let expected = if triggers {
            (true, Some(3), Some(3))
        } else {
            (false, None, None)
        };
        assert_eq!(shape(&runner, herd), expected, "{land_name}");
        assert_eq!(shape(&runner, land), (false, None, None), "{land_name}");
    }
}

#[test]
fn lurking_skirge_itself_flies_when_an_opposing_creature_dies() {
    let mut scenario = scenario();
    let skirge = scenario
        .add_enchantment_from_oracle(P0, "Lurking Skirge", SKIRGE)
        .id();
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let shock = add_real(&mut scenario, P0, "Shock", Zone::Hand);
    lands(&mut scenario, P0, "Mountain", 1);
    let mut runner = scenario.build();

    runner.cast(shock).target_object(victim).commit();
    settle(&mut runner);

    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(shape(&runner, skirge), (true, Some(3), Some(2)));
    assert!(runner.state().objects[&skirge].has_keyword(&Keyword::Flying));
}

#[test]
fn legolas_untaps_himself_and_a_declined_untap_can_be_taken_later() {
    let mut scenario = scenario();
    let legolas = scenario
        .add_creature_from_oracle(P0, "Legolas, Counter of Kills", 2, 3, LEGOLAS)
        .id();
    let other = scenario.add_creature(P0, "Bystander", 1, 1).id();
    let first = add_real(&mut scenario, P0, "Opt", Zone::Hand);
    let second = add_real(&mut scenario, P0, "Opt", Zone::Hand);
    lands(&mut scenario, P0, "Island", 2);
    let mut runner = scenario.build();
    for id in [legolas, other] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }

    runner.cast(first).decline_optional().resolve();
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().objects[&legolas].tapped);

    runner.cast(second).accept_optional().resolve();
    assert!(runner.state().stack.is_empty());
    assert!(!runner.state().objects[&legolas].tapped);
    assert!(runner.state().objects[&other].tapped);
}

fn bird_counters(spell_name: &str, stationed: bool) -> u32 {
    let mut scenario = scenario();
    let bird = {
        let mut builder = scenario.add_artifact_from_oracle(P0, "Romulan Bird-of-Prey", BIRD);
        builder.with_subtypes(vec!["Spacecraft"]);
        if stationed {
            builder.as_artifact_creature();
        }
        builder.id()
    };
    if stationed {
        scenario.with_counter(bird, charge(), 8);
    }
    let spell = add_real(&mut scenario, P0, spell_name, Zone::Hand);
    lands(&mut scenario, P0, "Island", 1);
    lands(&mut scenario, P0, "Forest", 2);
    let mut runner = scenario.build();

    runner.cast(spell).resolve();

    assert!(runner.state().stack.is_empty());
    assert_ne!(runner.state().objects[&spell].zone, Zone::Hand);
    counters(&runner, bird, &charge())
}

#[test]
fn romulan_bird_of_prey_charges_itself_only_while_not_a_creature() {
    assert_eq!(bird_counters("Opt", false), 2);
    assert_eq!(bird_counters("Grizzly Bears", false), 0);
    assert_eq!(bird_counters("Opt", true), 8);
}

const VAMP: &str = "Flying, lifelink\nPlot {2}{B}\nWhenever you cast a spell while this card is \
exiled, put a stall counter on it.\nWhen this creature enters, it deals damage equal to the number \
of stall counters that were on it to target creature an opponent controls.";

#[test]
fn vamping_vampire_gets_the_stall_counter_only_while_exiled() {
    let stall = CounterType::Generic("stall".to_string());
    for exiled in [true, false] {
        let mut scenario = scenario();
        let vampire = if exiled {
            scenario
                .add_creature_to_exile(P0, "Vamping Vampire", 2, 2)
                .from_oracle_text(VAMP)
                .id()
        } else {
            scenario
                .add_creature_from_oracle(P0, "Vamping Vampire", 2, 2, VAMP)
                .id()
        };
        let opt = add_real(&mut scenario, P0, "Opt", Zone::Hand);
        lands(&mut scenario, P0, "Island", 1);
        let mut runner = scenario.build();

        runner.cast(opt).commit();
        assert_eq!(triggers_on_stack(&runner, vampire), usize::from(exiled));
        if exiled {
            runner.resolve_top();
        }

        assert!(on_stack(&runner, opt));
        assert_eq!(counters(&runner, vampire, &stall), u32::from(exiled));
        assert_eq!(counters(&runner, opt, &stall), 0);
    }
}

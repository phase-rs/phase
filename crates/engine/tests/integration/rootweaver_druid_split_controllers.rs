//! Regression (issue #9861): Rootweaver Druid's split puts each opponent's
//! lands under two different players.
//!
//! Rootweaver Druid: "When this creature enters, each opponent may search their
//! library for up to three basic land cards. They each put one of those cards
//! onto the battlefield tapped under your control and the rest onto the
//! battlefield tapped under their control. Then each player who searched their
//! library this way shuffles."
//!
//! Its 2020-11-10 ruling resolves the opponents one at a time, in turn order:
//! each decides, searches and puts the lands onto the battlefield before the
//! next one decides.
//!
//! CR 109.5 + CR 603.3a: "your" is the controller of the triggered ability, who
//! stays the Druid's caster even if the Druid is stolen or gone by resolution.
//! While one opponent chooses, the next opponent's search is already waiting,
//! with that opponent as its acting controller, so these tests run three
//! players. CR 110.2a: "their" is the opponent searching. CR 110.5b: both piles
//! enter tapped, including after a replacement choice pauses the first pile.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const ROOTWEAVER_DRUID: &str = "When this creature enters, each opponent may search their library for up to three basic land cards. They each put one of those cards onto the battlefield tapped under your control and the rest onto the battlefield tapped under their control. Then each player who searched their library this way shuffles.";

/// CR 616.1: P0's Spelunking and P1's Frozen Aether both apply to a land that
/// enters under P0 (the given-away land) and conflict on its tapped state, so
/// its controller orders them. Neither applies to a land that enters under P1.
const SPELUNKING_STATIC: &str = "Lands you control enter untapped.";
const FROZEN_AETHER: &str = "Artifacts, creatures, and lands your opponents control enter tapped.";

/// An opponent-side observer of lands entering under opponents (CR 603.2c: one
/// trigger per trigger event).
const TERRAMANCER: &str = "Flash\nMold Earth — Whenever one or more lands enter under an opponent's control without being played, you may search your library for a Plains card, put it onto the battlefield tapped, then shuffle. Do this only once each turn.";

const P2: PlayerId = PlayerId(2);

/// What happens to the Druid after its trigger is on the stack.
#[derive(Clone, Copy, Debug)]
enum DruidFate {
    Stays,
    /// The third player gains control of the Druid (CR 603.3a: the trigger is
    /// still the caster's).
    StolenByP2,
    /// The Druid leaves the battlefield (CR 113.7a: the trigger still resolves).
    Removed,
}

struct Table {
    runner: GameRunner,
    druid: ObjectId,
    /// Spelunking, when the conflicting entry replacements are on the board.
    spelunking: Option<ObjectId>,
    /// P1's library: the land P1 gives away, then the land P1 keeps.
    p1_lands: [ObjectId; 2],
    /// P2's library: the land P2 gives away, then the two lands P2 keeps.
    p2_lands: [ObjectId; 3],
}

fn basic(scenario: &mut GameScenario, owner: PlayerId, name: &str, oracle: &str) -> ObjectId {
    let mut land = scenario.add_land_to_library_top(owner, name);
    land.as_basic().with_subtypes(vec![name]);
    if !oracle.is_empty() {
        land.from_oracle_text(oracle);
    }
    land.id()
}

fn table(conflicting_entry_replacements: bool) -> Table {
    table_with(conflicting_entry_replacements, false)
}

fn table_with(conflicting_entry_replacements: bool, terramancer: bool) -> Table {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mut spelunking = None;
    if conflicting_entry_replacements {
        spelunking = Some(
            scenario
                .add_enchantment_from_oracle(P0, "Spelunking", SPELUNKING_STATIC)
                .id(),
        );
        scenario.add_enchantment_from_oracle(P1, "Frozen Aether", FROZEN_AETHER);
    }
    if terramancer {
        scenario.add_creature_from_oracle(P2, "Deep Gnome Terramancer", 2, 2, TERRAMANCER);
    }
    let druid = scenario
        .add_creature_to_hand_from_oracle(P0, "Rootweaver Druid", 2, 1, ROOTWEAVER_DRUID)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Colorless, ManaType::Colorless]
            .into_iter()
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    let p1_lands = [
        basic(&mut scenario, P1, "Island", ""),
        basic(&mut scenario, P1, "Swamp", ""),
    ];
    let p2_lands = [
        basic(&mut scenario, P2, "Forest", ""),
        basic(&mut scenario, P2, "Mountain", ""),
        basic(&mut scenario, P2, "Plains", ""),
    ];
    Table {
        runner: scenario.build(),
        druid,
        spelunking,
        p1_lands,
        p2_lands,
    }
}

fn apply_fate(runner: &mut GameRunner, druid: ObjectId, fate: DruidFate) {
    match fate {
        DruidFate::Stays => {}
        DruidFate::StolenByP2 => {
            let object = runner
                .state_mut()
                .objects
                .get_mut(&druid)
                .expect("the Druid is on the battlefield");
            object.base_controller = Some(P2);
            object.controller = P2;
        }
        DruidFate::Removed => {
            move_to_zone(runner.state_mut(), druid, Zone::Graveyard, &mut Vec::new());
        }
    }
}

/// Accept `opponent`'s search, find `found`, and put `given` under the Druid's
/// caster. Asserts every prompt on the way, including the seats the partition
/// prompt reports for each pile.
fn search_and_split(
    runner: &mut GameRunner,
    opponent: PlayerId,
    found: &[ObjectId],
    given: ObjectId,
) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, opponent),
        other => panic!("expected {opponent:?}'s optional search, got {other:?}"),
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the search must be legal");
    match &runner.state().waiting_for {
        WaitingFor::SearchChoice { player, cards, .. } => {
            assert_eq!(*player, opponent);
            assert!(found.iter().all(|land| cards.contains(land)));
        }
        other => panic!("expected {opponent:?}'s SearchChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards {
            cards: found.to_vec(),
        })
        .expect("finding the basics must be legal");
    match &runner.state().waiting_for {
        WaitingFor::SearchPartitionChoice {
            player,
            cards,
            primary_count,
            primary_destination,
            primary_enter_tapped,
            primary_enters_under,
            rest_destination,
            rest_enter_tapped,
            rest_enters_under,
            ..
        } => {
            assert_eq!(*player, opponent);
            assert_eq!(cards.len(), found.len());
            assert_eq!(*primary_count, 1);
            assert_eq!(*primary_destination, Zone::Battlefield);
            assert!(primary_enter_tapped.is_tapped());
            assert_eq!(*primary_enters_under, Some(P0), "\"your\" is the caster");
            assert_eq!(*rest_destination, Zone::Battlefield);
            assert!(rest_enter_tapped.is_tapped());
            assert_eq!(
                *rest_enters_under,
                Some(opponent),
                "\"their\" is the searcher"
            );
        }
        other => panic!("expected {opponent:?}'s SearchPartitionChoice, got {other:?}"),
    }
    runner
        .act(GameAction::SelectCards { cards: vec![given] })
        .expect("choosing the land to give away must be legal");
}

fn assert_tapped_under(runner: &GameRunner, land: ObjectId, controller: PlayerId) {
    let object = &runner.state().objects[&land];
    assert_eq!(
        object.zone,
        Zone::Battlefield,
        "{} is on the battlefield",
        object.name
    );
    assert_eq!(
        object.controller, controller,
        "{} (owned by {:?}) must enter under {controller:?}",
        object.name, object.owner
    );
    assert!(
        object.tapped,
        "{} must enter tapped (CR 110.5b)",
        object.name
    );
}

fn play(fate: DruidFate) {
    let Table {
        mut runner,
        druid,
        p1_lands: [island, swamp],
        p2_lands: [forest, mountain, plains],
        ..
    } = table(false);

    runner.cast(druid).commit().stop_at_optional().resolve();
    apply_fate(&mut runner, druid, fate);

    search_and_split(&mut runner, P1, &[island, swamp], island);
    // The first opponent's lands are on the battlefield before the second
    // opponent decides, while P2's search is still waiting.
    assert_tapped_under(&runner, island, P0);
    assert_tapped_under(&runner, swamp, P1);
    assert!(
        [forest, mountain, plains]
            .iter()
            .all(|land| runner.state().objects[land].zone == Zone::Library),
        "P2 has not searched yet"
    );

    search_and_split(&mut runner, P2, &[forest, mountain, plains], forest);
    assert_tapped_under(&runner, forest, P0);
    assert_tapped_under(&runner, mountain, P2);
    assert_tapped_under(&runner, plains, P2);

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the trigger finishes after both opponents ({fate:?}), got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

#[test]
fn each_opponent_gives_one_land_to_the_caster_and_keeps_the_rest() {
    play(DruidFate::Stays);
}

#[test]
fn a_stolen_druid_still_gives_the_land_to_its_caster() {
    play(DruidFate::StolenByP2);
}

#[test]
fn a_departed_druid_still_gives_the_land_to_its_caster() {
    play(DruidFate::Removed);
}

/// CR 616.1 + CR 110.5b + CR 608.2f: the given-away land (entering under P0)
/// is subject to both Spelunking and Frozen Aether, so P0 must be asked to
/// order them; the kept land (entering under P1) is subject to neither. The
/// kept land's explicit "tapped" instruction must survive that pause, and
/// both lands must then enter under their own seats.
#[test]
fn both_piles_enter_under_their_seats_across_a_replacement_ordering_pause() {
    let Table {
        mut runner,
        druid,
        spelunking,
        p1_lands: [island, swamp],
        ..
    } = table(true);
    let spelunking = spelunking.expect("the conflicting replacements are on the board");

    runner.cast(druid).commit().stop_at_optional().resolve();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the search must be legal");
    runner
        .act(GameAction::SelectCards {
            cards: vec![island, swamp],
        })
        .expect("finding the basics must be legal");
    runner
        .act(GameAction::SelectCards {
            cards: vec![island],
        })
        .expect("choosing the land to give away must be legal");

    // CR 616.1: the given-away land's new controller orders the two
    // replacements. The prompt is required, not optional.
    let index = match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, P0, "the affected land's controller orders them");
            assert_eq!(candidates.len(), 2, "Spelunking and Frozen Aether");
            assert!(
                candidates.iter().any(|c| c.source_name == "Frozen Aether"),
                "Frozen Aether is offered"
            );
            candidates
                .iter()
                .position(|c| c.source_id == spelunking)
                .expect("Spelunking is offered")
        }
        other => panic!("expected P0's replacement ordering prompt, got {other:?}"),
    };
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("ordering the replacements must be legal");

    // CR 616.1f: Spelunking was chosen first, so Frozen Aether's "tapped" is
    // the last write on the given-away land. The kept land is not part of the
    // conflict and keeps the Druid's explicit "tapped" through the pause.
    assert_tapped_under(&runner, island, P0);
    assert_tapped_under(&runner, swamp, P1);
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's optional search after the entries, got {other:?}"),
    }
}

/// CR 603.2c + CR 608.2f: both piles enter in one event, so a "one or more
/// lands enter" observer triggers exactly once for the searcher's two lands.
#[test]
fn both_piles_trigger_a_one_or_more_lands_observer_once() {
    let Table {
        mut runner,
        druid,
        p1_lands: [island, swamp],
        ..
    } = table_with(false, true);
    let terramancer = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Deep Gnome Terramancer")
        .expect("the observer is on the battlefield")
        .id;

    runner.cast(druid).commit().stop_at_optional().resolve();
    search_and_split(&mut runner, P1, &[island, swamp], island);
    assert_tapped_under(&runner, island, P0);
    assert_tapped_under(&runner, swamp, P1);

    // The third seat declines; the Druid's trigger finishes and the entry event's
    // observer triggers are put on the stack, none of them resolved yet.
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's optional search, got {other:?}"),
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the search must be legal");

    let observer_triggers = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == terramancer)
        .count();
    assert_eq!(
        observer_triggers, 1,
        "one batch of entering lands is one trigger event"
    );
}

/// The searcher's answer to a split prompt must name distinct found cards: a
/// repeated card would otherwise deliver one land and strand the other.
#[test]
fn a_two_card_split_answer_naming_one_land_twice_is_refused() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Viewpoint Synchronization",
            false,
            "Freerunning {2}{G} (You may cast this spell for its freerunning cost if you dealt combat damage to a player this turn with an Assassin or commander.)\nSearch your library for up to three basic land cards and reveal them. Put two of them onto the battlefield tapped and the other into your hand, then shuffle.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 4,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Green]
            .into_iter()
            .chain([ManaType::Colorless; 4])
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    let lands = [
        basic(&mut scenario, P0, "Forest", ""),
        basic(&mut scenario, P0, "Island", ""),
        basic(&mut scenario, P0, "Swamp", ""),
    ];
    let mut runner = scenario.build();
    runner.cast(spell).commit().resolve();
    runner
        .act(GameAction::SelectCards {
            cards: lands.to_vec(),
        })
        .expect("finding the basics must be legal");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::SearchPartitionChoice { .. }
    ));

    runner
        .act(GameAction::SelectCards {
            cards: vec![lands[0], lands[0]],
        })
        .expect_err("a repeated card must be refused");
    assert!(lands
        .iter()
        .all(|land| runner.state().objects[land].zone == Zone::Library));

    runner
        .act(GameAction::SelectCards {
            cards: vec![lands[0], lands[1]],
        })
        .expect("a normal choice of two still works");
    assert_eq!(runner.state().objects[&lands[0]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&lands[1]].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&lands[2]].zone, Zone::Hand);
}

/// CR 614.12 + CR 110.2a: the given-away land is matched as it would exist on the
/// battlefield under the Druid's caster, even when it was on the battlefield
/// under its owner earlier this turn (a saved last-known controller must not
/// override the controller it enters under). Spelunking therefore applies.
#[test]
fn a_land_that_left_the_battlefield_this_turn_enters_under_the_casters_replacements() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Spelunking", SPELUNKING_STATIC);
    let druid = scenario
        .add_creature_to_hand_from_oracle(P0, "Rootweaver Druid", 2, 1, ROOTWEAVER_DRUID)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    scenario.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Colorless, ManaType::Colorless]
            .into_iter()
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
    let island = {
        let mut land = scenario.add_land(P1, "Island");
        land.as_basic().with_subtypes(vec!["Island"]);
        land.id()
    };
    let mut runner = scenario.build();

    // Temporal Spring's effect: P1's Island goes on top of its owner's library,
    // leaving P1 as its last-known controller.
    move_to_zone(runner.state_mut(), island, Zone::Library, &mut Vec::new());
    assert_eq!(runner.state().objects[&island].zone, Zone::Library);

    runner.cast(druid).commit().stop_at_optional().resolve();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the search must be legal");
    runner
        .act(GameAction::SelectCards {
            cards: vec![island],
        })
        .expect("finding the Island must be legal");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::SearchPartitionChoice { .. }
    ) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![island],
            })
            .expect("giving the Island away must be legal");
    }

    let object = &runner.state().objects[&island];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_eq!(object.controller, P0, "the Island enters under the caster");
    assert!(
        !object.tapped,
        "Spelunking (P0's \"lands you control enter untapped\") applies to it"
    );
}

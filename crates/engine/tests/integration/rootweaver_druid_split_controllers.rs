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

/// A basic land whose own replacement asks a question as it enters, so the
/// first pile's move pauses before the second pile is routed.
const PAUSING_BASIC: &str =
    "As this land enters, choose a color.\n{T}: Add one mana of the chosen color.";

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

fn table(p1_gives_away_oracle: &str) -> Table {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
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
        basic(&mut scenario, P1, "Island", p1_gives_away_oracle),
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
    } = table("");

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

/// CR 614.12 + CR 110.5b + CR 608.2f: the given-away land's own as-enters
/// choice pauses the combined batch (both piles move together per CR 608.2f).
/// The second pile's controller and tapped state survive the pause.
/// Note: the kept land is owned by the searcher (P1), so its controller
/// defaults to owner if the override is missing. This test primarily verifies
/// the first pile's override (P0 != owner) and that the pause doesn't lose
/// the second pile's tapped state.
#[test]
fn the_kept_land_enters_tapped_under_the_searcher_after_a_paused_first_pile() {
    let Table {
        mut runner,
        druid,
        p1_lands: [island, swamp],
        ..
    } = table(PAUSING_BASIC);

    runner.cast(druid).commit().stop_at_optional().resolve();
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, P1),
        other => panic!("expected P1's optional search, got {other:?}"),
    }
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

    // CR 614.12: the land's controller-to-be makes the as-enters choice.
    let choice = match &runner.state().waiting_for {
        WaitingFor::NamedChoice {
            player, options, ..
        } => {
            assert_eq!(*player, P0, "the given-away land enters under the caster");
            options.first().expect("a color is offered").clone()
        }
        other => {
            panic!("the given-away land's replacement must pause the first pile, got {other:?}")
        }
    };
    assert_eq!(
        runner.state().objects[&swamp].zone,
        Zone::Library,
        "the second pile waits for the first"
    );
    runner
        .act(GameAction::ChooseOption { choice })
        .expect("choosing a color must be legal");

    assert_tapped_under(&runner, island, P0);
    assert_tapped_under(&runner, swamp, P1);
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, P2),
        other => panic!("expected P2's optional search after the pause, got {other:?}"),
    }
}

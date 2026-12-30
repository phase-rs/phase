//! Printed census witness for Massacre Girl:
//!
//! "When Massacre Girl enters, each other creature gets -1/-1 until end of
//! turn. Whenever a creature dies this turn, each creature other than Massacre
//! Girl gets -1/-1 until end of turn."
//!
//! All cards come from the shared fixture. Setup supplies zones and lands. Play
//! uses GameRunner actions.

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// P0's main phase, with lands for every spell a test casts and libraries deep
/// enough to reach the next turn.
fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for (land, count) in [("Swamp", 14), ("Forest", 1), ("Mountain", 1), ("Plains", 1)] {
        for _ in 0..count {
            card(&mut s, P0, land, Zone::Battlefield);
        }
    }
    for player in [P0, P1] {
        for _ in 0..3 {
            card(&mut s, player, "Island", Zone::Library);
        }
    }
    s
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    settled(r);
}

/// Both players pass once, resolving exactly the top object of the stack.
fn round(r: &mut GameRunner) {
    for _ in 0..2 {
        r.pass_holding_team().expect("pass priority");
    }
}

fn cast(r: &mut GameRunner, spell: ObjectId) {
    r.cast(spell).resolve();
    finish(r);
}

fn cast_at(r: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    r.cast(spell).target_object(target).resolve();
    finish(r);
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

/// Power and toughness of a creature that is still on the battlefield.
fn size(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &r.state().objects[&id];
    assert_eq!(object.zone, Zone::Battlefield, "{}", object.name);
    (
        object.power(Reader::Outside).expect("power"),
        object.toughness(Reader::Outside).expect("toughness"),
    )
}

// CR 603.2c + CR 603.7b + CR 704.5f: the delayed ability triggers once for each
// creature that dies, including two that die at the same time, on either side.
#[test]
fn massacre_girl_shrinks_the_board_once_for_each_death() {
    let mut s = table();
    let elves = card(&mut s, P1, "Llanowar Elves", Zone::Battlefield);
    let own_bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let their_bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let mut r = s.build();

    cast(&mut r, girl);

    for dead in [elves, own_bears, their_bears, giant] {
        assert_eq!(zone(&r, dead), Zone::Graveyard);
    }
    // The enters ability and one trigger for each of the four deaths.
    assert_eq!(size(&r, dreadmaw), (1, 1));
    assert_eq!(size(&r, girl), (4, 4));
    assert!(r.state().objects[&girl].has_keyword(&Keyword::Menace));
}

// CR 201.5 + CR 513.1 + CR 514.2 + CR 603.7b + CR 611.2c: the reductions and the
// ability both last through the end step, where a death still shrinks the
// creatures then on the battlefield, and both end at cleanup. "Massacre Girl"
// names only the source, so another one is affected.
#[test]
fn massacre_girl_watches_all_turn_and_expires_at_cleanup() {
    let mut s = table();
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let other_girl = card(&mut s, P1, "Massacre Girl", Zone::Battlefield);
    let [first_victim, second_victim] =
        ["Craw Wurm"; 2].map(|name| card(&mut s, P1, name, Zone::Battlefield));
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let [first_murder, second_murder] =
        ["Murder"; 2].map(|name| card(&mut s, P0, name, Zone::Hand));
    let mut r = s.build();

    cast(&mut r, girl);
    assert_eq!(size(&r, dreadmaw), (5, 5));
    assert_eq!(size(&r, other_girl), (3, 3));

    // A creature that arrives after the enters ability resolved is not in its set.
    cast(&mut r, bears);
    assert_eq!(size(&r, bears), (2, 2));

    // In the end step the enters reduction is still active and she still watches.
    let turn = r.state().turn_number;
    r.advance_to_end_step();
    assert_eq!((r.state().turn_number, r.state().phase), (turn, Phase::End));
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "{:?}",
        r.state().waiting_for
    );
    assert_eq!(size(&r, dreadmaw), (5, 5));
    assert_eq!(size(&r, other_girl), (3, 3));
    assert_eq!(size(&r, second_victim), (5, 3));
    assert_eq!(size(&r, bears), (2, 2));

    cast_at(&mut r, first_murder, first_victim);
    assert_eq!((r.state().turn_number, r.state().phase), (turn, Phase::End));
    assert_eq!(zone(&r, first_victim), Zone::Graveyard);
    assert_eq!(size(&r, dreadmaw), (4, 4));
    assert_eq!(size(&r, other_girl), (2, 2));
    assert_eq!(size(&r, bears), (1, 1));
    assert_eq!(size(&r, second_victim), (4, 2));
    assert_eq!(size(&r, girl), (4, 4));

    r.advance_to_upkeep();
    assert_eq!(r.state().turn_number, turn + 1);
    let printed = [
        (dreadmaw, (6, 6)),
        (other_girl, (4, 4)),
        (bears, (2, 2)),
        (second_victim, (6, 4)),
        (girl, (4, 4)),
    ];
    for (id, expected) in printed {
        assert_eq!(size(&r, id), expected);
    }

    // Next turn a creature dies and nothing shrinks.
    while !matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }) {
        r.pass_holding_team().expect("hand priority to P0");
    }
    assert_eq!(r.state().turn_number, turn + 1);
    cast_at(&mut r, second_murder, second_victim);
    assert_eq!(zone(&r, second_victim), Zone::Graveyard);
    for (id, expected) in printed {
        if id != second_victim {
            assert_eq!(size(&r, id), expected);
        }
    }
}

// CR 603.7a: a creature that dies before the enters ability resolves does not
// trigger the delayed ability, which does not exist yet.
#[test]
fn massacre_girl_ignores_a_death_before_her_enters_ability_resolves() {
    let mut s = table();
    let elves = card(&mut s, P1, "Llanowar Elves", Zone::Battlefield);
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    r.cast(girl).commit();
    round(&mut r);
    assert_eq!(zone(&r, girl), Zone::Battlefield);
    assert_eq!(r.state().stack.len(), 1, "the enters ability is waiting");

    r.cast(shock).target_object(elves).commit();
    round(&mut r);
    assert_eq!(zone(&r, elves), Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1, "the enters ability still waits");
    assert_eq!(size(&r, dreadmaw), (6, 6));

    finish(&mut r);
    assert_eq!(size(&r, dreadmaw), (5, 5));
    assert_eq!(size(&r, girl), (4, 4));
}

// CR 603.7b + CR 113.7a + CR 603.10a: the delayed ability lasts for its stated
// duration even after its source leaves, and Massacre Girl's own death is a
// creature dying.
#[test]
fn massacre_girls_own_death_shrinks_the_board() {
    let mut s = table();
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let wurm = card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let [first_murder, second_murder] =
        ["Murder"; 2].map(|name| card(&mut s, P0, name, Zone::Hand));
    let mut r = s.build();

    cast(&mut r, girl);
    cast_at(&mut r, first_murder, girl);
    assert_eq!(zone(&r, girl), Zone::Graveyard);
    assert_eq!(size(&r, dreadmaw), (4, 4));

    cast_at(&mut r, second_murder, wurm);
    assert_eq!(size(&r, dreadmaw), (3, 3));
}

// CR 201.5 + CR 400.7: "Massacre Girl" in the ability her first arrival created
// means just that object. She returns from Cloudshift as a new object while its
// trigger waits on the stack, so that sweep hits her.
#[test]
fn a_blinked_massacre_girl_is_not_spared_by_her_first_ability() {
    let mut s = table();
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let wurm = card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast(&mut r, girl);
    r.cast(murder).target_object(wurm).commit();
    round(&mut r);
    assert_eq!(zone(&r, wurm), Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1, "only the first ability triggered");
    assert_eq!(size(&r, dreadmaw), (5, 5));

    r.cast(cloudshift).target_object(girl).commit();
    round(&mut r);
    assert_eq!(r.state().stack.len(), 2, "her new enters ability is on top");

    round(&mut r);
    assert_eq!(r.state().stack.len(), 1, "the first ability's sweep waits");
    assert_eq!(size(&r, dreadmaw), (4, 4));
    assert_eq!(size(&r, girl), (4, 4));

    round(&mut r);
    settled(&r);
    assert_eq!(size(&r, dreadmaw), (3, 3));
    assert_eq!(size(&r, girl), (3, 3));
}

// CR 603.7b: after Cloudshift both of her arrivals' abilities watch, so one death
// sweeps the board twice; she is hit once.
#[test]
fn both_of_a_blinked_massacre_girls_abilities_watch() {
    let mut s = table();
    let dreadmaw = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
    let wurm = card(&mut s, P1, "Craw Wurm", Zone::Battlefield);
    let girl = card(&mut s, P0, "Massacre Girl", Zone::Hand);
    let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast(&mut r, girl);
    cast_at(&mut r, cloudshift, girl);
    // Both enters abilities hit the others; neither hits her.
    assert_eq!(size(&r, dreadmaw), (4, 4));
    assert_eq!(size(&r, girl), (4, 4));

    cast_at(&mut r, murder, wurm);
    // Two delayed abilities trigger; one of them spares her.
    assert_eq!(size(&r, dreadmaw), (2, 2));
    assert_eq!(size(&r, girl), (3, 3));
}

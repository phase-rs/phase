//! Hog-Monkey Rampage, cast to resolution through the real pipeline.
//!
//! "Choose target creature you control and target creature an opponent controls.
//! Put a +1/+1 counter on the creature you control if it has power 4 or greater.
//! Then those creatures fight each other."
//!
//! "It" is the creature you control, the first declared target (CR 608.2c), and its
//! power is read once, as the instruction is applied (CR 608.2h). Boards where only
//! the opponent's creature has power 4 or greater separate that reading from one of
//! the most recently declared target.

use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CastCommit, GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use StackResolutionOutcome::{AllTargetsIllegal, Resolved};

use crate::support::{assert_complete, p1p1};

const HOG_MONKEY_RAMPAGE: &str = "Choose target creature you control and target creature an \
opponent controls. Put a +1/+1 counter on the creature you control if it has power 4 or greater. \
Then those creatures fight each other. (Each deals damage equal to its power to the other.)";

/// Toughness that keeps both fighters alive, so counters and damage stay readable.
const TOUGHNESS: i32 = 20;

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    mine: ObjectId,
    opp: ObjectId,
    /// The mono-coloured instants asked for, in order, each with its mana value
    /// floating in that colour.
    responses: Vec<ObjectId>,
}

fn mana(n: usize, ty: ManaType) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ty, ObjectId(0), false, vec![]))
        .collect()
}

fn board(mine_power: i32, opp_power: i32, responses: &[(PlayerId, &str, ManaType)]) -> Board {
    let db = crate::support::shared_card_db().expect("committed printed-card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario
        .add_creature(P0, "Mine", mine_power, TOUGHNESS)
        .id();
    let opp = scenario.add_creature(P1, "Opp", opp_power, TOUGHNESS).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Hog-Monkey Rampage", true, HOG_MONKEY_RAMPAGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::RedGreen],
            generic: 1,
        })
        .id();
    scenario.with_mana_pool(P0, mana(2, ManaType::Green));
    let responses = responses
        .iter()
        .map(|&(player, name, ty)| {
            let face = db.get_face_by_name(name).expect("card is in the fixture");
            let cost = face.mana_cost.mana_value() as usize;
            scenario.with_mana_pool(player, mana(cost, ty));
            scenario.add_real_card(player, name, Zone::Hand, db)
        })
        .collect();
    Board {
        runner: scenario.build(),
        spell,
        mine,
        opp,
        responses,
    }
}

fn reports(events: &[GameEvent], entry: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == entry => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

/// Resolve the top of the stack, which must be `response`, leaving the Rampage waiting.
fn resolve_response(commit: &mut CastCommit<'_>, response: ObjectId) {
    commit.act(GameAction::PassPriority).unwrap();
    let result = commit.act(GameAction::PassPriority).unwrap();
    assert_eq!(reports(&result.events, response), [Resolved]);
}

/// P1 answers the committed Rampage with `response`, which resolves first (CR 117.4).
fn respond(commit: &mut CastCommit<'_>, response: ObjectId, target: ObjectId) {
    if matches!(
        commit.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ) {
        commit.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        commit.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    commit.cast(response).target_object(target).commit();
    resolve_response(commit, response);
}

fn power(commit: &CastCommit<'_>, id: ObjectId) -> Option<i32> {
    commit.state().objects[&id].power(Reader::Outside)
}

/// The Rampage left the stack with exactly `outcome` and nothing is left pending.
fn assert_finished(done: &Outcome, spell: ObjectId, outcome: StackResolutionOutcome) {
    assert_eq!(reports(done.events(), spell), [outcome]);
    assert_eq!(done.zone_of(spell), Zone::Graveyard);
    assert_complete(done.state());
}

/// CR 608.2c + CR 122.1a + CR 701.14a: a 4-power creature you control gets the counter
/// before the fight and deals 5. The opponent's 2-power creature is not what "it" names.
#[test]
fn four_power_creature_you_control_gets_the_counter_then_fights() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        ..
    } = board(4, 2, &[]);
    let done = runner.cast(spell).target_objects(&[mine, opp]).resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(p1p1(done.state(), mine), 1);
    assert_eq!(p1p1(done.state(), opp), 0);
    assert_eq!(done.damage_marked(opp), 5);
    assert_eq!(done.damage_marked(mine), 2);
}

/// CR 608.2c: a 3-power creature you control gets nothing, even though the opponent's
/// creature has power 5. The fight is not conditional and still happens.
#[test]
fn the_opponents_power_never_satisfies_the_condition() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        ..
    } = board(3, 5, &[]);
    let done = runner.cast(spell).target_objects(&[mine, opp]).resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(p1p1(done.state(), mine), 0);
    assert_eq!(p1p1(done.state(), opp), 0);
    assert_eq!(done.damage_marked(opp), 3);
    assert_eq!(done.damage_marked(mine), 5);
}

/// CR 608.2h: power is read as the spell resolves. Giant Growth in response makes a
/// 2-power creature a 5-power one, so it gets the counter and deals 6.
#[test]
fn a_pump_in_response_turns_the_condition_on() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(2, 1, &[(P0, "Giant Growth", ManaType::Green)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    // CR 117.3c: the caster keeps priority, so P0 responds without passing first.
    commit.cast(responses[0]).target_object(mine).commit();
    resolve_response(&mut commit, responses[0]);
    assert_eq!(power(&commit, mine), Some(5));
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(p1p1(done.state(), mine), 1);
    assert_eq!(p1p1(done.state(), opp), 0);
    assert_eq!(done.damage_marked(opp), 6);
    assert_eq!(done.damage_marked(mine), 1);
}

/// CR 608.2h: Disfigure in response makes a 5-power creature a 3-power one, so it gets no
/// counter. The opponent's 6-power creature would pass the test if it were the one read.
#[test]
fn a_shrink_in_response_turns_the_condition_off() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(5, 6, &[(P1, "Disfigure", ManaType::Black)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], mine);
    assert_eq!(power(&commit, mine), Some(3));
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(p1p1(done.state(), mine), 0);
    assert_eq!(p1p1(done.state(), opp), 0);
    assert_eq!(done.damage_marked(opp), 3);
    assert_eq!(done.damage_marked(mine), 6);
}

/// CR 701.14b: with the creature you control in its owner's hand, no fight happens and
/// the opponent's 5-power creature is left as it was.
#[test]
fn bouncing_the_creature_you_control_leaves_the_other_untouched() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(4, 5, &[(P1, "Unsummon", ManaType::Blue)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], mine);
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(done.zone_of(mine), Zone::Hand);
    assert_eq!(done.zone_of(opp), Zone::Battlefield);
    assert_eq!(p1p1(done.state(), opp), 0);
    assert_eq!(done.damage_marked(opp), 0);
}

/// CR 608.2b + CR 701.14b: Ray of Command makes the 4-power creature you control an
/// illegal target that is still on the battlefield. It gets no counter, neither does the
/// opponent's 5-power creature, and they don't fight.
#[test]
fn a_creature_stolen_in_response_gets_no_counter_and_does_not_fight() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(4, 5, &[(P1, "Ray of Command", ManaType::Blue)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], mine);
    assert_eq!(commit.state().objects[&mine].controller, P1);
    assert_eq!(power(&commit, mine), Some(4));
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    for creature in [mine, opp] {
        assert_eq!(done.zone_of(creature), Zone::Battlefield);
        assert_eq!(p1p1(done.state(), creature), 0);
        assert_eq!(done.damage_marked(creature), 0);
    }
}

/// CR 702.11b + CR 608.2b + CR 701.14b: Snakeskin Veil makes the opponent's creature an
/// illegal target that is still on the battlefield. The creature you control keeps its
/// counter and no damage is dealt.
#[test]
fn hexproof_on_the_opponents_creature_stops_only_the_fight() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(4, 2, &[(P1, "Snakeskin Veil", ManaType::Green)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], opp);
    assert!(has_keyword(
        &commit.state().objects[&opp],
        &Keyword::Hexproof
    ));
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(p1p1(done.state(), mine), 1);
    assert_eq!(
        p1p1(done.state(), opp),
        1,
        "Snakeskin Veil's own counter only"
    );
    assert_eq!(done.damage_marked(mine), 0);
    assert_eq!(done.damage_marked(opp), 0);
}

/// CR 608.2b + CR 701.14b: with the opponent's creature gone, the creature you control
/// still gets its counter and has nothing to fight.
#[test]
fn bouncing_the_opponents_creature_still_gives_the_counter() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(4, 2, &[(P1, "Unsummon", ManaType::Blue)]);
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], opp);
    let done = commit.resolve();

    assert_finished(&done, spell, Resolved);
    assert_eq!(done.zone_of(opp), Zone::Hand);
    assert_eq!(done.zone_of(mine), Zone::Battlefield);
    assert_eq!(p1p1(done.state(), mine), 1);
    assert_eq!(done.damage_marked(mine), 0);
}

/// CR 608.2b: with both targets gone the spell doesn't resolve.
#[test]
fn bouncing_both_creatures_stops_the_spell_from_resolving() {
    let Board {
        mut runner,
        spell,
        mine,
        opp,
        responses,
    } = board(
        4,
        2,
        &[
            (P1, "Unsummon", ManaType::Blue),
            (P1, "Unsummon", ManaType::Blue),
        ],
    );
    let mut commit = runner.cast(spell).target_objects(&[mine, opp]).commit();
    respond(&mut commit, responses[0], mine);
    respond(&mut commit, responses[1], opp);
    let done = commit.resolve();

    assert_finished(&done, spell, AllTargetsIllegal);
    for creature in [mine, opp] {
        assert_eq!(done.zone_of(creature), Zone::Hand);
        assert_eq!(p1p1(done.state(), creature), 0);
        assert_eq!(done.damage_marked(creature), 0);
    }
}

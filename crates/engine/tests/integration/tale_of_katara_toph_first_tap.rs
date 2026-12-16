//! Tale of Katara and Toph: Creatures you control have "Whenever this creature
//! becomes tapped for the first time during each of your turns, put a +1/+1
//! counter on it."
//!
//! "For the first time during each of your turns" is part of the trigger event
//! (CR 603.2), not an intervening "if" (CR 603.4). It is lowered to an own-turn
//! gate (`OnlyDuringYourTurn`, CR 109.5 "your") plus the tapped object's tap
//! history this turn as an event-time condition. The history counts every tap of
//! that object (CR 701.26a), so a tap before the ability existed still counts,
//! and a creature that changes zones is a new object with no tap history
//! (CR 400.7).
//!
//! Each test drives the real cast, combat and trigger pipeline from verbatim
//! Oracle text. Twiddle and Cloudshift are the tap/untap and blink effects.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const TALE: &str = "Creatures you control have \"Whenever this creature becomes tapped for the first time during each of your turns, put a +1/+1 counter on it.\"";
const TWIDDLE: &str = "You may tap or untap target artifact, creature, or land.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const CAT_COLLECTOR: &str = "When this creature enters, create a Food token. (It's an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\nWhenever you gain life for the first time during each of your turns, create a 1/1 white Cat creature token.";
const DAZZLING_ANGEL: &str =
    "Flying\nWhenever another creature you control enters, you gain 1 life.";

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Add `count` copies of Twiddle to `player`'s hand.
fn twiddles(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(player, "Twiddle", true, TWIDDLE)
                .id()
        })
        .collect()
}

/// Cast Twiddle on `target`, accept its "you may", choose the `branch`
/// ("tap" or "untap"), then resolve everything it triggered.
fn twiddle(runner: &mut GameRunner, twiddle: ObjectId, target: ObjectId, branch: &str) {
    runner
        .cast(twiddle)
        .target_object(target)
        .commit()
        .stop_at_optional()
        .resolve();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting Twiddle's may must be legal");
    let WaitingFor::ChooseOneOfBranch { branches, .. } = &runner.state().waiting_for else {
        panic!(
            "Twiddle must offer tap or untap, got {:?}",
            runner.state().waiting_for
        );
    };
    let index = branches
        .iter()
        .position(|candidate| candidate.description.as_deref() == Some(branch))
        .unwrap_or_else(|| panic!("Twiddle must offer a {branch} branch"));
    runner
        .act(GameAction::ChooseBranch { index })
        .expect("choosing a Twiddle branch must be legal");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&target].tapped,
        branch == "tap",
        "reach guard: Twiddle must have {branch}ped the target"
    );
    assert_settled(runner);
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "completion: the stack must be empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "completion: the game must rest at priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority (declaring no attackers or blockers) until `stop` holds.
fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        if stop(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: Vec::new(),
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
            other => panic!("unexpected prompt while driving: {other:?}"),
        };
        runner.act(action).expect("driver action accepted");
    }
    panic!("stop condition never held");
}

/// CR 603.2 + CR 701.26a: the first tap of a creature you control during your
/// turn puts a +1/+1 counter on it; a second tap the same turn does not.
/// Reverting the qualifier's lowering makes the second tap trigger too (2).
#[test]
fn second_tap_in_the_same_turn_puts_no_counter() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 3);
    let mut runner = scenario.build();

    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "reach guard: the first tap of the turn must put a counter"
    );
    twiddle(&mut runner, spells[1], bears, "untap");
    twiddle(&mut runner, spells[2], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the second tap in the same turn must not put another counter"
    );
}

/// CR 603.2 + CR 701.26a: a tap from being declared as an attacker (emitted by
/// combat, not by a tap effect) is the creature's first tap, and a later tap the
/// same turn does not trigger again.
#[test]
fn attack_tap_is_the_first_tap_of_the_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 2);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bears, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("DeclareAttackers should succeed");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&bears].tapped,
        "reach guard: attacking taps the creature"
    );
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the attack tap is the first tap of the turn and must put a counter"
    );
    assert_settled(&runner);

    twiddle(&mut runner, spells[0], bears, "untap");
    twiddle(&mut runner, spells[1], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "a tap after the attack tap is not the first and must not put a counter"
    );
}

/// CR 109.5 + CR 603.2: "your turns" are the turns of the creature's controller.
/// A tap during an opponent's turn does not trigger and spends nothing, so the
/// creature's first tap in its controller's next turn still puts a counter.
/// Reverting the lowering makes the opponent-turn tap put a counter.
#[test]
fn opponent_turn_tap_does_not_trigger_and_spends_nothing() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        scenario.add_card_to_library_top(P0, "Island");
        scenario.add_card_to_library_top(P1, "Island");
    }
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let opponent_twiddle = twiddles(&mut scenario, P1, 1)[0];
    let own_twiddle = twiddles(&mut scenario, P0, 1)[0];
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    drive_until(&mut runner, |state| {
        state.turn_number == turn + 1
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1)
    });
    assert_eq!(runner.state().active_player, P1, "reach guard: P1's turn");
    twiddle(&mut runner, opponent_twiddle, bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        0,
        "a tap during an opponent's turn must not put a counter"
    );

    drive_until(&mut runner, |state| {
        state.turn_number == turn + 2
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    assert!(
        !runner.state().objects[&bears].tapped,
        "reach guard: P0's untap step untapped the creature"
    );
    twiddle(&mut runner, own_twiddle, bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the first tap in its controller's next turn must put a counter"
    );
}

/// CR 603.2 + CR 701.26a: "for the first time" reads the creature's tap history
/// this turn, not how often the ability fired. A creature tapped before Tale of
/// Katara and Toph was on the battlefield has already been tapped this turn, so
/// its next tap is not the first. (Tale has no ruling; this mirrors the printed
/// rulings for the same qualifier on Cat Collector and Attended Healer.)
#[test]
fn tap_before_the_grant_counts_as_the_first() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tale = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Tale of Katara and Toph", TALE)
        .id();
    let tapped_early = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let untouched = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 4);
    let mut runner = scenario.build();

    twiddle(&mut runner, spells[0], tapped_early, "tap");
    runner.cast(tale).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&tale].zone,
        Zone::Battlefield,
        "reach guard: Tale of Katara and Toph resolved"
    );
    twiddle(&mut runner, spells[1], tapped_early, "untap");
    twiddle(&mut runner, spells[2], tapped_early, "tap");
    assert_eq!(
        plus_counters(&runner, tapped_early),
        0,
        "a creature tapped before the grant existed is not tapped for the first time"
    );

    // Reach guard: the grant is live, so a creature not yet tapped this turn
    // gets its counter.
    twiddle(&mut runner, spells[3], untouched, "tap");
    assert_eq!(
        plus_counters(&runner, untouched),
        1,
        "reach guard: the first tap of an untapped creature puts a counter"
    );
}

/// Two Tales grant two instances of the ability; each fires once on the first
/// tap and neither fires on the second. Reverting the lowering gives 4.
#[test]
fn two_tales_trigger_twice_on_the_first_tap_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 3);
    let mut runner = scenario.build();

    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        2,
        "each granted instance triggers on the first tap"
    );
    twiddle(&mut runner, spells[1], bears, "untap");
    twiddle(&mut runner, spells[2], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        2,
        "neither granted instance triggers on the second tap"
    );
}

/// CR 400.7: a creature that leaves and returns is a new object with no tap
/// history, so its first tap after the blink is its first this turn, and its
/// second tap after the blink is not. Reverting the zone-change retirement of
/// the tap history makes the first post-blink tap read as a later tap (0);
/// reverting the lowering makes the second post-blink tap trigger (2).
#[test]
fn blinked_creature_is_a_new_object_with_no_tap_history() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let spells = twiddles(&mut scenario, P0, 4);
    let mut runner = scenario.build();

    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "reach guard: the pre-blink first tap puts a counter"
    );

    let before = runner.state().objects[&bears].incarnation;
    runner.cast(cloudshift).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_ne!(
        runner.state().objects[&bears].incarnation,
        before,
        "reach guard: Cloudshift returned the creature as a new object"
    );
    assert_eq!(
        plus_counters(&runner, bears),
        0,
        "reach guard: the counter left with the old object"
    );
    assert!(
        !runner.state().objects[&bears].tapped,
        "reach guard: the new object entered untapped"
    );
    assert_settled(&runner);

    twiddle(&mut runner, spells[1], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the new object's first tap must put a counter"
    );
    twiddle(&mut runner, spells[2], bears, "untap");
    twiddle(&mut runner, spells[3], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the new object's second tap must not put another counter"
    );
}

/// Cat Collector's "for the first time during each of your turns" life-gain
/// trigger has no first-life-gain history to read, so it is an honest strict
/// failure. With Dazzling Angel it no longer loops (Cat token -> Angel -> life
/// gain -> Cat token ...): the Angel gains 1 life when Cat Collector enters and
/// the stack drains with no Cat token.
#[test]
fn cat_collector_with_dazzling_angel_does_not_loop() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Dazzling Angel", 2, 3, DAZZLING_ANGEL);
    let cat_collector = scenario
        .add_creature_to_hand_from_oracle(P0, "Cat Collector", 2, 2, CAT_COLLECTOR)
        .id();
    let mut runner = scenario.build();
    let life_before = runner.life(P0);

    runner.cast(cat_collector).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&cat_collector].zone,
        Zone::Battlefield,
        "reach guard: Cat Collector resolved"
    );
    assert_eq!(
        runner.life(P0),
        life_before + 1,
        "reach guard: Dazzling Angel's trigger gained 1 life"
    );
    let names = runner.battlefield_names();
    assert!(
        names.iter().any(|name| name == "Food"),
        "reach guard: Cat Collector's enters trigger made a Food, got {names:?}"
    );
    assert!(
        !names.iter().any(|name| name == "Cat"),
        "the fenced life-gain trigger must make no Cat token, got {names:?}"
    );
    assert_settled(&runner);
}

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

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::BackFaceData;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::transform::transform_permanent;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::LEGACY_INCARNATION;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::ManaColor;
use engine::types::mana::ManaType;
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
        .counters(Reader::Outside)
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
    twiddle_without_draining(runner, twiddle, target, branch);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&target].tapped,
        branch == "tap",
        "reach guard: Twiddle must have {branch}ped the target"
    );
    assert_settled(runner);
}

/// Cast Twiddle on `target` and resolve it alone, choosing the `branch`; any
/// ability it triggers stays on the stack.
fn twiddle_without_draining(
    runner: &mut GameRunner,
    twiddle: ObjectId,
    target: ObjectId,
    branch: &str,
) {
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
    assert_eq!(
        runner.state().objects[&target].tapped,
        branch == "tap",
        "reach guard: Twiddle must have {branch}ped the target"
    );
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

/// CR 603.2 + CR 603.4: the first-tap qualifier is part of the trigger event,
/// not an intervening "if", so it is not checked again on resolution. With the
/// first tap's trigger still on the stack, the creature is untapped and tapped
/// again: the second tap triggers nothing, and the pending first trigger still
/// puts its counter. Rechecking the qualifier on resolution would read the
/// second tap and put no counter.
#[test]
fn pending_first_tap_trigger_resolves_after_a_second_tap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 3);
    let mut runner = scenario.build();

    twiddle_without_draining(&mut runner, spells[0], bears, "tap");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Twiddle finished resolving, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: the first tap put exactly Tale's trigger on the stack"
    );
    assert_eq!(runner.state().stack[0].source_id, bears);
    assert_eq!(
        plus_counters(&runner, bears),
        0,
        "the trigger has not resolved"
    );

    twiddle_without_draining(&mut runner, spells[1], bears, "untap");
    twiddle_without_draining(&mut runner, spells[2], bears, "tap");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the second tap adds no trigger; the first is still pending"
    );
    let incarnation = runner.state().objects[&bears].incarnation;
    assert_eq!(
        runner
            .state()
            .object_tap_count_this_turn
            .get(&ObjectIncarnationRef::of(bears, incarnation)),
        Some(&2),
        "reach guard: the creature has become tapped twice this turn"
    );

    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the pending first-tap trigger still puts its counter"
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

// ---------------------------------------------------------------------------
// F1: a tap and a blink in the same resolution (Shiva, Warden of Ice's Cold
// Snap). Verbatim Oracle text from data/card-data.json.
// ---------------------------------------------------------------------------

const JILL_FRONT: &str = "When Jill enters, return up to one other target nonland permanent to its owner's hand.\n{3}{U}{U}, {T}: Exile Jill, then return it to the battlefield transformed under its owner's control. Activate only as a sorcery.";
const SHIVA_BACK: &str = "(As this Saga enters and after your draw step, add a lore counter.)\nI, II — Mesmerize — Target creature can't be blocked this turn.\nIII — Cold Snap — Tap all lands your opponents control. Exile Shiva, then return it to the battlefield (front face up).";
const ACT_OF_AGGRESSION: &str = "({R/P} can be paid with either {R} or 2 life.)\nGain control of target creature an opponent controls until end of turn. Untap that creature. It gains haste until end of turn.";
const ASHAYA: &str = "Ashaya's power and toughness are each equal to the number of lands you control.\nNontoken creatures you control are Forest lands in addition to their other types. (They're still affected by summoning sickness.)";

/// The printed back face, Shiva, Warden of Ice (4/5 Legendary Enchantment
/// Creature — Saga Elemental), parsed from its verbatim Oracle text.
fn shiva_back_face() -> BackFaceData {
    let parsed = parse_oracle_text(
        SHIVA_BACK,
        "Shiva, Warden of Ice",
        &[],
        &["Enchantment".to_string(), "Creature".to_string()],
        &["Saga".to_string(), "Elemental".to_string()],
    );
    let mut card_types = CardType::default();
    card_types.supertypes.push(Supertype::Legendary);
    card_types
        .core_types
        .extend([CoreType::Enchantment, CoreType::Creature]);
    card_types
        .subtypes
        .extend(["Saga".to_string(), "Elemental".to_string()]);
    BackFaceData {
        name: "Shiva, Warden of Ice".to_string(),
        power: Some(4),
        toughness: Some(5),
        card_types,
        trigger_definitions: parsed.triggers.into(),
        replacement_definitions: parsed.replacements.into(),
        color: vec![ManaColor::Blue, ManaColor::Red],
        ..Default::default()
    }
}

struct ColdSnapBoard {
    runner: GameRunner,
    jill: ObjectId,
    twiddle: ObjectId,
    act_of_aggression: ObjectId,
}

/// P0 controls Tale of Katara and Toph and Shiva, Warden of Ice (transformed
/// Jill, Shiva's Dominant) with two lore counters; P1 controls Ashaya, Soul of
/// the Wild and holds Act of Aggression. P0's next precombat main adds the
/// third lore counter (CR 714.3c) and chapter III triggers under P0 (CR 603.3a).
fn cold_snap_board() -> ColdSnapBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest"]);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let jill = scenario
        .add_creature(P0, "Jill, Shiva's Dominant", 2, 2)
        .as_legendary()
        .from_oracle_text(JILL_FRONT)
        .id();
    scenario.add_creature_from_oracle(P1, "Ashaya, Soul of the Wild", 0, 0, ASHAYA);
    let act_of_aggression = scenario
        .add_spell_to_hand_from_oracle(P1, "Act of Aggression", true, ACT_OF_AGGRESSION)
        .id();
    let twiddle = twiddles(&mut scenario, P0, 1)[0];
    let mut runner = scenario.build();

    let mut events = Vec::new();
    {
        let state = runner.state_mut();
        state.objects.get_mut(&jill).unwrap().back_face = Some(shiva_back_face());
        transform_permanent(state, jill, &mut events).expect("Jill transforms into Shiva");
        state
            .objects
            .get_mut(&jill)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Lore, 2);
        // Park in P0's upkeep so the walk to precombat main adds lore III.
        state.turn_number = 2;
        state.active_player = P0;
        state.phase = Phase::Upkeep;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }
    assert_eq!(
        runner.state().objects[&jill].name,
        "Shiva, Warden of Ice",
        "reach guard: Jill is transformed into Shiva"
    );
    ColdSnapBoard {
        runner,
        jill,
        twiddle,
        act_of_aggression,
    }
}

/// Walk to P0's precombat main (chapter III triggers), let P1 respond with Act
/// of Aggression on Shiva, then resolve chapter III. Returns the stack sources
/// (by name) present once chapter III has resolved and its follow-up triggers
/// are on the stack, before any of them resolves. Jill's enters trigger
/// ("up to one other target") is answered with no target.
fn cold_snap_after_act_of_aggression(board: &mut ColdSnapBoard) -> (u64, Vec<String>) {
    let runner = &mut board.runner;
    let jill = board.jill;
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(
        runner.state().objects[&jill]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(3),
        "reach guard: P0's precombat main added the third lore counter"
    );
    assert_eq!(
        runner.stack_names(),
        ["Shiva, Warden of Ice"],
        "reach guard: chapter III is on the stack"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with chapter III on the stack");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "reach guard: P1 holds priority, got {:?}",
        runner.state().waiting_for
    );
    // CR 603.3a: chapter III stays P0's though P1 takes Shiva in response.
    let _ = runner
        .cast(board.act_of_aggression)
        .target_object(jill)
        .commit();
    runner.resolve_top();
    let shiva = &runner.state().objects[&jill];
    assert_eq!(
        shiva.controller, P1,
        "reach guard: P1 gained control of Shiva"
    );
    assert!(
        shiva.card_types.core_types.contains(&CoreType::Land),
        "reach guard: Ashaya makes Shiva a land P1 controls"
    );
    assert!(!shiva.tapped, "reach guard: Shiva is untapped");
    assert_eq!(runner.stack_names(), ["Shiva, Warden of Ice"]);
    let old_incarnation = shiva.incarnation;

    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    let mut stack_after = None;
    for _ in 0..32 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget { target: None })
                    .expect("Jill's enters trigger may choose no target");
            }
            WaitingFor::Priority { .. } => {
                stack_after = Some(runner.stack_names());
                break;
            }
            other => panic!("unexpected prompt after chapter III: {other:?}"),
        }
    }
    let stack_after = stack_after.expect("chapter III settles at priority");
    (old_incarnation, stack_after)
}

/// CR 400.7 + CR 603.2: Cold Snap taps Shiva (a land P1 controls) and then
/// exiles and returns it in the same resolution. The tap belongs to the old
/// object, so the returned Jill has no tap history: chapter III puts no counter
/// on Jill and her first tap afterwards puts one. Keying the tap history by
/// storage id alone makes Jill's first tap read as her second (0 counters);
/// letting the old object's tap match Jill's own granted trigger puts a counter
/// on her at chapter III.
#[test]
fn tap_and_blink_in_one_resolution_leaves_the_returned_creature_a_first_tap() {
    let mut board = cold_snap_board();
    let (old_incarnation, stack_after) = cold_snap_after_act_of_aggression(&mut board);
    let jill = board.jill;
    let twiddle_id = board.twiddle;
    let runner = &mut board.runner;
    let returned = &runner.state().objects[&jill];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(
        returned.name, "Jill, Shiva's Dominant",
        "reach guard: front face up"
    );
    assert_eq!(
        returned.controller, P0,
        "reach guard: Jill returns under her owner"
    );
    assert_ne!(
        returned.incarnation, old_incarnation,
        "reach guard: Jill is a new object"
    );
    assert!(!returned.tapped, "reach guard: Jill entered untapped");
    let new_incarnation = returned.incarnation;
    let taps = &runner.state().object_tap_count_this_turn;
    assert_eq!(
        taps.get(&ObjectIncarnationRef::of(jill, old_incarnation)),
        Some(&1),
        "reach guard: Cold Snap tapped Shiva, the old object"
    );
    assert_eq!(
        taps.get(&ObjectIncarnationRef::of(jill, new_incarnation)),
        None,
        "the returned Jill has no tap history"
    );
    assert_eq!(
        stack_after,
        ["Jill, Shiva's Dominant"],
        "only Jill's enters trigger is pending: the old object's tap triggers nothing for her"
    );
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(
        plus_counters(runner, jill),
        0,
        "the old object's tap must not put a counter on the returned Jill"
    );
    let names = runner.battlefield_names();
    assert!(
        names.iter().any(|name| name == "Ashaya, Soul of the Wild")
            && names.iter().any(|name| name == "Tale of Katara and Toph"),
        "Jill's enters trigger chose no target: nothing left the battlefield, got {names:?}"
    );

    twiddle(runner, twiddle_id, jill, "tap");
    assert_eq!(
        plus_counters(runner, jill),
        1,
        "the returned Jill's first tap must put a counter"
    );
}

// ---------------------------------------------------------------------------
// F2: an undone manual mana tap is withdrawn from the tap history.
// ---------------------------------------------------------------------------

/// P0's precombat main with a real Dryad Arbor (controlled since the turn
/// began) and Tale of Katara and Toph in hand.
fn arbor_board(twiddle_count: usize) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tale = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Tale of Katara and Toph", TALE)
        .id();
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Battlefield, card_db());
    let spells = twiddles(&mut scenario, P0, twiddle_count);
    (scenario.build(), tale, arbor, spells)
}

fn card_db() -> &'static CardDatabase {
    crate::support::shared_card_db().expect("integration card fixture must load")
}

fn live_tap_count(runner: &GameRunner, object: ObjectId) -> Option<u32> {
    let incarnation = runner.state().objects[&object].incarnation;
    runner
        .state()
        .object_tap_count_this_turn
        .get(&ObjectIncarnationRef::of(object, incarnation))
        .copied()
}

/// Tap Dryad Arbor for {G} with its own mana ability and check the engine
/// offers the undo.
fn tap_arbor_for_mana(runner: &mut GameRunner, arbor: ObjectId) {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == arbor)
        .expect("Dryad Arbor's {T}: Add {G} is offered");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Dryad Arbor taps for mana");
    assert!(runner.state().objects[&arbor].tapped, "reach guard: tapped");
    assert!(
        runner
            .state()
            .lands_tapped_for_mana
            .get(&P0)
            .is_some_and(|tapped| tapped.contains(&arbor)),
        "reach guard: the engine recorded the undoable mana tap"
    );
}

/// Cast Tale of Katara and Toph, then attack with Dryad Arbor.
fn cast_tale_and_attack_with(runner: &mut GameRunner, tale: ObjectId, arbor: ObjectId) {
    runner.cast(tale).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&tale].zone,
        Zone::Battlefield,
        "reach guard: Tale of Katara and Toph resolved"
    );
    runner.advance_to_combat();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(arbor, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Dryad Arbor attacks");
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&arbor].tapped,
        "reach guard: attacking tapped Dryad Arbor (CR 508.1f)"
    );
}

/// CR 603.2: undoing a manual mana tap reverses the tap, so it is
/// no longer in the creature's tap history. Dryad Arbor's attack is then its
/// first tap of the turn and Tale's granted trigger puts a counter on it.
/// Leaving the undone tap in the history makes the attack read as the second
/// tap (0 counters).
#[test]
fn undone_mana_tap_leaves_the_first_tap_available() {
    let (mut runner, tale, arbor, _) = arbor_board(0);
    tap_arbor_for_mana(&mut runner, arbor);
    assert_eq!(
        live_tap_count(&runner, arbor),
        Some(1),
        "reach guard: the mana tap is in Dryad Arbor's tap history"
    );
    runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .expect("the mana tap is undone");
    assert!(
        !runner.state().objects[&arbor].tapped,
        "reach guard: untapped"
    );
    assert_eq!(
        live_tap_count(&runner, arbor),
        None,
        "the undone tap is withdrawn from the tap history"
    );

    cast_tale_and_attack_with(&mut runner, tale, arbor);
    assert_eq!(
        plus_counters(&runner, arbor),
        1,
        "the attack is Dryad Arbor's first tap of the turn"
    );
}

/// CR 603.2: the undo withdraws only the tap it reverses. A real
/// earlier tap (Twiddle) stays in the history, so the attack after the undo is
/// not the first tap and puts no counter.
#[test]
fn undone_mana_tap_keeps_a_real_earlier_tap() {
    let (mut runner, tale, arbor, spells) = arbor_board(2);
    twiddle(&mut runner, spells[0], arbor, "tap");
    twiddle(&mut runner, spells[1], arbor, "untap");
    tap_arbor_for_mana(&mut runner, arbor);
    assert_eq!(
        live_tap_count(&runner, arbor),
        Some(2),
        "reach guard: the Twiddle tap and the mana tap"
    );
    runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .expect("the mana tap is undone");
    assert_eq!(
        live_tap_count(&runner, arbor),
        Some(1),
        "only the undone tap is withdrawn"
    );

    cast_tale_and_attack_with(&mut runner, tale, arbor);
    assert_eq!(
        plus_counters(&runner, arbor),
        0,
        "the earlier Twiddle tap was the first tap of the turn"
    );
}

/// A save written before the tap history was keyed by incarnation loads its
/// entries under `LEGACY_INCARNATION`. Undoing a mana tap recorded there
/// withdraws the legacy entry; a live entry is preferred when both exist; with
/// neither, the undo is refused and nothing changes.
#[test]
fn mana_tap_undo_withdraws_a_legacy_save_entry() {
    let legacy = |arbor| ObjectIncarnationRef::of(arbor, LEGACY_INCARNATION);

    // Legacy entry only: it is the tap that is withdrawn.
    let (mut runner, _, arbor, _) = arbor_board(0);
    tap_arbor_for_mana(&mut runner, arbor);
    let live = ObjectIncarnationRef::of(arbor, runner.state().objects[&arbor].incarnation);
    let taps = &mut runner.state_mut().object_tap_count_this_turn;
    let count = taps.remove(&live).expect("reach guard: the live entry");
    taps.insert(legacy(arbor), count);
    runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .expect("the legacy-keyed tap is undone");
    assert!(runner.state().object_tap_count_this_turn.is_empty());
    assert!(!runner.state().objects[&arbor].tapped);

    // Both: the live entry is withdrawn and the legacy one kept.
    let (mut runner, _, arbor, _) = arbor_board(0);
    tap_arbor_for_mana(&mut runner, arbor);
    runner
        .state_mut()
        .object_tap_count_this_turn
        .insert(legacy(arbor), 1);
    runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .expect("the live tap is undone");
    assert_eq!(live_tap_count(&runner, arbor), None);
    assert_eq!(
        runner
            .state()
            .object_tap_count_this_turn
            .get(&legacy(arbor)),
        Some(&1)
    );

    // Neither: refused with nothing changed.
    let (mut runner, _, arbor, _) = arbor_board(0);
    tap_arbor_for_mana(&mut runner, arbor);
    runner.state_mut().object_tap_count_this_turn.clear();
    let pool_before = runner.state().players[0].mana_pool.total();
    assert!(runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .is_err());
    assert!(runner.state().objects[&arbor].tapped, "still tapped");
    assert_eq!(runner.state().players[0].mana_pool.total(), pool_before);
}

// ---------------------------------------------------------------------------
// CR 733.1: a cancelled cast or activation is reversed with its taps.
// ---------------------------------------------------------------------------

/// A summary of the tap history and pending triggers, for the cancel probes.
fn cancel_probe(runner: &GameRunner, creature: ObjectId) -> (Option<u32>, bool, bool, usize) {
    (
        live_tap_count(runner, creature),
        runner.state().pending_trigger.is_some(),
        !runner.state().deferred_triggers.is_empty(),
        runner.state().stack.len(),
    )
}

/// P0's precombat main with Tale on the battlefield, a creature to tap, and
/// three Twiddles.
fn convoke_board() -> (GameScenario, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let spells = twiddles(&mut scenario, P0, 3);
    (scenario, bears, spells)
}

/// CR 733.1 + CR 702.51a: cancelling a cast after a convoke tap reverses the
/// whole cast, the tap included: the tap leaves the creature's tap history and
/// triggers nothing. With `earlier_tap`, a real Twiddle tap before the cast
/// stays the creature's first tap, so a later tap puts no counter (withdrawing
/// the convoke tap a second time would erase the Twiddle tap and give one).
fn cancelled_convoke_cast(earlier_tap: bool) {
    let (mut scenario, bears, spells) = convoke_board();
    let stoke = scenario.add_real_card(P0, "Stoke the Flames", Zone::Hand, card_db());
    let mut runner = scenario.build();
    if earlier_tap {
        twiddle(&mut runner, spells[0], bears, "tap");
        twiddle(&mut runner, spells[1], bears, "untap");
        assert_eq!(plus_counters(&runner, bears), 1, "reach guard: first tap");
    }
    let before = live_tap_count(&runner, bears);

    let card_id = runner.state().objects[&stoke].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: stoke,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Stoke the Flames is cast");
    for _ in 0..4 {
        match &runner.state().waiting_for {
            WaitingFor::ManaPayment { .. } => break,
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("P1 is a legal target");
            }
            other => panic!("unexpected prompt before payment: {other:?}"),
        }
    }
    runner
        .act(GameAction::TapForConvoke {
            object_id: bears,
            mana_type: ManaType::Colorless,
        })
        .expect("the creature convokes");
    assert!(runner.state().objects[&bears].tapped, "reach guard: tapped");

    runner
        .act(GameAction::CancelCast)
        .expect("the cast is cancelled");
    let after = cancel_probe(&runner, bears);
    assert!(
        !runner.state().objects[&bears].tapped,
        "the convoke tap is undone"
    );
    assert_eq!(
        after,
        (before, false, false, 0),
        "the cancelled cast leaves no tap history and no trigger"
    );

    twiddle(&mut runner, spells[2], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the creature's first real tap of the turn puts the only counter"
    );
}

#[test]
fn cancelled_convoke_cast_reverses_the_convoke_tap() {
    cancelled_convoke_cast(false);
}

#[test]
fn cancelled_convoke_cast_keeps_a_real_earlier_tap() {
    cancelled_convoke_cast(true);
}

/// CR 733.1 + CR 701.67a: cancelling a waterbend activation (Geyser Leaper)
/// after a creature was tapped to pay for it reverses the tap with the
/// activation: no tap history and no trigger remain, so the creature's next tap
/// is its first of the turn.
#[test]
fn cancelled_waterbend_activation_reverses_the_tap() {
    let (mut scenario, bears, spells) = convoke_board();
    let leaper = scenario.add_real_card(P0, "Geyser Leaper", Zone::Battlefield, card_db());
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let mut runner = scenario.build();
    let index = runner.state().objects[&leaper]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("Geyser Leaper's waterbend ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: leaper,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the waterbend ability is activated");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: payment window, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::TapForConvoke {
            object_id: bears,
            mana_type: ManaType::Colorless,
        })
        .expect("the creature waterbends");
    assert!(runner.state().objects[&bears].tapped, "reach guard: tapped");

    runner
        .act(GameAction::CancelCast)
        .expect("the activation is cancelled");
    assert!(!runner.state().objects[&bears].tapped, "the tap is undone");
    assert_eq!(
        cancel_probe(&runner, bears),
        (None, false, false, 0),
        "the cancelled activation leaves no tap history and no trigger"
    );

    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the creature's next tap is its first of the turn"
    );
}

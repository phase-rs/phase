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
use engine::game::deck_loading::{momir_emblem_ability, DeckEntry};
use engine::game::effects::create_emblem::grant_emblem;
use engine::game::game_object::BackFaceData;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::transform::transform_permanent;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::game::{
    install_card_db, rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{AbilityKind, Effect, TapStateChange, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::{
    BoosterShelf, GameState, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, PlayerDeckPool, WaitingFor,
};
use engine::types::identifiers::LEGACY_INCARNATION;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::ManaColor;
use engine::types::mana::ManaType;
use engine::types::mana::ManaUnit;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use std::sync::Arc;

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

/// CR 603.2: The life gained from the Cat entering creates no further Cat.
#[test]
fn first_life_cat_collector_with_dazzling_angel_does_not_loop() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains"; 4]);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    scenario.add_real_card(P0, "Vedalken Orrery", Zone::Battlefield, card_db());
    scenario.add_creature_from_oracle(P0, "Dazzling Angel", 2, 3, DAZZLING_ANGEL);
    let collector = scenario
        .add_creature_to_hand_from_oracle(P0, "Cat Collector", 3, 2, CAT_COLLECTOR)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{2}{W}"))
        .id();
    let [other, next] =
        [(); 2].map(|_| scenario.add_real_card(P0, "Memnite", Zone::Hand, card_db()));
    let mut runner = scenario.build();
    for (turn, spell, life, cats) in [
        (P0, collector, 22, 1),
        (P1, other, 23, 1),
        (P0, next, 25, 2),
    ] {
        drive_until(&mut runner, |s| {
            s.active_player == turn && s.phase == Phase::PreCombatMain && s.priority_player == P0
        });
        runner.cast(spell).commit();
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_eq!(runner.state().objects[&spell].zone, Zone::Battlefield);
        assert_eq!(runner.life(P0), life);
        let names = runner.battlefield_names();
        assert_eq!(names.iter().filter(|n| *n == "Food Token").count(), 1);
        assert_eq!(names.iter().filter(|n| *n == "Cat Token").count(), cats);
    }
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
/// third lore counter (CR 715.3c) and chapter III triggers under P0 (CR 603.3a).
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
    tap_land_for_mana(runner, arbor);
}

/// Tap `land` for mana with its own {T} mana ability and check the engine
/// offers the undo.
fn tap_land_for_mana(runner: &mut GameRunner, land: ObjectId) {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == land)
        .expect("the land's {T} mana ability is offered");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the land taps for mana");
    assert!(runner.state().objects[&land].tapped, "reach guard: tapped");
    assert!(
        runner
            .state()
            .lands_tapped_for_mana
            .get(&P0)
            .is_some_and(|tapped| tapped.contains(&land)),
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

/// The engine's manual mana undo reverses the tap, so it is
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

/// A manual mana undo withdraws only the tap it reverses. A real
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
/// neither, the undo is refused and nothing changes. A save in the released
/// writer's shape is restored with the tap on the live key, where the undo
/// withdraws it.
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

    // Restored from the released writer's shape: the restore moves the
    // id-keyed tap to Dryad Arbor's live key (it never left the battlefield),
    // and the undo withdraws it there.
    let (mut runner, _, arbor, _) = arbor_board(0);
    tap_arbor_for_mana(&mut runner, arbor);
    let pool_tapped = runner.state().players[0].mana_pool.total();
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");
    let mut runner = restored_runner(&runner, save);
    assert_eq!(live_tap_count(&runner, arbor), Some(1));
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    runner
        .act(GameAction::UntapLandForMana { object_id: arbor })
        .expect("the restored mana tap is undone");
    assert!(runner.state().object_tap_count_this_turn.is_empty());
    assert!(!runner.state().objects[&arbor].tapped);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        pool_tapped - 1,
        "the undo takes the land's mana back out of the pool"
    );
}

// ---------------------------------------------------------------------------
// CR 734.1: a cancelled cast or activation is reversed with its taps.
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

/// CR 734.1 + CR 702.51a: cancelling a cast after a convoke tap reverses the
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

/// CR 734.1 + CR 701.67a: cancelling a waterbend activation (Geyser Leaper)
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

// ---------------------------------------------------------------------------
// CR 400.7 + CR 603.4: restoring a save from the released (v0.145.0) writer,
// which keyed the tap history by object id alone.
// ---------------------------------------------------------------------------

const CAPTAIN_AMERICA: &str = "Captain America, Living Legend";

/// Rewrites every tap-history map in `value` into the released writer's shape:
/// each `"<id>#<incarnation>"` key becomes a bare `"<id>"`, summing the counts
/// of one id (the released writer counted every incarnation of an id under
/// one key). Returns how many maps it rewrote.
fn as_released_v0_145_0_save(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let mut rewritten = 0;
            if let Some(serde_json::Value::Object(tally)) =
                map.get_mut("object_tap_count_this_turn")
            {
                let mut bare = serde_json::Map::new();
                for (key, count) in std::mem::take(tally) {
                    let (id, _incarnation) = key
                        .split_once('#')
                        .expect("reach guard: a current key names its incarnation");
                    let total = bare
                        .get(id)
                        .and_then(serde_json::Value::as_u64)
                        .unwrap_or(0)
                        + count.as_u64().expect("a tap count");
                    bare.insert(id.to_string(), total.into());
                }
                assert!(
                    bare.keys().all(|key| !key.contains('#')),
                    "no incarnation-keyed entry remains"
                );
                *tally = bare;
                rewritten += 1;
            }
            rewritten
                + map
                    .values_mut()
                    .map(as_released_v0_145_0_save)
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => items.iter_mut().map(as_released_v0_145_0_save).sum(),
        _ => 0,
    }
}

/// The game as the released writer would have saved it.
fn released_save(runner: &GameRunner) -> serde_json::Value {
    let mut value =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    assert!(
        as_released_v0_145_0_save(&mut value) >= 1,
        "reach guard: the save carries a tap history"
    );
    value
}

/// The id-keyed count a released-shape save holds for `id`.
fn bare_tap_count(save: &serde_json::Value, id: ObjectId) -> Option<u64> {
    save["state"]["object_tap_count_this_turn"][id.0.to_string()].as_u64()
}

/// Restore `save` through the production persistence path.
fn restore(save: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the released shape decodes")
        .into_game_state()
}

fn restored_runner(original: &GameRunner, save: serde_json::Value) -> GameRunner {
    let mut state = restore(save).expect("the save restores");
    state.state_revision = original.state().state_revision;
    GameRunner::from_state(state)
}

/// Tap-history keys that name no incarnation.
fn legacy_tap_keys(runner: &GameRunner) -> Vec<ObjectIncarnationRef> {
    runner
        .state()
        .object_tap_count_this_turn
        .keys()
        .filter(|key| key.incarnation == LEGACY_INCARNATION)
        .copied()
        .collect()
}

fn tap_count(runner: &GameRunner, object: ObjectIncarnationRef) -> Option<u32> {
    runner
        .state()
        .object_tap_count_this_turn
        .get(&object)
        .copied()
}

/// P0's precombat main with Captain America, Living Legend on the
/// battlefield, `twiddle_count` Twiddles and a Cloudshift in hand.
fn captain_america_board(twiddle_count: usize) -> (GameRunner, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let captain = scenario.add_real_card(P0, CAPTAIN_AMERICA, Zone::Battlefield, card_db());
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let spells = twiddles(&mut scenario, P0, twiddle_count);
    (scenario.build(), captain, spells, cloudshift)
}

/// Asserts Captain America's own trigger for `captain`'s tap is the only
/// thing on the stack.
fn assert_captain_trigger_pending(runner: &GameRunner, captain: ObjectId) {
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: one trigger is pending"
    );
    assert_eq!(runner.state().stack[0].source_id, captain);
    assert!(
        runner.state().objects[&captain].tapped,
        "reach guard: the trigger has not untapped him yet"
    );
}

/// Cloudshift `target`, resolving the spell alone: anything already on the
/// stack stays there. Returns `target`'s departed incarnation.
fn cloudshift(runner: &mut GameRunner, cloudshift: ObjectId, target: ObjectId) -> u64 {
    let before = runner.state().objects[&target].incarnation;
    let below = runner.state().stack.len();
    runner.cast(cloudshift).target_object(target).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        below,
        "reach guard: only Cloudshift resolved"
    );
    let object = &runner.state().objects[&target];
    assert_eq!(object.zone, Zone::Battlefield);
    assert_ne!(
        object.incarnation, before,
        "reach guard: Cloudshift returned a new object"
    );
    assert!(
        runner.state().zone_changes_this_turn.iter().any(|record| {
            record.object_id == target && record.from_zone == Some(Zone::Battlefield)
        }),
        "reach guard: the departure is recorded"
    );
    before
}

/// CR 603.4: the maintainer's witness. Twiddle taps Captain America, Living
/// Legend for the first time this turn and the game is saved with his trigger
/// on the stack. On restore the trigger rechecks "if it's the first time that
/// creature has become tapped this turn" against the saved count of 1 and
/// untaps him, as the same game does without the save. Without the restore
/// repair the count is unreadable and he stays tapped.
#[test]
fn released_save_with_a_pending_first_tap_trigger_untaps_captain_america() {
    // Control arm: no save.
    let (mut control, captain, spells, _) = captain_america_board(1);
    twiddle_without_draining(&mut control, spells[0], captain, "tap");
    assert_captain_trigger_pending(&control, captain);
    control.advance_until_stack_empty();
    assert_settled(&control);
    assert!(
        !control.state().objects[&captain].tapped,
        "reach guard: without a save he untaps"
    );

    let (mut runner, captain, spells, _) = captain_america_board(1);
    twiddle_without_draining(&mut runner, spells[0], captain, "tap");
    assert_captain_trigger_pending(&runner, captain);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, captain), Some(1), "reach guard");

    let mut runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, captain), Some(1));
    assert_captain_trigger_pending(&runner, captain);
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        !runner.state().objects[&captain].tapped,
        "the restored first-tap trigger untaps Captain America"
    );
}

/// CR 603.4: with his first trigger pending, Captain America is untapped and
/// tapped again (no second trigger). The restored count is 2, so the pending
/// trigger's recheck fails and he stays tapped, as without the save. A repair
/// that always restored a count of 1 would untap him.
#[test]
fn released_save_after_a_second_tap_keeps_the_whole_count() {
    let (mut control, captain, spells, _) = captain_america_board(3);
    twiddle_without_draining(&mut control, spells[0], captain, "tap");
    twiddle_without_draining(&mut control, spells[1], captain, "untap");
    twiddle_without_draining(&mut control, spells[2], captain, "tap");
    assert_captain_trigger_pending(&control, captain);
    control.advance_until_stack_empty();
    assert!(
        control.state().objects[&captain].tapped,
        "reach guard: without a save the recheck fails"
    );

    let (mut runner, captain, spells, _) = captain_america_board(3);
    twiddle_without_draining(&mut runner, spells[0], captain, "tap");
    twiddle_without_draining(&mut runner, spells[1], captain, "untap");
    twiddle_without_draining(&mut runner, spells[2], captain, "tap");
    assert_captain_trigger_pending(&runner, captain);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, captain), Some(2), "reach guard");

    let mut runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, captain), Some(2));
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        runner.state().objects[&captain].tapped,
        "the second tap makes the recheck fail"
    );
}

/// CR 400.7: Captain America is blinked, then tapped once with his trigger
/// pending. The id left the battlefield this turn, so continuity proves
/// nothing, but the one counted tap is the one the pending event names: the
/// count goes to the new object and the trigger untaps him.
#[test]
fn released_save_after_a_blink_attributes_the_sole_tap() {
    let (mut runner, captain, spells, shift) = captain_america_board(1);
    cloudshift(&mut runner, shift, captain);
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&captain].entered_battlefield_turn,
        Some(runner.state().turn_number),
        "reach guard: the new object entered this turn"
    );
    twiddle_without_draining(&mut runner, spells[0], captain, "tap");
    assert_captain_trigger_pending(&runner, captain);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, captain), Some(1), "reach guard");

    let mut runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, captain), Some(1));
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        !runner.state().objects[&captain].tapped,
        "the restored first-tap trigger untaps Captain America"
    );
}

/// CR 400.7 + CR 603.4: Captain America is tapped, blinked, and tapped again
/// with the second trigger pending. The released writer counted both objects'
/// taps as one count of 2; the save cannot tell which tap was the new
/// object's, and a first-tap reader is in the game, so the restore is refused.
/// The same game saved in the current format restores.
#[test]
fn released_save_with_taps_of_two_objects_is_refused() {
    let (mut runner, captain, spells, shift) = captain_america_board(2);
    twiddle_without_draining(&mut runner, spells[0], captain, "tap");
    runner.advance_until_stack_empty();
    assert!(
        !runner.state().objects[&captain].tapped,
        "reach guard: his first tap untapped him"
    );
    let first = cloudshift(&mut runner, shift, captain);
    runner.advance_until_stack_empty();
    twiddle_without_draining(&mut runner, spells[1], captain, "tap");
    assert_captain_trigger_pending(&runner, captain);
    assert_eq!(
        tap_count(&runner, ObjectIncarnationRef::of(captain, first)),
        Some(1),
        "reach guard: the departed object's tap"
    );
    assert_eq!(
        live_tap_count(&runner, captain),
        Some(1),
        "reach guard: the new object's tap"
    );

    let current =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    assert!(
        restore(current).is_ok(),
        "reach guard: the current-format save restores"
    );
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, captain), Some(2), "reach guard");
    assert_eq!(
        restore(save).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: captain })
    );
}

/// The same two-object ambiguity with no first-tap reader in the game:
/// Fallowsage's tap trigger has no first-time condition, so nothing can read
/// the count and the save restores with the count dropped.
#[test]
fn released_save_with_taps_of_two_objects_restores_without_a_reader() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sage = scenario.add_real_card(P0, "Fallowsage", Zone::Battlefield, card_db());
    let shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let spells = twiddles(&mut scenario, P0, 2);
    let mut runner = scenario.build();

    twiddle_without_draining(&mut runner, spells[0], sage, "tap");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: Fallowsage triggered"
    );
    cloudshift(&mut runner, shift, sage);
    twiddle_without_draining(&mut runner, spells[1], sage, "tap");
    assert_eq!(
        runner.state().stack.len(),
        2,
        "reach guard: both objects' tap triggers are pending"
    );
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id == sage));
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, sage), Some(2), "reach guard");

    let runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(
        live_tap_count(&runner, sage),
        None,
        "the unreadable count is dropped"
    );
}

/// P0's precombat main with Grizzly Bears, `twiddle_count` Twiddles, a
/// Cloudshift, and Tale of Katara and Toph on the battlefield when `tale`.
fn bears_board(
    tale: bool,
    twiddle_count: usize,
) -> (GameScenario, ObjectId, Vec<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if tale {
        scenario.add_enchantment_from_oracle(P0, "Tale of Katara and Toph", TALE);
    }
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let shift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let spells = twiddles(&mut scenario, P0, twiddle_count);
    (scenario, bears, spells, shift)
}

/// CR 400.7: Bears are tapped, then blinked; nothing is pending. The new
/// object's own count is unknowable from the id-keyed count. With Tale of
/// Katara and Toph granting a first-tap trigger, the restore is refused rather
/// than guessing whether the new object was tapped; without a reader the count
/// is dropped.
#[test]
fn released_save_of_a_blinked_permanent_is_refused_only_with_a_reader() {
    for tale in [true, false] {
        let (scenario, bears, spells, shift) = bears_board(tale, 1);
        let mut runner = scenario.build();
        twiddle(&mut runner, spells[0], bears, "tap");
        cloudshift(&mut runner, shift, bears);
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert!(
            !runner
                .state()
                .lands_tapped_for_mana
                .values()
                .any(|tapped| tapped.contains(&bears)),
            "reach guard: no undoable mana tap"
        );
        let save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");
        if tale {
            assert_eq!(
                restore(save).err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: bears }),
                "Tale's granted first-tap trigger reads the count"
            );
        } else {
            let runner = restored_runner(&runner, save);
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert!(runner.state().object_tap_count_this_turn.is_empty());
        }
    }
}

/// CR 400.7: a count of an object that has left the battlefield, with nothing
/// retained naming its tap, is dropped even with a first-tap reader in the
/// game: every later tap names a later object.
#[test]
fn released_save_drops_the_count_of_a_dead_creature() {
    let (mut scenario, bears, spells, _) = bears_board(true, 1);
    let stoke = scenario.add_real_card(P0, "Stoke the Flames", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 4],
    );
    let mut runner = scenario.build();
    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "reach guard: Tale's counter"
    );
    runner.cast(stoke).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach guard: Stoke the Flames killed the Bears"
    );
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");

    let runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert!(runner.state().object_tap_count_this_turn.is_empty());
}

/// CR 603.2 + CR 701.26a: after a restore, a later tap of a creature already
/// tapped this turn is not its first: Tale of Katara and Toph puts no second
/// counter, and the tap adds to the restored count.
#[test]
fn released_save_keeps_the_first_tap_for_a_later_tap() {
    let (scenario, bears, spells, _) = bears_board(true, 3);
    let mut runner = scenario.build();
    twiddle(&mut runner, spells[0], bears, "tap");
    assert_eq!(plus_counters(&runner, bears), 1, "reach guard: first tap");
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");

    let mut runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, bears), Some(1));
    twiddle(&mut runner, spells[1], bears, "untap");
    twiddle(&mut runner, spells[2], bears, "tap");
    assert_eq!(
        plus_counters(&runner, bears),
        1,
        "the restored first tap makes this tap the second"
    );
    assert_eq!(live_tap_count(&runner, bears), Some(2));
}

/// CR 400.7: Twiddle taps Captain America and, with his trigger pending,
/// Cloudshift blinks him. The one counted tap is the departed object's (the
/// pending event names it), so the count stays with that object, never the
/// new one, and the game ends as it does without the save.
#[test]
fn released_save_keeps_a_departed_object_s_sole_tap_with_it() {
    let play = |save_and_restore: bool| {
        let (mut runner, captain, spells, shift) = captain_america_board(1);
        twiddle_without_draining(&mut runner, spells[0], captain, "tap");
        assert_captain_trigger_pending(&runner, captain);
        let first = cloudshift(&mut runner, shift, captain);
        assert_eq!(runner.state().stack.len(), 1, "reach guard: still pending");
        if save_and_restore {
            let save = released_save(&runner);
            assert_eq!(bare_tap_count(&save, captain), Some(1), "reach guard");
            runner = restored_runner(&runner, save);
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert_eq!(
                tap_count(&runner, ObjectIncarnationRef::of(captain, first)),
                Some(1),
                "the departed object keeps its tap"
            );
            assert_eq!(live_tap_count(&runner, captain), None);
        }
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        (
            runner.state().objects[&captain].tapped,
            runner.state().object_tap_count_this_turn.clone(),
        )
    };
    assert_eq!(play(true), play(false));
}

/// P0's precombat main with two Forests (Forest A, Forest B) on the
/// battlefield, Ghostly Flicker and one Twiddle in hand, {U}{U}{U} in the
/// pool, and the `reader` card (a name and the database holding it) on the
/// battlefield when given.
fn forest_flicker_board(
    reader: Option<(&str, &CardDatabase)>,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    if let Some((name, db)) = reader {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let forest_a = scenario.add_real_card(P0, "Forest", Zone::Battlefield, card_db());
    let forest_b = scenario.add_real_card(P0, "Forest", Zone::Battlefield, card_db());
    let flicker = scenario.add_real_card(P0, "Ghostly Flicker", Zone::Hand, card_db());
    let spells = twiddles(&mut scenario, P0, 1);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
    );
    (scenario.build(), forest_a, forest_b, flicker, spells[0])
}

/// Ghostly Flicker both Forests, then tap the new Forest A for mana. Returns
/// Forest A's departed incarnation.
fn flicker_then_tap_forest(
    runner: &mut GameRunner,
    forest_a: ObjectId,
    forest_b: ObjectId,
    flicker: ObjectId,
) -> u64 {
    let before = runner.state().objects[&forest_a].incarnation;
    runner
        .cast(flicker)
        .target_objects(&[forest_a, forest_b])
        .resolve();
    runner.advance_until_stack_empty();
    assert_settled(runner);
    let object = &runner.state().objects[&forest_a];
    assert_eq!(object.zone, Zone::Battlefield);
    assert!(!object.tapped, "reach guard: the new Forest A is untapped");
    assert_ne!(object.incarnation, before, "reach guard: a new object");
    assert!(
        runner.state().zone_changes_this_turn.iter().any(|record| {
            record.object_id == forest_a && record.from_zone == Some(Zone::Battlefield)
        }),
        "reach guard: the departure is recorded"
    );
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "reach guard: the pool paid for Ghostly Flicker"
    );
    assert_eq!(
        live_tap_count(runner, forest_a),
        None,
        "reach guard: no payment tapped the new Forest A"
    );
    tap_land_for_mana(runner, forest_a);
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        1,
        "reach guard: Forest A's mana is in the pool"
    );
    before
}

/// CR 400.7: Forest A is flickered and then tapped for mana. The one counted
/// tap is the new object's (the undoable mana tap names it): the count is
/// attributed to it and the undo withdraws it.
#[test]
fn released_save_attributes_a_mana_tap_after_a_flicker() {
    let (mut runner, forest_a, forest_b, flicker, _) = forest_flicker_board(None);
    flicker_then_tap_forest(&mut runner, forest_a, forest_b, flicker);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, forest_a), Some(1), "reach guard");

    let mut runner = restored_runner(&runner, save);
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, forest_a), Some(1));
    runner
        .act(GameAction::UntapLandForMana {
            object_id: forest_a,
        })
        .expect("the restored mana tap is undone");
    assert!(runner.state().object_tap_count_this_turn.is_empty());
    assert!(!runner.state().objects[&forest_a].tapped);
    assert_eq!(runner.state().players[0].mana_pool.total(), 0);
}

/// CR 400.7 + CR 603.4: Twiddle taps Forest A, Ghostly Flicker returns it as
/// a new object, and the new object is tapped for mana. The id-keyed count of
/// 2 spans both objects. With Captain America, Living Legend in the game a
/// first-tap reader exists and the restore is refused; without one the count
/// is kept on the new object so the mana tap can still be undone.
#[test]
fn released_save_of_a_flickered_forest_s_two_taps() {
    for captain in [true, false] {
        let (mut runner, forest_a, forest_b, flicker, spell) =
            forest_flicker_board(captain.then_some((CAPTAIN_AMERICA, card_db())));
        twiddle(&mut runner, spell, forest_a, "tap");
        let first = flicker_then_tap_forest(&mut runner, forest_a, forest_b, flicker);
        assert_eq!(
            tap_count(&runner, ObjectIncarnationRef::of(forest_a, first)),
            Some(1),
            "reach guard: the departed Forest A's Twiddle tap"
        );
        assert_eq!(live_tap_count(&runner, forest_a), Some(1));
        let save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, forest_a), Some(2), "reach guard");

        if captain {
            assert_eq!(
                restore(save).err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable {
                    object_id: forest_a
                }),
                "Captain America reads the count"
            );
            continue;
        }
        let mut runner = restored_runner(&runner, save);
        assert_eq!(legacy_tap_keys(&runner), Vec::new());
        assert_eq!(live_tap_count(&runner, forest_a), Some(2));
        runner
            .act(GameAction::UntapLandForMana {
                object_id: forest_a,
            })
            .expect("the restored mana tap is undone");
        assert_eq!(live_tap_count(&runner, forest_a), Some(1));
        assert!(!runner.state().objects[&forest_a].tapped);
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);
    }
}

/// The MTGJSON AtomicCards records (MTGJSON 5.3.0, identifiers trimmed to the
/// oracle id) of Tale of Katara and Toph and Booster Tutor, so the cards enter
/// the game with a printed identity that card-database rehydration refreshes.
const TALE_ATOMIC_CARD: &str = r#"{"data":{"Tale of Katara and Toph":[{"name":"Tale of Katara and Toph","manaCost":"{2}{G}","colors":["G"],"colorIdentity":["G"],"text":"Creatures you control have \"Whenever this creature becomes tapped for the first time during each of your turns, put a +1/+1 counter on it.\"","type":"Enchantment","types":["Enchantment"],"subtypes":[],"supertypes":[],"layout":"normal","manaValue":3.0,"identifiers":{"scryfallOracleId":"7c376ea9-d50a-4cc3-ae40-7bac3a926f20"}}],"Booster Tutor":[{"name":"Booster Tutor","manaCost":"{B}","colors":["B"],"colorIdentity":["B"],"text":"Open a sealed Magic booster pack, reveal the cards, and put one of them into your hand. (Remove that card from your deck before beginning a new game.)","type":"Instant","types":["Instant"],"subtypes":[],"supertypes":[],"layout":"normal","manaValue":1.0,"identifiers":{"scryfallOracleId":"a6eab631-77d8-4fc2-9305-a299ecf33e46"}}]}}"#;

/// A card database holding Tale of Katara and Toph and Booster Tutor, parsed
/// by the current Oracle parser (the integration fixture does not carry
/// Tale), shared so a restore can install it as the game's database.
fn tale_db_arc() -> &'static Arc<CardDatabase> {
    static DB: std::sync::OnceLock<Arc<CardDatabase>> = std::sync::OnceLock::new();
    DB.get_or_init(|| {
        let path = std::env::temp_dir().join(format!(
            "phase-tale-of-katara-toph-{}.json",
            std::process::id()
        ));
        std::fs::write(&path, TALE_ATOMIC_CARD).expect("the MTGJSON record is written");
        let db = CardDatabase::from_mtgjson(&path).expect("the MTGJSON record loads");
        std::fs::remove_file(&path).expect("the MTGJSON record is removed");
        Arc::new(db)
    })
}

fn tale_db() -> &'static CardDatabase {
    tale_db_arc()
}

/// Rewrites `save` as a writer whose parse had no first-tap reader (the
/// released v0.145.0 parse of Tale of Katara and Toph dropped "for the first
/// time"): every trigger condition containing the first-tap leaf is removed.
/// Returns how many it removed.
fn without_first_tap_readers(save: &mut serde_json::Value) -> usize {
    match save {
        serde_json::Value::Object(map) => map
            .iter_mut()
            .map(|(key, value)| {
                if key == "condition" && value.to_string().contains("FirstTimeObjectTappedThisTurn")
                {
                    *value = serde_json::Value::Null;
                    1
                } else {
                    without_first_tap_readers(value)
                }
            })
            .sum(),
        serde_json::Value::Array(items) => items.iter_mut().map(without_first_tap_readers).sum(),
        _ => 0,
    }
}

/// Restore `save` through the production persistence path of the WASM
/// engine and the server: prepare, then rehydrate the printed faces from
/// `db`, then finalize.
fn restore_after_rehydration(
    save: serde_json::Value,
    db: &CardDatabase,
) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the released shape decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
}

/// CR 400.7 + CR 603.4: Cloudshift returns Grizzly Bears as a new object and
/// Twiddle then taps them (Tale of Katara and Toph's counter resolves). The
/// released writer's count of 1 cannot say whether the departed Bears or the
/// new ones were tapped, and the released parse of Tale held no first-tap
/// reader. Restoring through card-database rehydration installs the current
/// parse, which reads the count, so the restore is refused; restoring with the
/// saved definitions alone drops the count. The same game without Tale
/// restores through rehydration with the count dropped.
#[test]
fn released_save_is_refused_when_rehydration_adds_the_first_tap_reader() {
    for tale in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if tale {
            scenario.add_real_card(P0, "Tale of Katara and Toph", Zone::Battlefield, tale_db());
        }
        let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
        let shift = scenario
            .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
            .id();
        let spells = twiddles(&mut scenario, P0, 1);
        let mut runner = scenario.build();
        cloudshift(&mut runner, shift, bears);
        runner.advance_until_stack_empty();
        twiddle(&mut runner, spells[0], bears, "tap");
        assert_eq!(
            plus_counters(&runner, bears),
            u32::from(tale),
            "reach guard: Tale's counter on the first tap"
        );
        let mut save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");

        if !tale {
            let state = restore_after_rehydration(save, card_db()).expect("no reader: restores");
            let runner = GameRunner::from_state(state);
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert!(
                runner.state().object_tap_count_this_turn.is_empty(),
                "the unreadable count is dropped"
            );
            continue;
        }
        assert!(
            without_first_tap_readers(&mut save) >= 1,
            "reach guard: the saved definitions held the reader"
        );
        let saved_definitions_only = restore(save.clone()).expect("reach guard: no saved reader");
        assert!(
            saved_definitions_only.object_tap_count_this_turn.is_empty(),
            "reach guard: with the saved definitions the count is unread and dropped"
        );
        assert_eq!(
            restore_after_rehydration(save, tale_db()).err(),
            Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: bears }),
            "the rehydrated Tale reads the count"
        );
    }
}

/// CR 400.7 + CR 603.4: Twiddle taps Forest A, Ghostly Flicker returns it as
/// a new object, and the new object is tapped for mana, with Tale of Katara
/// and Toph on the battlefield. The released writer's count of 2 spans both
/// objects. With the released parse's definitions alone nothing reads it and
/// the count is kept on the new object for the mana undo; once rehydration
/// installs Tale's first-tap reader, the restore is refused.
#[test]
fn released_save_of_a_flickered_forest_is_refused_when_rehydration_adds_the_reader() {
    let (mut runner, forest_a, forest_b, flicker, spell) =
        forest_flicker_board(Some(("Tale of Katara and Toph", tale_db())));
    twiddle(&mut runner, spell, forest_a, "tap");
    flicker_then_tap_forest(&mut runner, forest_a, forest_b, flicker);
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, forest_a), Some(2), "reach guard");
    assert!(
        without_first_tap_readers(&mut save) >= 1,
        "reach guard: the saved definitions held the reader"
    );

    let saved_definitions_only = restore(save.clone()).expect("reach guard: no saved reader");
    let live = ObjectIncarnationRef::of(
        forest_a,
        saved_definitions_only.objects[&forest_a].incarnation,
    );
    assert_eq!(
        saved_definitions_only.object_tap_count_this_turn.get(&live),
        Some(&2),
        "reach guard: with the saved definitions the count is kept for the undo"
    );
    assert_eq!(
        restore_after_rehydration(save, tale_db()).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable {
            object_id: forest_a
        }),
        "the rehydrated Tale reads the count"
    );
}

// ---------------------------------------------------------------------------
// CR 603.4 + CR 400.7: a released save taken after a manual mana undo. The
// released undo refunded the mana and untapped the permanent but left the tap
// in the id-keyed count, so the save cannot tell an undone tap from a real tap
// that something later untapped.
// ---------------------------------------------------------------------------

/// P0's precombat main with the real `permanent` on the battlefield
/// (controlled since the turn began), `twiddle_count` Twiddles, {G}{G}{G} in
/// the pool, and, when `tale`, the real Tale of Katara and Toph in hand (a
/// printed identity, so card-database rehydration installs the current parse).
fn printed_tale_board(
    permanent: &str,
    tale: bool,
    twiddle_count: usize,
) -> (GameRunner, Option<ObjectId>, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tale =
        tale.then(|| scenario.add_real_card(P0, "Tale of Katara and Toph", Zone::Hand, tale_db()));
    let permanent = scenario.add_real_card(P0, permanent, Zone::Battlefield, card_db());
    let spells = twiddles(&mut scenario, P0, twiddle_count);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 3],
    );
    (scenario.build(), tale, permanent, spells)
}

/// Tap the nonland `creature` for mana with its own {T} mana ability and
/// check the engine offers the undo.
fn tap_creature_for_mana(runner: &mut GameRunner, creature: ObjectId) {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == creature)
        .expect("the creature's {T} mana ability is offered");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .expect("the creature taps for mana");
    assert!(
        runner.state().objects[&creature].tapped,
        "reach guard: tapped"
    );
}

fn has_undoable_mana_tap(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .lands_tapped_for_mana
        .values()
        .any(|tapped| tapped.contains(&id))
}

/// Whether the per-turn activation ledger counts an activation of `id`.
fn has_counted_activation(runner: &GameRunner, id: ObjectId) -> bool {
    runner
        .state()
        .activated_abilities_this_turn
        .keys()
        .any(|key| key.source == id)
}

/// Undo `id`'s manual mana tap and check the mana left the pool.
fn undo_mana_tap(runner: &mut GameRunner, id: ObjectId, pool_before_tap: usize) {
    runner
        .act(GameAction::UntapLandForMana { object_id: id })
        .expect("the mana tap is undone");
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        pool_before_tap,
        "reach guard: the undo took the mana back out of the pool"
    );
}

/// After the current engine's undo of `id`'s mana tap (which withdrew the
/// tap), puts the tap back on the live key: the tap history the released
/// undo left (it untapped the permanent and dropped the undo marker, but kept
/// the count), which `released_save` then writes as the bare count of 1.
fn leave_released_undo_residue(runner: &mut GameRunner, id: ObjectId) {
    assert_eq!(
        live_tap_count(runner, id),
        None,
        "reach guard: the undo withdrew the tap"
    );
    assert!(!runner.state().objects[&id].tapped, "reach guard: untapped");
    assert!(
        !has_undoable_mana_tap(runner, id),
        "reach guard: the undo marker is gone"
    );
    let live = ObjectIncarnationRef::of(id, runner.state().objects[&id].incarnation);
    runner
        .state_mut()
        .object_tap_count_this_turn
        .insert(live, 1);
}

/// Restore `save` through card-database rehydration from `db` and continue
/// the game from it.
fn rehydrated_runner(
    original: &GameRunner,
    save: serde_json::Value,
    db: &CardDatabase,
) -> GameRunner {
    let mut state = restore_after_rehydration(save, db).expect("the save restores");
    state.state_revision = original.state().state_revision;
    GameRunner::from_state(state)
}

/// Asserts the only thing on the stack is a trigger of `source`.
fn assert_pending_trigger_of(runner: &GameRunner, source: ObjectId) {
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: one trigger is pending"
    );
    assert_eq!(runner.state().stack[0].source_id, source);
}

/// CR 603.4 + CR 400.7: the maintainer's witness. Dryad Arbor is tapped for
/// mana and the tap is undone with the mana unspent; the released save keeps
/// the undone tap in Arbor's count of 1. A real tap that something later
/// untapped leaves the same saved board, so the save cannot establish how many
/// taps survived. The rehydrated Tale of Katara and Toph reads the count, so
/// the restore is refused. The saved (released) definitions hold no reader,
/// and with them alone the count is dropped.
#[test]
fn released_save_after_a_mana_undo_is_refused_when_a_reader_is_in_the_game() {
    let (mut runner, tale, arbor, _) = printed_tale_board("Dryad Arbor", true, 0);
    let tale = tale.expect("Tale is in hand");
    let pool = runner.state().players[0].mana_pool.total();
    tap_arbor_for_mana(&mut runner, arbor);
    assert!(
        has_counted_activation(&runner, arbor),
        "probe U-e: the land's mana ability is counted in the activation ledger"
    );
    undo_mana_tap(&mut runner, arbor, pool);
    assert!(
        has_counted_activation(&runner, arbor),
        "probe U-e: the undo leaves the ledger entry"
    );
    leave_released_undo_residue(&mut runner, arbor);
    assert_eq!(runner.state().objects[&tale].zone, Zone::Hand);
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");
    assert!(
        without_first_tap_readers(&mut save) >= 1,
        "reach guard: the saved definitions held the reader"
    );

    assert_eq!(
        restore_after_rehydration(save.clone(), tale_db()).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: arbor }),
        "the rehydrated Tale reads a count the save cannot establish"
    );
    let saved_definitions_only = restore(save).expect("reach guard: no saved reader");
    assert!(
        saved_definitions_only.object_tap_count_this_turn.is_empty(),
        "with the saved definitions the count is unread and dropped"
    );
}

/// The same save with no first-tap reader in the game restores, and the
/// count nothing can read is dropped rather than kept as a tap.
#[test]
fn released_save_after_a_mana_undo_restores_without_a_reader() {
    let (mut runner, _, arbor, _) = printed_tale_board("Dryad Arbor", false, 0);
    let pool = runner.state().players[0].mana_pool.total();
    tap_arbor_for_mana(&mut runner, arbor);
    undo_mana_tap(&mut runner, arbor, pool);
    leave_released_undo_residue(&mut runner, arbor);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");

    let runner = rehydrated_runner(&runner, save, card_db());
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert!(!runner.state().objects[&arbor].tapped);
    assert!(
        runner.state().object_tap_count_this_turn.is_empty(),
        "the unreadable count is dropped"
    );
}

/// CR 603.2 + CR 701.26a: Twiddle taps Dryad Arbor and the game is saved
/// while Arbor is still tapped, so its last counted tap survived. The count
/// is kept: after Twiddle untaps Arbor, Tale of Katara and Toph is cast and
/// Arbor attacks, the attack is its second tap and puts no counter, as in the
/// same game without the save.
#[test]
fn released_save_of_a_genuine_tap_keeps_the_first_tap_consumed() {
    // Control arm: no save.
    let (mut control, tale, arbor, spells) = printed_tale_board("Dryad Arbor", true, 2);
    twiddle(&mut control, spells[0], arbor, "tap");
    twiddle(&mut control, spells[1], arbor, "untap");
    cast_tale_and_attack_with(&mut control, tale.expect("Tale"), arbor);
    assert_eq!(
        plus_counters(&control, arbor),
        0,
        "reach guard: without a save the Twiddle tap was the first"
    );

    let (mut runner, tale, arbor, spells) = printed_tale_board("Dryad Arbor", true, 2);
    twiddle(&mut runner, spells[0], arbor, "tap");
    assert!(
        !has_undoable_mana_tap(&runner, arbor),
        "reach guard: no undoable mana tap"
    );
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");
    assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");

    let mut runner = rehydrated_runner(&runner, save, tale_db());
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert!(runner.state().objects[&arbor].tapped, "reach guard: tapped");
    assert_eq!(live_tap_count(&runner, arbor), Some(1));
    twiddle(&mut runner, spells[1], arbor, "untap");
    cast_tale_and_attack_with(&mut runner, tale.expect("Tale"), arbor);
    assert_eq!(
        plus_counters(&runner, arbor),
        0,
        "the restored Twiddle tap was the first tap of the turn"
    );
}

/// The documented limit: Twiddle taps Dryad Arbor and untaps it, and the game
/// is saved. The saved board is the same as after an undone mana tap, so with
/// a reader the restore is refused; with none it restores and the count is
/// dropped.
#[test]
fn released_save_of_a_tapped_then_untapped_mana_creature_is_refused_with_a_reader() {
    for tale in [true, false] {
        let (mut runner, _, arbor, spells) = printed_tale_board("Dryad Arbor", tale, 2);
        twiddle(&mut runner, spells[0], arbor, "tap");
        twiddle(&mut runner, spells[1], arbor, "untap");
        assert!(!has_undoable_mana_tap(&runner, arbor), "reach guard");
        let mut save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");
        if tale {
            assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");
            assert_eq!(
                restore_after_rehydration(save, tale_db()).err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: arbor })
            );
        } else {
            let runner = rehydrated_runner(&runner, save, card_db());
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert!(runner.state().object_tap_count_this_turn.is_empty());
        }
    }
}

/// Grizzly Bears have no mana ability, so no manual mana tap of them can
/// have been undone: after a Twiddle tap and untap the count is kept, and the
/// attack after Tale of Katara and Toph resolves is their second tap (no
/// counter), as without the save.
#[test]
fn released_save_of_a_tapped_then_untapped_bears_keeps_the_count() {
    let (mut control, tale, bears, spells) = printed_tale_board("Grizzly Bears", true, 2);
    twiddle(&mut control, spells[0], bears, "tap");
    twiddle(&mut control, spells[1], bears, "untap");
    cast_tale_and_attack_with(&mut control, tale.expect("Tale"), bears);
    assert_eq!(plus_counters(&control, bears), 0, "reach guard");

    let (mut runner, tale, bears, spells) = printed_tale_board("Grizzly Bears", true, 2);
    twiddle(&mut runner, spells[0], bears, "tap");
    twiddle(&mut runner, spells[1], bears, "untap");
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");
    assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");

    let mut runner = rehydrated_runner(&runner, save, tale_db());
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert_eq!(live_tap_count(&runner, bears), Some(1));
    cast_tale_and_attack_with(&mut runner, tale.expect("Tale"), bears);
    assert_eq!(
        plus_counters(&runner, bears),
        0,
        "the restored Twiddle tap was the first tap of the turn"
    );
}

/// Dryad Arbor is tapped for mana, the tap is undone, and Arbor is tapped for
/// mana again. The released count of 2 holds the undone tap and the surviving
/// one, which the save cannot tell from two surviving taps: with a reader the
/// restore is refused. Without one the count is kept on the live key for the
/// undoable mana tap, and the undo withdraws one tap.
#[test]
fn released_save_after_a_mana_undo_and_a_second_tap_is_refused_with_a_reader() {
    for tale in [true, false] {
        let (mut runner, _, arbor, _) = printed_tale_board("Dryad Arbor", tale, 0);
        let pool = runner.state().players[0].mana_pool.total();
        tap_arbor_for_mana(&mut runner, arbor);
        undo_mana_tap(&mut runner, arbor, pool);
        leave_released_undo_residue(&mut runner, arbor);
        tap_arbor_for_mana(&mut runner, arbor);
        assert_eq!(live_tap_count(&runner, arbor), Some(2), "reach guard");
        let mut save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, arbor), Some(2), "reach guard");
        if tale {
            assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");
            assert_eq!(
                restore_after_rehydration(save, tale_db()).err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: arbor })
            );
            continue;
        }
        let mut runner = restored_runner(&runner, save);
        assert_eq!(legacy_tap_keys(&runner), Vec::new());
        assert_eq!(live_tap_count(&runner, arbor), Some(2));
        runner
            .act(GameAction::UntapLandForMana { object_id: arbor })
            .expect("the restored mana tap is undone");
        assert_eq!(live_tap_count(&runner, arbor), Some(1));
        assert!(!runner.state().objects[&arbor].tapped);
    }
}

/// P0's precombat main with Captain America, Living Legend and the real
/// `permanent` on the battlefield, `twiddle_count` Twiddles in hand.
fn captain_and(
    permanent: &str,
    twiddle_count: usize,
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let captain = scenario.add_real_card(P0, CAPTAIN_AMERICA, Zone::Battlefield, card_db());
    let permanent = scenario.add_real_card(P0, permanent, Zone::Battlefield, card_db());
    let spells = twiddles(&mut scenario, P0, twiddle_count);
    (scenario.build(), captain, permanent, spells)
}

/// CR 603.4: Dryad Arbor is tapped for mana and Captain America, Living
/// Legend's trigger for it is pending when the game is saved. Arbor is still
/// tapped and the count of 1 is the tap the pending event names, so it is
/// attributed: the restored trigger's recheck untaps Arbor, as without the
/// save.
#[test]
fn released_save_with_a_pending_first_tap_trigger_untaps_a_tapped_mana_creature() {
    let play = |save_and_restore: bool| {
        let (mut runner, captain, arbor, _) = captain_and("Dryad Arbor", 0);
        tap_arbor_for_mana(&mut runner, arbor);
        assert_pending_trigger_of(&runner, captain);
        if save_and_restore {
            let save = released_save(&runner);
            assert_eq!(bare_tap_count(&save, arbor), Some(1), "reach guard");
            runner = restored_runner(&runner, save);
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert_eq!(live_tap_count(&runner, arbor), Some(1));
            assert_pending_trigger_of(&runner, captain);
        }
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        runner.state().objects[&arbor].tapped
    };
    assert!(!play(false), "reach guard: without a save Arbor untaps");
    assert!(!play(true), "the restored trigger untaps Dryad Arbor");
}

/// Llanowar Elves (a nonland creature with a {T} mana ability) is tapped for
/// mana and the tap is undone: the same unprovable count as Dryad Arbor's, so
/// with a reader the restore is refused.
#[test]
fn released_save_after_a_mana_creature_undo_is_refused_with_a_reader() {
    let (mut runner, _, elves, _) = printed_tale_board("Llanowar Elves", true, 0);
    let pool = runner.state().players[0].mana_pool.total();
    tap_creature_for_mana(&mut runner, elves);
    assert!(
        has_undoable_mana_tap(&runner, elves),
        "probe U-c: the engine offers the undo for a creature's mana tap"
    );
    assert!(
        has_counted_activation(&runner, elves),
        "probe U-e: the creature's mana ability is counted in the activation ledger"
    );
    undo_mana_tap(&mut runner, elves, pool);
    leave_released_undo_residue(&mut runner, elves);
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, elves), Some(1), "reach guard");
    assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");
    assert_eq!(
        restore_after_rehydration(save, tale_db()).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: elves })
    );
}

/// CR 603.4: Llanowar Elves is tapped for mana and Captain America, Living
/// Legend's trigger untaps it. The saved board (untapped, count 1, no undo
/// marker) is the same as after an undone mana tap, and Captain America reads
/// the count, so the restore is refused. Untapping the Elves with Twiddle
/// instead, with no reader in the game, restores and drops the count.
#[test]
fn released_save_after_captain_america_untaps_a_mana_creature_is_refused_with_a_reader() {
    let (mut runner, captain, elves, _) = captain_and("Llanowar Elves", 0);
    tap_creature_for_mana(&mut runner, elves);
    assert_pending_trigger_of(&runner, captain);
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        !runner.state().objects[&elves].tapped,
        "reach guard: Captain America untapped the Elves"
    );
    assert!(!has_undoable_mana_tap(&runner, elves), "reach guard");
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, elves), Some(1), "reach guard");
    assert!(without_first_tap_readers(&mut save) >= 1, "reach guard");
    assert_eq!(
        restore_after_rehydration(save, card_db()).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: elves }),
        "Captain America reads the count"
    );

    let (mut runner, _, elves, spells) = printed_tale_board("Llanowar Elves", false, 1);
    tap_creature_for_mana(&mut runner, elves);
    twiddle(&mut runner, spells[0], elves, "untap");
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, elves), Some(1), "reach guard");
    let runner = rehydrated_runner(&runner, save, card_db());
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert!(runner.state().object_tap_count_this_turn.is_empty());
}

// ---------------------------------------------------------------------------
// CR 305.6 + CR 205.1a: a nonland creature tapped for mana while an effect made
// it a land, the tap undone, and the effect ended in the same turn.
// ---------------------------------------------------------------------------

/// P0's precombat main with Grizzly Bears on the battlefield since the turn
/// began, Song of the Dryads ("Enchanted permanent is a colorless Forest
/// land.") and Naturalize in hand, {G} x 8 in the pool, and, when `tale`, the
/// real Tale of Katara and Toph in hand. Song of the Dryads is cast on the
/// Bears, the Bears (a Forest land) are tapped for {G} through the intrinsic
/// Forest ability, the tap is undone, and Naturalize destroys the Song, so the
/// Bears are a creature again with nothing left on them of the grant.
fn bears_after_an_undone_mana_tap_under_an_ended_song(
    tale: bool,
) -> (GameRunner, Option<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tale =
        tale.then(|| scenario.add_real_card(P0, "Tale of Katara and Toph", Zone::Hand, tale_db()));
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, card_db());
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, card_db());
    let naturalize = scenario.add_real_card(P0, "Naturalize", Zone::Hand, card_db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 8],
    );
    let mut runner = scenario.build();

    runner.cast(song).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let enchanted = &runner.state().objects[&bears];
    assert_eq!(
        enchanted.card_types.core_types,
        vec![CoreType::Land],
        "reach guard: Song of the Dryads made the Bears a land and nothing else"
    );
    assert!(
        enchanted.card_types.subtypes.iter().any(|t| t == "Forest"),
        "reach guard: the Bears are a Forest"
    );

    let pool = runner.state().players[0].mana_pool.total();
    tap_land_for_mana(&mut runner, bears);
    assert_eq!(live_tap_count(&runner, bears), Some(1), "reach guard");
    assert!(
        has_counted_activation(&runner, bears),
        "reach guard: the Forest's mana ability (CR 305.6) is counted in the activation ledger"
    );
    undo_mana_tap(&mut runner, bears, pool);

    runner.cast(naturalize).target_object(song).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&song].zone,
        Zone::Graveyard,
        "reach guard: Naturalize destroyed Song of the Dryads"
    );
    let bears_now = &runner.state().objects[&bears];
    assert!(
        bears_now
            .card_types
            .core_types
            .contains(&CoreType::Creature)
            && !bears_now.card_types.core_types.contains(&CoreType::Land)
            && !bears_now
                .base_card_types
                .core_types
                .contains(&CoreType::Land),
        "reach guard: the Bears are a nonland creature again, printed as one"
    );
    assert!(
        !bears_now
            .abilities
            .iter()
            .any(|ability| matches!(*ability.effect, engine::types::ability::Effect::Mana { .. })),
        "reach guard: the Bears have no mana ability left"
    );
    assert!(!bears_now.tapped, "reach guard: untapped");
    assert!(
        has_counted_activation(&runner, bears),
        "reach guard: the ledger still counts the undone mana activation"
    );
    (runner, tale, bears)
}

/// CR 305.6 + CR 603.4: the Bears were a Forest land only while Song of the
/// Dryads enchanted them, and the released undo left their undone mana tap in
/// the count. After Naturalize the saved Bears are a nonland creature with no
/// mana ability, the same board as a real tap later
/// untapped, except that the activation ledger still counts the Forest mana
/// activation, which no journal record accounts for. So the count may hold an
/// undone mana tap, and with the rehydrated Tale of Katara and Toph reading it
/// the restore is refused. Without the save the attack is the Bears' first tap
/// and gets one counter.
#[test]
fn released_save_after_a_mana_undo_under_an_ended_land_grant_is_refused_with_a_reader() {
    // Control arm: no save; the current engine's undo withdrew the tap.
    let (mut control, tale, bears) = bears_after_an_undone_mana_tap_under_an_ended_song(true);
    assert_eq!(live_tap_count(&control, bears), None, "reach guard");
    cast_tale_and_attack_with(&mut control, tale.expect("Tale"), bears);
    assert_eq!(
        plus_counters(&control, bears),
        1,
        "reach guard: the attack is the Bears' first tap of the turn"
    );

    let (mut runner, tale, bears) = bears_after_an_undone_mana_tap_under_an_ended_song(true);
    leave_released_undo_residue(&mut runner, bears);
    assert_eq!(
        runner.state().objects[&tale.expect("Tale")].zone,
        Zone::Hand
    );
    let mut save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");
    assert!(
        without_first_tap_readers(&mut save) >= 1,
        "reach guard: the saved definitions held the reader"
    );
    assert_eq!(
        restore_after_rehydration(save, tale_db()).err(),
        Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: bears }),
        "the rehydrated Tale reads a count the save cannot establish"
    );
}

/// The same save with no first-tap reader in the game restores, and the
/// count nothing can read is dropped rather than kept as a tap.
#[test]
fn released_save_after_a_mana_undo_under_an_ended_land_grant_restores_without_a_reader() {
    let (mut runner, _, bears) = bears_after_an_undone_mana_tap_under_an_ended_song(false);
    leave_released_undo_residue(&mut runner, bears);
    let save = released_save(&runner);
    assert_eq!(bare_tap_count(&save, bears), Some(1), "reach guard");

    let runner = rehydrated_runner(&runner, save, card_db());
    assert_eq!(legacy_tap_keys(&runner), Vec::new());
    assert!(!runner.state().objects[&bears].tapped);
    assert!(
        runner.state().object_tap_count_this_turn.is_empty(),
        "the unreadable count is dropped"
    );
}

// ---------------------------------------------------------------------------
// CR 400.11b + CR 603.2e: a first-tap reader the game can bring in from outside
// it. Cards outside the game keep the face they were saved with, and card
// database rehydration refreshes only objects, so the restore reads their
// current faces in the installed database.
// ---------------------------------------------------------------------------

const TALE_OF_KATARA_AND_TOPH: &str = "Tale of Katara and Toph";
const BOOSTER_TUTOR: &str = "Booster Tutor";

/// Restore `save` through the production persistence path of the WASM engine
/// and the server: prepare, rehydrate the printed faces from `db` and install
/// it as the game's database, then finalize. `inspect` sees the rehydrated
/// state.
fn restore_with_installed_db(
    save: serde_json::Value,
    db: &Arc<CardDatabase>,
    inspect: impl FnOnce(&GameState),
) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("the released shape decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db));
            inspect(state);
            Ok(())
        })
}

/// P0's precombat main with the real Devoted Druid ("{T}: Add {G}." / "Put a
/// -1/-1 counter on this creature: Untap this creature."), controlled since
/// the turn began, plus whatever `setup` adds. The Druid is tapped for {G}
/// and then untapped by its own ability, so its one counted tap is a real tap
/// a later effect untapped, with no undo left to tell it from an undone one.
fn druid_tapped_for_mana_then_untapped(
    setup: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let druid = scenario.add_real_card(P0, "Devoted Druid", Zone::Battlefield, card_db());
    setup(&mut scenario);
    let mut runner = scenario.build();
    tap_creature_for_mana(&mut runner, druid);
    assert_eq!(live_tap_count(&runner, druid), Some(1), "reach guard");
    let untap = runner.state().objects[&druid]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                &*ability.effect,
                Effect::SetTapState {
                    state: TapStateChange::Untap,
                    ..
                }
            )
        })
        .expect("Devoted Druid has its untap ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: druid,
            ability_index: untap,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Devoted Druid untaps itself");
    runner.advance_until_stack_empty();
    let object = &runner.state().objects[&druid];
    assert!(!object.tapped, "reach guard: the Druid untapped itself");
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied(),
        Some(1),
        "reach guard: the untap cost a -1/-1 counter"
    );
    assert_eq!(live_tap_count(&runner, druid), Some(1), "reach guard");
    assert!(
        !has_undoable_mana_tap(&runner, druid),
        "reach guard: the activation ended the mana undo"
    );
    (runner, druid)
}

#[derive(Clone, Copy, Debug)]
enum OutsideList {
    Sideboard,
    Companion,
}

/// Puts `cards` (from the Tale database, in order) into P0's `list`.
fn put_outside(runner: &mut GameRunner, list: OutsideList, cards: &[&str]) {
    let entries = Arc::new(
        cards
            .iter()
            .map(|name| {
                DeckEntry::from_resolved_face(
                    tale_db(),
                    tale_db()
                        .get_face_by_name(name)
                        .expect("in the Tale database"),
                    1,
                )
            })
            .collect::<Vec<_>>(),
    );
    let mut pool = PlayerDeckPool {
        player: P0,
        ..Default::default()
    };
    match list {
        OutsideList::Sideboard => pool.current_sideboard = entries,
        OutsideList::Companion => pool.current_companion = entries,
    }
    runner.state_mut().deck_pools.push(pool);
}

fn tale_is_in_the_game(state: &GameState) -> bool {
    state
        .objects
        .values()
        .any(|object| object.name == TALE_OF_KATARA_AND_TOPH)
}

/// CR 400.11b + CR 603.2e: Devoted Druid is tapped for mana and untapped by
/// its own ability, and Tale of Katara and Toph is only in P0's sideboard (or
/// companion list), saved with the released parse (no first-tap condition).
/// From the sideboard, a Wish can bring Tale in this turn, and its current
/// face reads the Druid's count, which the save cannot establish, so the
/// restore is refused. The companion-list arm only shows that the scan visits
/// that list: a Wish searches the sideboard, not the companion list. Booster
/// Tutor sits before Tale in the list, so a scan that reads only the first
/// entry misses it. With the saved faces alone (no database at the restore)
/// nothing reads the count and it is dropped. The same game with only Booster
/// Tutor outside the game restores with the count dropped.
#[test]
fn released_save_with_a_reader_only_outside_the_game_is_refused() {
    for list in [OutsideList::Sideboard, OutsideList::Companion] {
        for reader in [true, false] {
            let (mut runner, druid) = druid_tapped_for_mana_then_untapped(|_| {});
            let cards: &[&str] = if reader {
                &[BOOSTER_TUTOR, TALE_OF_KATARA_AND_TOPH]
            } else {
                &[BOOSTER_TUTOR]
            };
            put_outside(&mut runner, list, cards);
            assert!(
                !tale_is_in_the_game(runner.state()),
                "reach guard: Tale is only outside the game"
            );
            let mut save = released_save(&runner);
            assert_eq!(bare_tap_count(&save, druid), Some(1), "reach guard");
            assert_eq!(
                without_first_tap_readers(&mut save) >= 1,
                reader,
                "reach guard: the saved Tale held the reader"
            );
            assert!(
                !save.to_string().contains("FirstTimeObjectTappedThisTurn"),
                "reach guard: the save holds the released parse"
            );

            let result = restore_with_installed_db(save.clone(), tale_db_arc(), |state| {
                assert!(
                    !tale_is_in_the_game(state),
                    "reach guard: not rehydrated in"
                );
            });
            if reader {
                assert_eq!(
                    result.err(),
                    Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable {
                        object_id: druid
                    }),
                    "{list:?}: the current face of Tale reads the count"
                );
                let saved_faces_only =
                    restore(save).expect("no database: the saved faces read nothing");
                assert!(
                    saved_faces_only.object_tap_count_this_turn.is_empty(),
                    "{list:?}: with the saved faces alone the count is dropped"
                );
            } else {
                let runner = GameRunner::from_state(result.expect("no reader: restores"));
                assert_eq!(legacy_tap_keys(&runner), Vec::new());
                assert!(!runner.state().objects[&druid].tapped);
                assert!(
                    runner.state().object_tap_count_this_turn.is_empty(),
                    "{list:?}: the unread count is dropped"
                );
            }
        }
    }
}

/// CR 400.11b + CR 603.2e: Booster Tutor ("Open a sealed Magic booster pack,
/// reveal the cards, and put one of them into your hand.") is in P0's hand
/// and the game's Cube holds Tale of Katara and Toph, so the shelf stocked at
/// rehydration can bring Tale in this turn: the Druid's unestablished count
/// is read and the restore is refused. With a Cube of Booster Tutor instead,
/// nothing reads the count and it is dropped.
#[test]
fn released_save_with_a_reader_only_on_the_booster_shelf_is_refused() {
    for cube in [TALE_OF_KATARA_AND_TOPH, BOOSTER_TUTOR] {
        let (mut runner, druid) = druid_tapped_for_mana_then_untapped(|scenario| {
            scenario.add_real_card(P0, BOOSTER_TUTOR, Zone::Hand, tale_db());
        });
        runner.state_mut().booster_pack_pool = Some(Arc::new(vec![cube.to_string()]));
        let mut save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, druid), Some(1), "reach guard");
        assert_eq!(
            without_first_tap_readers(&mut save),
            0,
            "reach guard: no saved first-tap condition"
        );

        let result = restore_with_installed_db(save, tale_db_arc(), |state| {
            let BoosterShelf::Cube(cards) = state.booster_shelf.as_ref() else {
                panic!("reach guard: the shelf is the game's Cube");
            };
            assert_eq!(
                cards
                    .iter()
                    .map(|face| face.name.as_str())
                    .collect::<Vec<_>>(),
                vec![cube],
                "reach guard: the restored shelf holds the Cube card"
            );
            assert!(!tale_is_in_the_game(state), "reach guard");
        });
        if cube == TALE_OF_KATARA_AND_TOPH {
            assert_eq!(
                result.err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: druid }),
                "Tale on the shelf reads the count"
            );
        } else {
            let runner = GameRunner::from_state(result.expect("no reader: restores"));
            assert_eq!(legacy_tap_keys(&runner), Vec::new());
            assert!(
                runner.state().object_tap_count_this_turn.is_empty(),
                "the unread count is dropped"
            );
        }
    }
}

/// CR 707.2a + CR 603.4: the Momir emblem's random pool copy acquires the
/// abilities of any creature card the database admits, so it can bring a
/// first-tap reader such as Captain America, Living Legend into the game: the
/// Druid's unestablished count is read and the restore is refused. Without
/// the emblem the count is dropped.
#[test]
fn released_save_with_a_random_pool_producer_is_refused() {
    for emblem in [true, false] {
        let (mut runner, druid) = druid_tapped_for_mana_then_untapped(|_| {});
        if emblem {
            grant_emblem(
                runner.state_mut(),
                P0,
                vec![],
                vec![],
                vec![momir_emblem_ability()],
            );
        }
        let save = released_save(&runner);
        assert_eq!(bare_tap_count(&save, druid), Some(1), "reach guard");

        let result = restore_with_installed_db(save, tale_db_arc(), |state| {
            assert_eq!(
                state
                    .objects
                    .values()
                    .any(|object| object.zone == Zone::Command),
                emblem,
                "reach guard: the emblem is restored"
            );
        });
        if emblem {
            assert_eq!(
                result.err(),
                Some(PersistedRestoreError::LegacyObjectTapTallyNotRestorable { object_id: druid })
            );
        } else {
            let runner = GameRunner::from_state(result.expect("no reader: restores"));
            assert!(runner.state().object_tap_count_this_turn.is_empty());
        }
    }
}

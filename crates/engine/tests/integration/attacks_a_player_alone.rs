//! CR 506.6 ("attacks a player alone") runtime integration tests and serde
//! backward-compatibility tests.
//!
//! Covers **Yuriko, Blade of the Mighty** and **Jiang Yanggu, Alone** (verbatim
//! Oracle text) across multiplayer split attacks, same-player suppression,
//! Two-Headed Giant combined team attacks (CR 805.10b), the official 2026-08-21
//! ruling for planeswalker and Siege battle co-attackers, CR 603.4 event-time-only
//! condition stripping, CR 608.2c / 608.2h / 608.2k trigger-referent resolution
//! across interactive `WaitingFor::DiscardChoice` and printed-card CR 400.7 zone
//! departure/return (**Powerstone Minefield** + **Young Wolf** Undying CR 702.93a,
//! and **Momentary Blink**), and CR 506.5 contrast via **Agent 13, Sharon Carter**.

use engine::game::combat::AttackTarget;
use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChosenAttribute, CoAttackerScope, TriggerCondition};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Yuriko, Blade of the Mighty`).
const YURIKO_ORACLE: &str =
    "During combat, players can't cast spells or activate abilities that aren't mana abilities.\n\
Whenever a creature you control attacks a player alone, it gains double strike until end of turn.";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Agent 13, Sharon Carter`).
const AGENT_13_ORACLE: &str =
    "Whenever a creature you control attacks alone, investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Jiang Yanggu, Alone`).
const JIANG_YANGGU_ORACLE: &str =
    "Menace (This creature can't be blocked except by two or more creatures.)\n\
Whenever a creature you control attacks a player alone, discard a card, then draw a card. Then put a +1/+1 counter on that creature for each card you've discarded this turn.";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Merfolk Looter`).
const MERFOLK_LOOTER_ORACLE: &str = "{T}: Draw a card, then discard a card.";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Young Wolf`).
const YOUNG_WOLF_ORACLE: &str = "Undying (When this creature dies, if it had no +1/+1 counters on it, return it to the battlefield under its owner's control with a +1/+1 counter on it.)";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Powerstone Minefield`).
const POWERSTONE_MINEFIELD_ORACLE: &str =
    "Whenever a creature attacks or blocks, this enchantment deals 2 damage to it.";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Momentary Blink`).
const MOMENTARY_BLINK_ORACLE: &str = "Exile target creature you control, then return it to the battlefield under its owner's control.\n\
Flashback {3}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn add_jiang_yanggu(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature(controller, "Jiang Yanggu, Alone", 4, 4)
        .from_oracle_text_with_keywords(&["Menace"], JIANG_YANGGU_ORACLE)
        .id()
}

fn p1p1_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

fn cards_discarded_this_turn(runner: &GameRunner, player: PlayerId) -> u32 {
    runner
        .state()
        .cards_discarded_this_turn_by_player
        .get(&player)
        .copied()
        .unwrap_or(0)
}

/// Expected discard interaction path for a Merfolk Looter activation.
enum LooterDiscardExpectation {
    /// CR 701.9b: `hand.len() > 1` after drawing — unconditionally expects
    /// `WaitingFor::DiscardChoice`.
    InteractiveChoice,
    /// CR 701.9a: `hand.len() == 1` after drawing — forced auto-discard with no
    /// interactive `WaitingFor::DiscardChoice`.
    AutoDiscard,
}

fn pass_priority_until_discard_choice(
    runner: &mut GameRunner,
    expected_player: PlayerId,
    expected_source: ObjectId,
) -> Vec<ObjectId> {
    for _ in 0..32 {
        order_triggers_if_needed(runner);
        match &runner.state().waiting_for {
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                source_id,
                ..
            } => {
                assert_eq!(
                    *player, expected_player,
                    "CR 701.9b: unexpected player in WaitingFor::DiscardChoice"
                );
                assert_eq!(
                    *count, 1,
                    "CR 701.9b: expected DiscardChoice count == 1, got {count}"
                );
                assert_eq!(
                    *source_id, expected_source,
                    "CR 701.9b: unexpected source_id in WaitingFor::DiscardChoice"
                );
                assert!(
                    !cards.is_empty(),
                    "WaitingFor::DiscardChoice must present at least one legal card"
                );
                return cards.clone();
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority should advance toward DiscardChoice");
            }
            other => panic!("expected Priority or DiscardChoice while resolving, got {other:?}"),
        }
    }
    panic!("did not reach WaitingFor::DiscardChoice within 32 priority passes");
}

fn loot_once_in_main(
    runner: &mut GameRunner,
    looter: ObjectId,
    expectation: LooterDiscardExpectation,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: looter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating Merfolk Looter in main phase should succeed");
    match expectation {
        LooterDiscardExpectation::InteractiveChoice => {
            let cards = pass_priority_until_discard_choice(runner, P0, looter);
            runner
                .act(GameAction::SelectCards {
                    cards: vec![cards[0]],
                })
                .expect("selecting a card to discard for Merfolk Looter should succeed");
            resolve_stack_to_priority(runner);
        }
        LooterDiscardExpectation::AutoDiscard => {
            resolve_stack_to_priority(runner);
        }
    }
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Merfolk Looter resolves"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority after Merfolk Looter resolves, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        cards_discarded_this_turn(runner, P0),
        1,
        "CR 701.9a: Merfolk Looter must record exactly 1 discard for P0 this turn"
    );
}

fn trigger_attackers_bottom_to_top(runner: &GameRunner, source: ObjectId) -> Vec<ObjectId> {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::AttackersDeclared { attacker_ids, .. }),
                ..
            } => {
                assert_eq!(
                    attacker_ids.len(),
                    1,
                    "each narrowed attack trigger must carry exactly 1 attacker_id"
                );
                attacker_ids[0]
            }
            other => panic!("expected AttackersDeclared TriggeredAbility on stack, got {other:?}"),
        })
        .collect()
}

fn has_double_strike(runner: &mut GameRunner, id: ObjectId) -> bool {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    has_keyword(&runner.state().objects[&id], &Keyword::DoubleStrike)
}

fn count_clues(runner: &GameRunner) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|obj| obj.name.eq_ignore_ascii_case("Clue Token"))
        })
        .count()
}

fn order_triggers_if_needed(runner: &mut GameRunner) {
    while let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("ordering attack triggers should succeed");
    }
}

fn resolve_stack_to_priority(runner: &mut GameRunner) {
    for _ in 0..32 {
        order_triggers_if_needed(runner);
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected WaitingFor::Priority while resolving stack, got {:?}",
            runner.state().waiting_for
        );
        // CR 805.5b: pass the holding team so this helper works in both
        // individual-turn formats and Two-Headed Giant.
        runner
            .pass_holding_team()
            .expect("pass_holding_team should advance stack resolution");
    }
    panic!("stack did not empty within 32 priority passes");
}

/// Turn an existing battlefield placeholder into a Siege battle with the given
/// protector and printed defense (CR 310.9b).
fn make_into_siege(
    runner: &mut GameRunner,
    id: ObjectId,
    protector: PlayerId,
    printed_defense: u32,
) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.clear();
    obj.card_types.core_types.push(CoreType::Battle);
    obj.card_types.subtypes = vec!["Siege".to_string()];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(None);
    obj.set_toughness(None);
    obj.set_copiable_base_power(None);
    obj.set_copiable_base_toughness(None);
    obj.set_defense(Some(printed_defense));
    obj.base_defense = Some(printed_defense);
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, printed_defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

fn assert_source_stack_triggers_stripped(
    runner: &GameRunner,
    source: ObjectId,
    label: &str,
    expected: usize,
) {
    let entries: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .collect();
    assert_eq!(
        entries.len(),
        expected,
        "expected {expected} {label} trigger(s) on stack, got {}",
        entries.len()
    );
    for entry in entries {
        match &entry.kind {
            StackEntryKind::TriggeredAbility { condition, .. } => {
                assert_eq!(
                    condition, &None,
                    "CR 603.4: attacks-a-player-alone qualifier must be stripped from stack entry"
                );
            }
            other => panic!("expected TriggeredAbility on stack, got {other:?}"),
        }
    }
}

fn assert_yuriko_stack_triggers_stripped(runner: &GameRunner, yuriko: ObjectId, expected: usize) {
    assert_source_stack_triggers_stripped(runner, yuriko, "Yuriko", expected);
}

/// Row V2: CR 506.6 + CR 603.2c — in a 3-player game, Creature A attacking P1
/// and Creature B attacking P2 each attack a player alone, so Yuriko triggers
/// TWICE (granting DoubleStrike to both A and B, and NOT to Yuriko), whereas
/// CR 506.5 Agent 13, Sharon Carter triggers ZERO times on the exact same
/// split-attack board.
#[test]
fn yuriko_multiplayer_split_attacks_trigger_twice_while_agent_13_triggers_zero_cr_506_6() {
    // Part 1: Yuriko, Blade of the Mighty (CR 506.6)
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yuriko = scenario
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Player(P2)),
        ])
        .expect("split attack across P1 and P2 should be legal");
    order_triggers_if_needed(&mut runner);
    assert_yuriko_stack_triggers_stripped(&runner, yuriko, 2);

    resolve_stack_to_priority(&mut runner);
    assert!(
        has_double_strike(&mut runner, bear_a),
        "CR 506.6 + CR 702.4a: Bear A attacked P1 alone and must gain double strike"
    );
    assert!(
        has_double_strike(&mut runner, bear_b),
        "CR 506.6 + CR 702.4a: Bear B attacked P2 alone and must gain double strike"
    );
    assert!(
        !has_double_strike(&mut runner, yuriko),
        "CR 608.2k: Yuriko stayed back and must NOT gain double strike"
    );

    // Part 2: Hostile CR 506.5 contrast — Agent 13, Sharon Carter on the exact
    // same 3-player split attack produces 0 Clues.
    let mut split_506_5 = GameScenario::new_n_player(3, 42);
    split_506_5.at_phase(Phase::PreCombatMain);
    split_506_5.add_creature_from_oracle(P0, "Agent 13, Sharon Carter", 3, 2, AGENT_13_ORACLE);
    let bear_c = split_506_5.add_creature(P0, "Bear C", 2, 2).id();
    let bear_d = split_506_5.add_creature(P0, "Bear D", 2, 2).id();
    let mut runner_506_5 = split_506_5.build();

    runner_506_5.advance_to_combat();
    runner_506_5
        .declare_attackers(&[
            (bear_c, AttackTarget::Player(P1)),
            (bear_d, AttackTarget::Player(P2)),
        ])
        .expect("split attack for CR 506.5 control should be legal");
    resolve_stack_to_priority(&mut runner_506_5);
    assert_eq!(
        count_clues(&runner_506_5),
        0,
        "CR 506.5: global 'attacks alone' must NOT fire when two creatures attack different players"
    );

    // Positive reach-guard for Agent 13: single attacker produces 1 Clue.
    let mut solo_506_5 = GameScenario::new_n_player(3, 42);
    solo_506_5.at_phase(Phase::PreCombatMain);
    solo_506_5.add_creature_from_oracle(P0, "Agent 13, Sharon Carter", 3, 2, AGENT_13_ORACLE);
    let bear_e = solo_506_5.add_creature(P0, "Bear E", 2, 2).id();
    let mut runner_solo = solo_506_5.build();

    runner_solo.advance_to_combat();
    runner_solo
        .declare_attackers(&[(bear_e, AttackTarget::Player(P1))])
        .expect("solo attack for Agent 13 reach-guard should be legal");
    resolve_stack_to_priority(&mut runner_solo);
    assert_eq!(
        count_clues(&runner_solo),
        1,
        "CR 506.5 reach-guard: single attacker must fire Agent 13 once"
    );
}

/// Row V3: CR 506.6 negative — two creatures declared attacking the SAME player
/// P1 must NOT trigger Yuriko for either attacker.
#[test]
fn yuriko_two_attackers_on_same_player_do_not_trigger_cr_506_6() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yuriko = scenario
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Player(P1)),
        ])
        .expect("two attackers on P1 should be legal");
    assert!(
        runner.state().stack.is_empty(),
        "CR 506.6: neither creature attacked P1 alone, so stack must be empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority with no triggers, got {:?}",
        runner.state().waiting_for
    );
    assert!(!has_double_strike(&mut runner, bear_a));
    assert!(!has_double_strike(&mut runner, bear_b));
    assert!(!has_double_strike(&mut runner, yuriko));
}

/// Row V4: CR 506.6 + official 2026-08-21 ruling — Creature A attacking P1
/// alongside Creature B attacking a planeswalker controlled by P1 triggers
/// Yuriko ONCE for A only; attacking P1's planeswalker alone triggers ZERO times.
#[test]
fn yuriko_planeswalker_co_attacker_does_not_disqualify_player_alone_cr_506_6() {
    // Positive ruling case: A -> Player(P1), B -> Planeswalker(pw_p1).
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yuriko = scenario
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let pw_p1 = scenario
        .add_planeswalker_from_oracle(P1, "Jace Stand-in", "Jace", 4, "+1: You gain 1 life.")
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Planeswalker(pw_p1)),
        ])
        .expect("attacking P1 and P1's planeswalker should be legal");
    order_triggers_if_needed(&mut runner);
    assert_yuriko_stack_triggers_stripped(&runner, yuriko, 1);

    resolve_stack_to_priority(&mut runner);
    assert!(
        has_double_strike(&mut runner, bear_a),
        "CR 506.6: planeswalker co-attacker controlled by P1 must NOT disqualify Bear A attacking P1 alone"
    );
    assert!(
        !has_double_strike(&mut runner, bear_b),
        "CR 506.6: Bear B attacked a planeswalker, not a player, so it must NOT gain double strike"
    );
    assert!(!has_double_strike(&mut runner, yuriko));

    // Hostile negative: B alone attacking P1's planeswalker must NOT trigger.
    let mut pw_only = GameScenario::new_n_player(3, 42);
    pw_only.at_phase(Phase::PreCombatMain);
    let yuriko_2 = pw_only
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_only = pw_only.add_creature(P0, "Bear Only", 2, 2).id();
    let pw_only_id = pw_only
        .add_planeswalker_from_oracle(P1, "Jace Stand-in", "Jace", 4, "+1: You gain 1 life.")
        .id();
    let mut runner_pw = pw_only.build();

    runner_pw.advance_to_combat();
    runner_pw
        .declare_attackers(&[(bear_only, AttackTarget::Planeswalker(pw_only_id))])
        .expect("attacking P1's planeswalker alone should be legal");
    assert!(
        runner_pw.state().stack.is_empty(),
        "CR 506.6 + CR 508.3a: attacking a planeswalker alone must NOT trigger 'attacks a player alone'"
    );
    assert!(!has_double_strike(&mut runner_pw, bear_only));
    assert!(!has_double_strike(&mut runner_pw, yuriko_2));
}

/// Row V5: CR 506.6 + CR 310.9b + official 2026-08-21 ruling — Creature A
/// attacking P1 alongside Creature B attacking a Siege battle protected by P1
/// triggers Yuriko ONCE for A only; attacking the Siege alone triggers ZERO times.
#[test]
fn yuriko_battle_co_attacker_does_not_disqualify_player_alone_cr_506_6() {
    // Positive ruling case: A -> Player(P1), B -> Battle(siege protected by P1).
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yuriko = scenario
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let siege = scenario.add_creature(P0, "Placeholder Siege", 0, 0).id();
    let mut runner = scenario.build();
    make_into_siege(&mut runner, siege, P1, 5);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Battle(siege)),
        ])
        .expect("attacking P1 and a Siege protected by P1 should be legal");
    order_triggers_if_needed(&mut runner);
    assert_yuriko_stack_triggers_stripped(&runner, yuriko, 1);

    resolve_stack_to_priority(&mut runner);
    assert!(
        has_double_strike(&mut runner, bear_a),
        "CR 506.6: Siege battle co-attacker protected by P1 must NOT disqualify Bear A attacking P1 alone"
    );
    assert!(
        !has_double_strike(&mut runner, bear_b),
        "CR 506.6: Bear B attacked a battle, not a player, so it must NOT gain double strike"
    );
    assert!(!has_double_strike(&mut runner, yuriko));

    // Hostile negative: B alone attacking the Siege battle must NOT trigger.
    let mut battle_only = GameScenario::new_n_player(3, 42);
    battle_only.at_phase(Phase::PreCombatMain);
    let yuriko_2 = battle_only
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_only = battle_only.add_creature(P0, "Bear Only", 2, 2).id();
    let siege_2 = battle_only.add_creature(P0, "Placeholder Siege", 0, 0).id();
    let mut runner_battle = battle_only.build();
    make_into_siege(&mut runner_battle, siege_2, P1, 5);

    runner_battle.advance_to_combat();
    runner_battle
        .declare_attackers(&[(bear_only, AttackTarget::Battle(siege_2))])
        .expect("attacking a Siege alone should be legal");
    assert!(
        runner_battle.state().stack.is_empty(),
        "CR 506.6 + CR 508.3a: attacking a battle alone must NOT trigger 'attacks a player alone'"
    );
    assert!(!has_double_strike(&mut runner_battle, bear_only));
    assert!(!has_double_strike(&mut runner_battle, yuriko_2));
}

/// Row V6: CR 603.4 + CR 603.3b + CR 702.93a + CR 400.7 + CR 608.2k —
/// "attacks a player alone" is an event-time qualifier stripped from Yuriko's
/// stack entry (`condition == None`). When P0's **Young Wolf** (1/1 Undying)
/// attacks P1 alone into P1's **Powerstone Minefield**, APNAP (CR 603.3b) puts
/// Yuriko's trigger on the bottom and Powerstone Minefield's trigger on top;
/// Powerstone Minefield kills Young Wolf, Undying (CR 702.93a) returns it with
/// a `+1/+1` counter as a new object (CR 400.7) before Yuriko's trigger
/// resolves, and Yuriko's trigger grants double strike to neither the returned
/// Young Wolf nor Yuriko.
#[test]
fn yuriko_trigger_condition_stripped_and_ignores_undying_returned_attacker_cr_400_7() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yuriko = scenario
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let young_wolf = scenario
        .add_creature(P0, "Young Wolf", 1, 1)
        .with_subtypes(vec!["Wolf"])
        .from_oracle_text_with_keywords(&["Undying"], YOUNG_WOLF_ORACLE)
        .id();
    let minefield = scenario
        .add_enchantment_from_oracle(P1, "Powerstone Minefield", POWERSTONE_MINEFIELD_ORACLE)
        .id();
    let mut runner = scenario.build();

    let wolf_incarnation_before = runner.state().objects[&young_wolf].incarnation;

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(young_wolf, AttackTarget::Player(P1))])
        .expect("Young Wolf attacking P1 alone should be legal");
    order_triggers_if_needed(&mut runner);

    // CR 603.4: Yuriko's trigger has condition stripped (`None`).
    assert_yuriko_stack_triggers_stripped(&runner, yuriko, 1);
    // CR 603.3b: APNAP puts active player P0's Yuriko trigger on stack bottom
    // and non-active player P1's Powerstone Minefield trigger on stack top.
    assert_eq!(
        runner.state().stack.len(),
        2,
        "expected both Yuriko and Powerstone Minefield triggers on the stack"
    );
    assert_eq!(
        runner.state().stack[0].source_id,
        yuriko,
        "CR 603.3b: active player P0's Yuriko trigger must be on stack bottom"
    );
    assert_eq!(
        runner.state().stack[1].source_id,
        minefield,
        "CR 603.3b: non-active player P1's Powerstone Minefield trigger must be on stack top"
    );

    // Powerstone Minefield deals 2 lethal damage -> SBA destroys Young Wolf ->
    // Undying (CR 702.93a) returns Young Wolf with a +1/+1 counter as a new
    // object (CR 400.7) -> Yuriko's trigger resolves last.
    resolve_stack_to_priority(&mut runner);

    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Powerstone Minefield, Undying, and Yuriko resolve"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority after stack resolution, got {:?}",
        runner.state().waiting_for
    );

    let returned_wolf = &runner.state().objects[&young_wolf];
    assert_eq!(
        returned_wolf.zone,
        Zone::Battlefield,
        "CR 702.93a reach-guard: Undying must return Young Wolf to the battlefield"
    );
    assert_eq!(
        returned_wolf.controller, P0,
        "CR 702.93a: Young Wolf must return under its owner's (P0's) control"
    );
    assert!(
        returned_wolf.incarnation > wolf_incarnation_before,
        "CR 400.7 + CR 702.93a: returned Young Wolf must be a new object (advanced incarnation)"
    );
    assert_eq!(
        p1p1_counters(&runner, young_wolf),
        1,
        "CR 702.93a reach-guard: returned Young Wolf must enter with a +1/+1 counter from Undying"
    );
    assert!(
        !has_double_strike(&mut runner, young_wolf),
        "CR 400.7 + CR 608.2k: returned Young Wolf is a new object and must NOT gain double strike"
    );
    assert!(
        !has_double_strike(&mut runner, yuriko),
        "CR 400.7 + CR 608.2k: Yuriko must NOT gain fallback double strike when the attacker left and returned"
    );
}

/// Row V8: CR 506.6 + CR 805.10b — Two-Headed Giant combined team attack.
/// Subcase 1: P0's Grizzly Bears and teammate P1's Grizzly Bears both attack
/// P2 in the active team's combined attack -> neither attacks P2 alone, so
/// Yuriko triggers ZERO times.
/// Subcase 2: P0's Grizzly Bears attacks P2 while teammate P1's Grizzly Bears
/// attacks P3 -> P0's Bears attacks P2 alone, so Yuriko triggers ONCE and
/// grants double strike only to P0's Bears (not P1's Bears, not Yuriko).
#[test]
fn yuriko_two_headed_giant_teammate_co_attacker_cr_805_10b() {
    // Subcase 1: both teammates' creatures attack the same defending player P2.
    let mut same_player = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    same_player.at_phase(Phase::PreCombatMain);
    let yuriko_1 = same_player
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let p0_bear_1 = same_player.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p1_bear_1 = same_player.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner_1 = same_player.build();

    runner_1.advance_to_combat();
    runner_1
        .declare_attackers(&[
            (p0_bear_1, AttackTarget::Player(P2)),
            (p1_bear_1, AttackTarget::Player(P2)),
        ])
        .expect("CR 805.10b: combined 2HG team attack on P2 should be legal");
    // CR 805.10b: P0 staged a partial share (Yuriko herself is still
    // undeclared), so P1 is prompted next and stages empty; the merged
    // declaration then commits.
    runner_1
        .declare_attackers(&[])
        .expect("teammate stages an empty share");
    assert!(
        runner_1.state().stack.is_empty(),
        "CR 506.6 + CR 805.10b: teammate co-attacker on P2 disqualifies 'attacks a player alone'"
    );
    assert!(
        matches!(runner_1.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority with no triggers, got {:?}",
        runner_1.state().waiting_for
    );
    assert!(!has_double_strike(&mut runner_1, p0_bear_1));
    assert!(!has_double_strike(&mut runner_1, p1_bear_1));
    assert!(!has_double_strike(&mut runner_1, yuriko_1));

    // Subcase 2: P0's Bears attacks P2 while teammate P1's Bears attacks P3.
    let mut split_players = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    split_players.at_phase(Phase::PreCombatMain);
    let yuriko_2 = split_players
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let p0_bear_2 = split_players.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p1_bear_2 = split_players.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner_2 = split_players.build();

    runner_2.advance_to_combat();
    runner_2
        .declare_attackers(&[
            (p0_bear_2, AttackTarget::Player(P2)),
            (p1_bear_2, AttackTarget::Player(P3)),
        ])
        .expect("CR 805.10b: split 2HG team attack across P2 and P3 should be legal");
    // CR 805.10b: P0 staged a partial share (Yuriko herself is still
    // undeclared), so P1 is prompted next and stages empty; the merged
    // declaration then commits.
    runner_2
        .declare_attackers(&[])
        .expect("teammate stages an empty share");
    order_triggers_if_needed(&mut runner_2);
    assert_yuriko_stack_triggers_stripped(&runner_2, yuriko_2, 1);

    resolve_stack_to_priority(&mut runner_2);
    assert!(
        has_double_strike(&mut runner_2, p0_bear_2),
        "CR 506.6 + CR 805.10b + CR 702.4a: P0's Bears attacked P2 alone and must gain double strike"
    );
    assert!(
        !has_double_strike(&mut runner_2, p1_bear_2),
        "CR 506.6 + CR 805.10b: P1's Bears is controlled by teammate P1, not Yuriko's controller P0"
    );
    assert!(
        !has_double_strike(&mut runner_2, yuriko_2),
        "CR 608.2k: Yuriko stayed back and must NOT gain double strike"
    );
}

/// Row V7e: Serde backward-compatibility round-trip for `TriggerCondition::MinCoAttackers.scope`.
#[test]
fn min_co_attackers_scope_serde_backward_compatibility() {
    let legacy_json = r#"{"type":"MinCoAttackers","minimum":1}"#;
    let decoded: TriggerCondition =
        serde_json::from_str(legacy_json).expect("legacy MinCoAttackers JSON must deserialize");
    assert_eq!(
        decoded,
        TriggerCondition::MinCoAttackers {
            minimum: 1,
            filter: None,
            scope: CoAttackerScope::Any,
        }
    );
    let re_encoded = serde_json::to_string(&decoded).expect("re-serialize Any scope");
    assert!(
        !re_encoded.contains("scope"),
        "CoAttackerScope::Any must be omitted on serialization for fixture stability, got: {re_encoded}"
    );

    let same_target = TriggerCondition::MinCoAttackers {
        minimum: 1,
        filter: None,
        scope: CoAttackerScope::SameAttackTarget,
    };
    let encoded_same = serde_json::to_string(&same_target).expect("serialize SameAttackTarget");
    assert!(
        encoded_same.contains(r#""scope":"SameAttackTarget""#),
        "CoAttackerScope::SameAttackTarget must serialize explicitly, got: {encoded_same}"
    );
    let decoded_same: TriggerCondition =
        serde_json::from_str(&encoded_same).expect("round-trip SameAttackTarget");
    assert_eq!(decoded_same, same_target);
}

/// Row V2-R1: CR 506.6 + CR 608.2c + CR 608.2h + CR 608.2k + CR 701.9b —
/// Non-source Bear attacks P1 alone (Jiang Yanggu stays back) with 2+ cards in
/// hand and 1 prior discard earlier this turn via Merfolk Looter. Jiang
/// Yanggu's trigger pauses unconditionally on `WaitingFor::DiscardChoice`,
/// draws a card, and puts 2 `+1/+1` counters on Bear and 0 on Jiang Yanggu.
#[test]
fn jiang_yanggu_non_source_attacker_with_prior_discard_and_interactive_choice() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let looter = scenario
        .add_creature_from_oracle(P0, "Merfolk Looter", 1, 1, MERFOLK_LOOTER_ORACLE)
        .id();
    scenario.add_card_to_hand(P0, "Hand Card A");
    scenario.add_card_to_hand(P0, "Hand Card B");
    let draw_for_jiang = scenario.add_card_to_library_top(P0, "Draw For Jiang");
    let _draw_for_looter = scenario.add_card_to_library_top(P0, "Draw For Looter");
    let mut runner = scenario.build();

    // Real production prior-turn discard via Merfolk Looter (interactive choice).
    loot_once_in_main(
        &mut runner,
        looter,
        LooterDiscardExpectation::InteractiveChoice,
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .expect("solo attack by Bear on P1 should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    let cards = pass_priority_until_discard_choice(&mut runner, P0, jiang);
    let chosen = cards[0];
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("selecting a card to discard for Jiang Yanggu should succeed");
    resolve_stack_to_priority(&mut runner);

    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty after Jiang Yanggu's trigger resolves"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority after resolution, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&chosen),
        "CR 701.9a: chosen card must be in P0's graveyard"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&draw_for_jiang),
        "CR 121.1 + CR 608.2c: P0 must draw the top library card after discarding"
    );
    assert_eq!(
        cards_discarded_this_turn(&runner, P0),
        2,
        "CR 608.2h: both prior Merfolk Looter discard and Jiang Yanggu discard count this turn"
    );
    assert_eq!(
        p1p1_counters(&runner, bear),
        2,
        "CR 608.2h + CR 608.2k + CR 122.1a: triggering Bear must receive 2 +1/+1 counters"
    );
    assert_eq!(
        p1p1_counters(&runner, jiang),
        0,
        "CR 608.2k: Jiang Yanggu stayed back and must receive 0 +1/+1 counters"
    );
}

/// Row V2-R2: CR 506.6 + CR 603.2c + CR 608.2c + CR 608.2h + CR 608.2k —
/// In a 3-player game, Bear A attacking P1 and Bear B attacking P2 each attack
/// a player alone. Both triggers fire with distinct per-attacker `trigger_event`
/// bindings; after answering both interactive `DiscardChoice` prompts, the
/// first-resolved attacker gets 1 `+1/+1` counter, the second-resolved attacker
/// gets 2 `+1/+1` counters, and Jiang Yanggu gets 0.
#[test]
fn jiang_yanggu_multiplayer_split_solo_attacks_escalate_counters_1_then_2() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    scenario.add_card_to_hand(P0, "Hand Card A");
    scenario.add_card_to_hand(P0, "Hand Card B");
    scenario.add_card_to_library_top(P0, "Library Card 2");
    scenario.add_card_to_library_top(P0, "Library Card 1");
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Player(P2)),
        ])
        .expect("split solo attacks on P1 and P2 should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 2);

    // LIFO stack: bottom resolves second, top resolves first.
    let attackers = trigger_attackers_bottom_to_top(&runner, jiang);
    assert_eq!(attackers.len(), 2);
    let second_resolved = attackers[0];
    let first_resolved = attackers[1];
    assert_ne!(
        first_resolved, second_resolved,
        "each split-attack trigger must bind a distinct attacking creature"
    );
    assert!(
        (first_resolved == bear_a && second_resolved == bear_b)
            || (first_resolved == bear_b && second_resolved == bear_a),
        "trigger attackers must be {{bear_a, bear_b}}, got {attackers:?}"
    );

    // Resolve top trigger (1st discard -> 1 counter on first_resolved).
    let cards_1 = pass_priority_until_discard_choice(&mut runner, P0, jiang);
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards_1[0]],
        })
        .expect("first Jiang Yanggu DiscardChoice should succeed");

    // Resolve bottom trigger (2nd discard -> 2 counters on second_resolved).
    let cards_2 = pass_priority_until_discard_choice(&mut runner, P0, jiang);
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards_2[0]],
        })
        .expect("second Jiang Yanggu DiscardChoice should succeed");

    resolve_stack_to_priority(&mut runner);

    assert_eq!(cards_discarded_this_turn(&runner, P0), 2);
    assert_eq!(
        p1p1_counters(&runner, first_resolved),
        1,
        "CR 608.2h: first-resolved attacker must receive 1 +1/+1 counter"
    );
    assert_eq!(
        p1p1_counters(&runner, second_resolved),
        2,
        "CR 608.2h: second-resolved attacker must receive 2 +1/+1 counters"
    );
    assert_eq!(
        p1p1_counters(&runner, jiang),
        0,
        "CR 608.2k: Jiang Yanggu stayed back and must receive 0 +1/+1 counters"
    );
}

/// Row V2-R3: CR 506.6 negative — two creatures attacking the SAME player P1
/// must NOT trigger Jiang Yanggu.
#[test]
fn jiang_yanggu_two_attackers_on_same_player_do_not_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    scenario.add_card_to_hand(P0, "Hand Card A");
    scenario.add_card_to_hand(P0, "Hand Card B");
    scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Player(P1)),
        ])
        .expect("two attackers on P1 should be legal");

    assert!(
        runner.state().stack.is_empty(),
        "CR 506.6: neither creature attacked P1 alone, so Jiang Yanggu must not trigger"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected WaitingFor::Priority with no DiscardChoice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(p1p1_counters(&runner, bear_a), 0);
    assert_eq!(p1p1_counters(&runner, bear_b), 0);
    assert_eq!(p1p1_counters(&runner, jiang), 0);
    assert_eq!(runner.state().players[P0.0 as usize].hand.len(), 2);
    assert_eq!(cards_discarded_this_turn(&runner, P0), 0);
}

/// Row V2-R4: CR 506.6 + official 2026-08-21 ruling — Bear A attacking P1
/// alongside Bear B attacking a planeswalker controlled by P1 triggers Jiang
/// Yanggu ONCE for Bear A only.
#[test]
fn jiang_yanggu_planeswalker_co_attacker_triggers_once_for_player_attacker_only() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear_a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let bear_b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let pw_p1 = scenario
        .add_planeswalker_from_oracle(P1, "Jace Stand-in", "Jace", 4, "+1: You gain 1 life.")
        .id();
    scenario.add_card_to_hand(P0, "Hand Card A");
    scenario.add_card_to_hand(P0, "Hand Card B");
    scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear_a, AttackTarget::Player(P1)),
            (bear_b, AttackTarget::Planeswalker(pw_p1)),
        ])
        .expect("attacking P1 and P1's planeswalker should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    let cards = pass_priority_until_discard_choice(&mut runner, P0, jiang);
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[0]],
        })
        .expect("selecting a card to discard for Jiang Yanggu should succeed");
    resolve_stack_to_priority(&mut runner);

    assert_eq!(cards_discarded_this_turn(&runner, P0), 1);
    assert_eq!(
        p1p1_counters(&runner, bear_a),
        1,
        "CR 506.6: planeswalker co-attacker must not disqualify Bear A attacking P1 alone"
    );
    assert_eq!(
        p1p1_counters(&runner, bear_b),
        0,
        "CR 506.6: Bear B attacked a planeswalker, not a player"
    );
    assert_eq!(p1p1_counters(&runner, jiang), 0);
}

/// Row V2-R5: CR 121.1 + CR 608.2c + CR 608.2h — empty hand and 0 prior
/// discards: no `DiscardChoice` prompt, P0 still draws 1 card, and Bear gets 0
/// `+1/+1` counters.
#[test]
fn jiang_yanggu_empty_hand_zero_prior_discards_draws_and_places_zero_counters() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let drawn_card = scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    assert!(runner.state().players[P0.0 as usize].hand.is_empty());

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    // Unconditionally asserts WaitingFor::Priority (fails if DiscardChoice ever appears).
    resolve_stack_to_priority(&mut runner);

    assert_eq!(
        runner.state().players[P0.0 as usize].hand.len(),
        1,
        "CR 121.1 + CR 608.2c: P0 must still draw 1 card with an empty hand"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&drawn_card),
        "positive reach-guard: top library card must be drawn into P0's hand"
    );
    assert_eq!(cards_discarded_this_turn(&runner, P0), 0);
    assert_eq!(p1p1_counters(&runner, bear), 0);
    assert_eq!(p1p1_counters(&runner, jiang), 0);
}

/// Row V2-R6: CR 121.1 + CR 608.2c + CR 608.2h + CR 608.2k — empty hand with 1
/// prior discard earlier this turn (driven via Merfolk Looter auto-discard):
/// Jiang Yanggu's trigger does not prompt for discard, still draws 1 card, and
/// puts 1 `+1/+1` counter on Bear from the prior discard.
#[test]
fn jiang_yanggu_empty_hand_with_prior_discard_draws_and_places_one_counter() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let looter = scenario
        .add_creature_from_oracle(P0, "Merfolk Looter", 1, 1, MERFOLK_LOOTER_ORACLE)
        .id();
    let draw_for_jiang = scenario.add_card_to_library_top(P0, "Draw For Jiang");
    let _draw_for_looter = scenario.add_card_to_library_top(P0, "Draw For Looter");
    let mut runner = scenario.build();

    // Empty hand + Merfolk Looter draws 1 then auto-discards 1 -> hand empty again with 1 discard.
    loot_once_in_main(&mut runner, looter, LooterDiscardExpectation::AutoDiscard);
    assert!(
        runner.state().players[P0.0 as usize].hand.is_empty(),
        "P0 hand must be empty again before combat"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    // Unconditionally resolves without DiscardChoice.
    resolve_stack_to_priority(&mut runner);

    assert_eq!(runner.state().players[P0.0 as usize].hand.len(), 1);
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&draw_for_jiang),
        "CR 121.1 + CR 608.2c: P0 must draw the next library card"
    );
    assert_eq!(cards_discarded_this_turn(&runner, P0), 1);
    assert_eq!(
        p1p1_counters(&runner, bear),
        1,
        "CR 608.2c + CR 608.2h + CR 608.2k: prior discard must put 1 +1/+1 counter on Bear even when Jiang Yanggu's own discard had an empty hand"
    );
    assert_eq!(p1p1_counters(&runner, jiang), 0);
}

/// Row V2-R7: CR 400.7 + CR 608.2c + CR 608.2k — if the lone attacking creature
/// leaves the battlefield and returns via **Momentary Blink** before Jiang
/// Yanggu's trigger resolves, Discard and Draw still execute, and 0 `+1/+1`
/// counters are placed on either the returned creature (a new object per
/// CR 400.7) or on Jiang Yanggu.
#[test]
fn jiang_yanggu_attacker_leaves_battlefield_before_resolution_still_discards_draws_and_places_zero_counters(
) {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::White);
    scenario.add_basic_land(P0, ManaColor::White);
    let momentary_blink = scenario
        .add_spell_to_hand_from_oracle(P0, "Momentary Blink", true, MOMENTARY_BLINK_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    scenario.add_card_to_hand(P0, "Hand Card A");
    scenario.add_card_to_hand(P0, "Hand Card B");
    let drawn_card = scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bear, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    let bear_incarnation_before = runner.state().objects[&bear].incarnation;

    // Blink Grizzly Bears via Momentary Blink while Jiang Yanggu's trigger is on the stack (CR 400.7).
    let _ = runner.cast(momentary_blink).target_object(bear).commit();
    runner.resolve_top();

    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&momentary_blink),
        "reach-guard: Momentary Blink must resolve to P0's graveyard"
    );
    let returned_bear = &runner.state().objects[&bear];
    assert_eq!(
        returned_bear.zone,
        Zone::Battlefield,
        "reach-guard: Momentary Blink must return Grizzly Bears to the battlefield"
    );
    assert_eq!(
        returned_bear.controller, P0,
        "Momentary Blink must return Grizzly Bears under its owner's (P0's) control"
    );
    assert!(
        returned_bear.incarnation > bear_incarnation_before,
        "CR 400.7 reach-guard: blinked Grizzly Bears must be a new object (advanced incarnation)"
    );
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    let cards = pass_priority_until_discard_choice(&mut runner, P0, jiang);
    let chosen = cards[0];
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .expect("selecting a card to discard for Jiang Yanggu should succeed");
    resolve_stack_to_priority(&mut runner);

    // Positive reach-guard: earlier instructions (Discard + Draw) still executed (CR 608.2c).
    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&chosen),
        "CR 608.2c: Discard must still execute after attacker was blinked"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&drawn_card),
        "CR 608.2c + CR 121.1: Draw must still execute after attacker was blinked"
    );
    assert_eq!(cards_discarded_this_turn(&runner, P0), 1);

    // CR 400.7 + CR 608.2k: blinked attacker returned as a new object on the
    // battlefield and must receive 0 counters (discriminates TriggeringSource vs ParentTarget).
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "blinked Grizzly Bears must remain on the battlefield"
    );
    assert_eq!(
        p1p1_counters(&runner, bear),
        0,
        "CR 400.7 + CR 608.2k: blinked Grizzly Bears is a new object and must receive 0 +1/+1 counters"
    );
    assert_eq!(
        p1p1_counters(&runner, jiang),
        0,
        "CR 608.2k: Jiang Yanggu must NOT receive fallback counters when attacker was blinked"
    );
}

/// Row V2-R8: CR 506.6 + CR 608.2c + CR 608.2k + CR 701.9a — Jiang Yanggu
/// attacks P1 alone himself with 1 card in hand: forced auto-discard 1, draws
/// 1, and puts 1 `+1/+1` counter on Jiang Yanggu.
#[test]
fn jiang_yanggu_attacks_alone_himself_gets_counter() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let jiang = add_jiang_yanggu(&mut scenario, P0);
    let only_hand_card = scenario.add_card_to_hand(P0, "Only Hand Card");
    let drawn_card = scenario.add_card_to_library_top(P0, "Library Card");
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(jiang, AttackTarget::Player(P1))])
        .expect("Jiang Yanggu attacking P1 alone should be legal");
    order_triggers_if_needed(&mut runner);
    assert_source_stack_triggers_stripped(&runner, jiang, "Jiang Yanggu, Alone", 1);

    // 1-card hand takes forced auto-discard path (no WaitingFor::DiscardChoice).
    resolve_stack_to_priority(&mut runner);

    assert!(
        runner.state().players[P0.0 as usize]
            .graveyard
            .contains(&only_hand_card),
        "CR 701.9a: sole card in hand must be auto-discarded"
    );
    assert!(
        runner.state().players[P0.0 as usize]
            .hand
            .contains(&drawn_card),
        "CR 121.1: P0 must draw the top library card"
    );
    assert_eq!(cards_discarded_this_turn(&runner, P0), 1);
    assert_eq!(
        p1p1_counters(&runner, jiang),
        1,
        "CR 506.6 + CR 608.2k: Jiang Yanggu attacking alone himself must receive 1 +1/+1 counter"
    );
}

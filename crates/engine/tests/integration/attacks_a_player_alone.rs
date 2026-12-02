//! CR 506.6 ("attacks a player alone") runtime integration tests and serde
//! backward-compatibility tests.
//!
//! Covers **Yuriko, Blade of the Mighty** (verbatim Oracle text) across
//! multiplayer split attacks, same-player suppression, the official 2026-08-21
//! ruling for planeswalker and Siege battle co-attackers, CR 603.4 / CR 508.4
//! event-time-only condition stripping, and CR 506.5 contrast via **Agent 13,
//! Sharon Carter**.

use engine::game::combat::{AttackTarget, AttackerInfo};
use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones;
use engine::types::ability::{ChosenAttribute, CoAttackerScope, TriggerCondition};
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

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Yuriko, Blade of the Mighty`).
const YURIKO_ORACLE: &str =
    "During combat, players can't cast spells or activate abilities that aren't mana abilities.\n\
Whenever a creature you control attacks a player alone, it gains double strike until end of turn.";

/// Verbatim Oracle text from MTGJSON AtomicCards.json (`Agent 13, Sharon Carter`).
const AGENT_13_ORACLE: &str =
    "Whenever a creature you control attacks alone, investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")";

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
                .is_some_and(|obj| obj.name.eq_ignore_ascii_case("Clue"))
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
        runner
            .act(GameAction::PassPriority)
            .expect("PassPriority should advance stack resolution");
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
    obj.power = None;
    obj.toughness = None;
    obj.base_power = None;
    obj.base_toughness = None;
    obj.defense = Some(printed_defense);
    obj.base_defense = Some(printed_defense);
    obj.counters.insert(CounterType::Defense, printed_defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

fn assert_yuriko_stack_triggers_stripped(runner: &GameRunner, yuriko: ObjectId, expected: usize) {
    let yuriko_entries: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == yuriko)
        .collect();
    assert_eq!(
        yuriko_entries.len(),
        expected,
        "expected {expected} Yuriko trigger(s) on stack, got {}",
        yuriko_entries.len()
    );
    for entry in yuriko_entries {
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

/// Row V6: CR 603.4 + CR 508.4 + CR 608.2k — "attacks a player alone" is an
/// event-time qualifier stripped from the stack entry. It still resolves when:
/// (a) another attacker is added attacking P1 before resolution (CR 508.4), OR
/// (b) the lone attacker is removed from combat while still on the battlefield;
/// and (c) if the attacker leaves the battlefield before resolution, resolution
/// completes cleanly without granting double strike to Yuriko.
#[test]
fn yuriko_trigger_condition_stripped_and_survives_combat_mutation_cr_603_4() {
    // Subcase (a): another creature enters attacking P1 before resolution.
    let mut scenario_a = GameScenario::new_n_player(3, 42);
    scenario_a.at_phase(Phase::PreCombatMain);
    let yuriko_a = scenario_a
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_a = scenario_a.add_creature(P0, "Bear A", 2, 2).id();
    let late_attacker = scenario_a.add_creature(P0, "Late Attacker", 2, 2).id();
    let mut runner_a = scenario_a.build();

    runner_a.advance_to_combat();
    runner_a
        .declare_attackers(&[(bear_a, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner_a);
    assert_yuriko_stack_triggers_stripped(&runner_a, yuriko_a, 1);

    // Simulate a creature put onto the battlefield attacking P1 before resolution (CR 508.4).
    runner_a
        .state_mut()
        .combat
        .as_mut()
        .expect("combat active")
        .attackers
        .push(AttackerInfo::new(
            late_attacker,
            AttackTarget::Player(P1),
            P1,
        ));

    resolve_stack_to_priority(&mut runner_a);
    assert!(
        has_double_strike(&mut runner_a, bear_a),
        "CR 603.4 + CR 508.4: adding another attacker on P1 before resolution must NOT cancel Yuriko's trigger"
    );
    assert!(!has_double_strike(&mut runner_a, late_attacker));
    assert!(!has_double_strike(&mut runner_a, yuriko_a));

    // Subcase (b): lone attacker is removed from combat (still on battlefield) before resolution.
    let mut scenario_b = GameScenario::new_n_player(3, 42);
    scenario_b.at_phase(Phase::PreCombatMain);
    let yuriko_b = scenario_b
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_b = scenario_b.add_creature(P0, "Bear B", 2, 2).id();
    let mut runner_b = scenario_b.build();

    runner_b.advance_to_combat();
    runner_b
        .declare_attackers(&[(bear_b, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner_b);
    assert_yuriko_stack_triggers_stripped(&runner_b, yuriko_b, 1);

    runner_b
        .state_mut()
        .combat
        .as_mut()
        .expect("combat active")
        .attackers
        .clear();

    resolve_stack_to_priority(&mut runner_b);
    assert!(
        has_double_strike(&mut runner_b, bear_b),
        "CR 603.4: removing Bear B from combat before resolution must NOT cancel Yuriko's trigger"
    );
    assert!(!has_double_strike(&mut runner_b, yuriko_b));

    // Subcase (c): hostile zone-departure — Bear C leaves the battlefield
    // before Yuriko's trigger resolves (CR 400.7 + CR 608.2k).
    let mut scenario_c = GameScenario::new_n_player(3, 42);
    scenario_c.at_phase(Phase::PreCombatMain);
    let yuriko_c = scenario_c
        .add_creature_from_oracle(P0, "Yuriko, Blade of the Mighty", 2, 3, YURIKO_ORACLE)
        .id();
    let bear_c = scenario_c.add_creature(P0, "Bear C", 2, 2).id();
    let mut runner_c = scenario_c.build();

    runner_c.advance_to_combat();
    runner_c
        .declare_attackers(&[(bear_c, AttackTarget::Player(P1))])
        .expect("solo attack should be legal");
    order_triggers_if_needed(&mut runner_c);
    assert_yuriko_stack_triggers_stripped(&runner_c, yuriko_c, 1);

    let mut events = Vec::new();
    zones::move_to_zone(runner_c.state_mut(), bear_c, Zone::Graveyard, &mut events);

    resolve_stack_to_priority(&mut runner_c);
    assert!(
        !has_double_strike(&mut runner_c, yuriko_c),
        "CR 400.7 + CR 608.2k: when Bear C leaves the battlefield before resolution, Yuriko must NOT gain double strike"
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

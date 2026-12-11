use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::Zone;

const ELMINSTER: &str = "Whenever you scry, the next instant or sorcery spell you cast this turn costs {X} less to cast, where X is the number of cards looked at while scrying this way.\n[+2]: Draw a card, then scry 2.";
const KAZA: &str = "Flying, haste\n{T}: The next instant or sorcery spell you cast this turn costs {X} less to cast, where X is the number of Wizards you control as this ability resolves.";
const MUSE: &str = "Flying\nWhenever this creature attacks, the next instant or sorcery spell you cast this turn costs {X} less to cast, where X is this creature's power as this ability resolves.";
const CULTIST: &str = "Devoid (This card has no color.)\nWhen you cast this spell, remove all counters from up to one target permanent or opponent. The next spell you cast this turn costs {1} less to cast for each counter removed this way.\nDeathtouch";

fn add_payoff(scenario: &mut GameScenario, instant: bool) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Payoff", instant, "You gain 1 life.")
        .with_mana_cost(ManaCost::generic(5))
        .id()
}

fn assert_mana_paid(runner: &mut GameRunner, spell: ObjectId, expected: usize) {
    for _ in 0..5 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let before = runner.state().players[0].mana_pool.total();
    let outcome = runner.cast(spell).resolve();
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        before - outcome.state().players[0].mana_pool.total(),
        expected,
        "mana actually paid"
    );
}

fn elminster(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .at_phase(Phase::PostCombatMain)
        .with_library_top(P0, &["First", "Second", "Third"])
        .with_library_top(P1, &["Opponent draw"]);
    scenario
        .add_planeswalker_from_oracle(P0, "Elminster", "Elminster", 5, ELMINSTER)
        .id()
}

fn activate_scry(runner: &mut GameRunner, source_id: ObjectId, expected_look_counts: &[usize]) {
    runner
        .act(GameAction::ActivateAbility {
            source_id,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the scry ability");
    runner.advance_until_stack_empty();
    for &expected_look_count in expected_look_counts {
        let WaitingFor::ScryChoice { player, cards } = runner.state().waiting_for.clone() else {
            panic!("expected ScryChoice, got {}", runner.waiting_for_kind());
        };
        assert_eq!(player, P0);
        assert_eq!(cards.len(), expected_look_count);
        runner
            .act(GameAction::SelectCards { cards })
            .expect("keep the looked-at cards on top");
    }
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn elminster_sums_actual_look_counts_for_only_the_first_qualifying_spell() {
    let mut scenario = GameScenario::new();
    elminster(&mut scenario);
    let double_scry = scenario
        .add_artifact_from_oracle(P0, "Scry fixture", "{T}: Draw a card, then scry 3. Scry 1.")
        .id();
    let creature = scenario
        .add_creature_to_hand(P0, "Bear", 2, 2)
        .with_mana_cost(ManaCost::generic(5))
        .id();
    let first = add_payoff(&mut scenario, true);
    let second = add_payoff(&mut scenario, true);
    let mut runner = scenario.build();

    activate_scry(&mut runner, double_scry, &[2, 1]);
    assert_eq!(runner.state().players[0].library.len(), 2);
    assert_mana_paid(&mut runner, creature, 5);
    assert_mana_paid(&mut runner, first, 2);
    assert_mana_paid(&mut runner, second, 5);
}

#[test]
fn elminster_unused_reduction_expires_at_cleanup() {
    let mut scenario = GameScenario::new();
    let elminster = elminster(&mut scenario);
    let payoff = add_payoff(&mut scenario, true);
    let mut runner = scenario.build();

    activate_scry(&mut runner, elminster, &[2]);
    assert_eq!(runner.state().pending_spell_cost_reductions.len(), 1);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().pending_spell_cost_reductions.is_empty());

    // P0 must have priority to cast an instant on P1's turn.
    runner
        .act(GameAction::PassPriority)
        .expect("pass P1 priority");
    assert_mana_paid(&mut runner, payoff, 5);
}

#[test]
fn kaza_counts_friendly_wizards_at_resolution_and_locks_the_discount() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaza = scenario
        .add_creature_from_oracle(P0, "Kaza, Roil Chaser", 1, 2, KAZA)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let wizard = scenario
        .add_creature(P0, "Wizard staying through resolution", 2, 2)
        .with_subtypes(vec!["Wizard"])
        .id();
    let response_victim = scenario
        .add_creature(P0, "Wizard leaving in response", 2, 2)
        .with_subtypes(vec!["Wizard"])
        .id();
    scenario
        .add_creature(P1, "Opposing Wizard", 2, 2)
        .with_subtypes(vec!["Wizard"]);
    scenario.add_creature(P0, "Friendly Bear", 2, 2);
    let destroyer = scenario
        .add_artifact_from_oracle(P0, "Destruction fixture", "{0}: Destroy target creature.")
        .id();
    let payoff = add_payoff(&mut scenario, true);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: kaza,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kaza");
    assert_eq!(runner.state().stack.len(), 1);
    runner
        .activate(destroyer, 0)
        .target_object(response_victim)
        .resolve();
    runner.advance_until_stack_empty();
    assert!(runner
        .state()
        .objects
        .values()
        .any(|obj| obj.name == "Wizard leaving in response" && obj.zone == Zone::Graveyard));

    runner
        .activate(destroyer, 0)
        .target_object(wizard)
        .resolve();
    assert!(runner
        .state()
        .objects
        .values()
        .any(|obj| obj.name == "Wizard staying through resolution" && obj.zone == Zone::Graveyard));
    assert_mana_paid(&mut runner, payoff, 3);
}

fn muse_pump_in_response(source_leaves: bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let muse = scenario
        .add_creature_from_oracle(P0, "Maelstrom Muse", 2, 4, MUSE)
        .id();
    let pump = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Pump fixture",
            true,
            "Target creature gets +1/+1 until end of turn.",
        )
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let destroy = scenario
        .add_spell_to_hand_from_oracle(P0, "Destruction fixture", true, "Destroy target creature.")
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let later_pump = scenario
        .add_artifact_from_oracle(
            P0,
            "Later pump fixture",
            "{T}: Target creature gets +2/+2 until end of turn.",
        )
        .id();
    let payoff = add_payoff(&mut scenario, false);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(muse, AttackTarget::Player(P1))])
        .expect("attack with Muse");
    assert_eq!(runner.state().stack.len(), 1);

    // Pass only the pump's priority round so the attack trigger remains pending.
    runner.cast(pump).target_object(muse).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().objects[&muse].power, Some(3));

    if source_leaves {
        runner.cast(destroy).target_object(muse).commit();
        runner.pass_both_players();
        assert_eq!(runner.state().stack.len(), 1);
        assert!(!runner.state().battlefield.contains(&muse));
    }
    runner.advance_until_stack_empty();
    if !source_leaves {
        runner.activate(later_pump, 0).target_object(muse).resolve();
        assert_eq!(runner.state().objects[&muse].power, Some(5));
    }
    for _ in 0..20 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass combat priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            ref prompt => panic!("unexpected combat prompt: {prompt:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_mana_paid(&mut runner, payoff, 2);
}

#[test]
fn maelstrom_muse_counts_a_pump_in_response() {
    muse_pump_in_response(false);
}

#[test]
fn maelstrom_muse_uses_last_known_power_if_it_leaves_in_response() {
    muse_pump_in_response(true);
}

#[test]
fn mutated_cultist_reduces_the_next_spell_by_counters_removed_from_a_permanent() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cultist = scenario
        .add_creature_to_hand_from_oracle(P0, "Mutated Cultist", 1, 3, CULTIST)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .with_subtypes(vec!["Eldrazi", "Horror"])
        .id();
    let target = scenario.add_creature(P0, "Counter bearer", 2, 2).id();
    scenario.with_counter(target, CounterType::Plus1Plus1, 2);
    scenario.with_counter(target, CounterType::Stun, 1);
    scenario.with_mana_pool(
        P0,
        [ManaType::Black, ManaType::Colorless, ManaType::Colorless]
            .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .to_vec(),
    );
    let payoff = add_payoff(&mut scenario, true);
    let mut runner = scenario.build();

    let outcome = runner.cast(cultist).target_object(target).resolve();
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_zone(&[cultist], Zone::Battlefield);
    assert!(outcome.state().objects[&target].counters.is_empty());
    assert_mana_paid(&mut runner, payoff, 2);
}

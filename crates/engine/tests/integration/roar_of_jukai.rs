use engine::game::combat::AttackTarget;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const ROAR_OF_JUKAI: &str = "If you control a Forest, each blocked creature gets +2/+2 until end of turn.\nSplice onto Arcane—An opponent gains 5 life. (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)";

#[test]
fn direct_cast_pumps_only_the_blocked_creature_and_changes_no_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Roar of Jukai", true, ROAR_OF_JUKAI)
        .with_subtypes(vec!["Arcane"])
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Green],
        })
        .id();
    let attacker = scenario.add_vanilla(P0, 2, 2);
    let blocker = scenario.add_vanilla(P1, 2, 2);
    let forests = [(); 3].map(|()| scenario.add_basic_land(P0, ManaColor::Green));

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare an attacker");
    // CR 508.2 + CR 117.4: Both players can pass before blockers are declared.
    for _ in 0..2 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority after declaring attackers");
    }
    runner
        .declare_blockers(&[(blocker, attacker)])
        .expect("declare a blocker");
    for forest in forests {
        let selection = activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| {
                selection.source.object_id == forest && selection.mana_type == ManaType::Green
            })
            .expect("the Forest produces green mana");
        runner
            .act(GameAction::TapLandForMana {
                selection,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("tap the Forest for green mana");
    }
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);

    let outcome = runner.cast(spell).resolve();
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    outcome.assert_zone(&[spell], Zone::Graveyard);
    // CR 509.1h: The attacker is blocked. The creature blocking it is not.
    outcome.assert_power_toughness(attacker, 4, 4);
    outcome.assert_power_toughness(blocker, 2, 2);
    // CR 702.47a: The life gain is a splice cost and does not apply on a direct cast.
    outcome.assert_life_delta(P0, 0);
    outcome.assert_life_delta(P1, 0);
}

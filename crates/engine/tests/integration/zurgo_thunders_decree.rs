//! CR 702.181a + CR 101.2: Mobilize still triggers when sacrifice is prohibited.
use engine::game::casting::find_eligible_sacrifice_targets;
use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{TargetFilter, TypedFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ZURGO: &str = r#"Mobilize 2 (Whenever this creature attacks, create two tapped and attacking 1/1 red Warrior creature tokens. Sacrifice them at the beginning of the next end step.)
During your end step, Warrior tokens you control have "This token can't be sacrificed.""#;

fn tokens(runner: &GameRunner, subtype: &str) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.is_token && obj.card_types.subtypes.iter().any(|s| s == subtype)
        })
        .collect()
}

// Continue from the current priority window. Re-entering a step would
// repeat its turn-based action or queue its beginning triggers again.
fn pass_to(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..40 {
        if runner.state().phase == phase {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            WaitingFor::DeclareAttackers { .. } if runner.state().active_player == P1 => {
                runner.declare_attackers(&[]).unwrap();
            }
            other => panic!("unexpected prompt before {phase:?}: {other:?}"),
        }
    }
    panic!("did not reach {phase:?} from {:?}", runner.state().phase);
}

fn mobilize(runner: &mut GameRunner, attacker: ObjectId, count: usize) -> Vec<ObjectId> {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    let warriors = tokens(runner, "Warrior");
    assert_eq!(warriors.len(), count);
    pass_to(runner, Phase::PostCombatMain);
    warriors
}

fn resolve_mobilize_sacrifice(runner: &mut GameRunner) {
    pass_to(runner, Phase::End);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn only_controlled_warrior_tokens_are_protected_during_your_end_step() {
    let mut game = GameScenario::new();
    game.at_phase(Phase::PreCombatMain);
    game.with_library_top(P1, &["Plains", "Plains"]);
    let zurgo = game
        .add_creature(P0, "Zurgo, Thunder's Decree", 2, 4)
        .as_legendary()
        .with_subtypes(vec!["Orc", "Warrior"])
        .from_oracle_text_with_keywords(&["Mobilize"], ZURGO)
        .id();
    let [seer, opposing_seer] = [P0, P1].map(|player| {
        game.add_creature(player, "Viscera Seer", 1, 1)
            .with_subtypes(vec!["Vampire", "Wizard"])
            .from_oracle_text("Sacrifice a creature: Scry 1. (Look at the top card of your library. You may put that card on the bottom.)")
            .id()
    });
    game.add_basic_land(P1, ManaColor::White);
    game.add_basic_land(P1, ManaColor::White);
    let secure = game
        .add_spell_to_hand_from_oracle(
            P1,
            "Secure the Wastes",
            true,
            "Create X 1/1 white Warrior creature tokens.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{W}"))
        .id();
    game.add_basic_land(P0, ManaColor::White);
    game.add_basic_land(P0, ManaColor::White);
    let raise = game
        .add_spell_to_hand_from_oracle(
            P0,
            "Raise the Alarm",
            true,
            "Create two 1/1 white Soldier creature tokens.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let mut runner = game.build();
    let warriors = mobilize(&mut runner, zurgo, 2);
    runner.cast(raise).resolve();
    let soldiers = tokens(&runner, "Soldier");
    assert_eq!(soldiers.len(), 2);
    let eligible = |r: &GameRunner| {
        find_eligible_sacrifice_targets(
            r.state(),
            P0,
            seer,
            None,
            &TargetFilter::Typed(TypedFilter::creature()),
        )
    };
    let before = eligible(&runner);
    assert!(
        warriors.iter().all(|w| before.contains(w)),
        "protection started before the end step"
    );
    resolve_mobilize_sacrifice(&mut runner);
    assert!(runner.state().delayed_triggers.is_empty());
    assert_eq!(tokens(&runner, "Warrior"), warriors);
    let protected = eligible(&runner);
    assert!(warriors.iter().all(|w| !protected.contains(w)));
    assert!(protected.contains(&zurgo), "Zurgo is a nontoken Warrior");
    assert!(
        soldiers.iter().all(|s| protected.contains(s)),
        "Soldiers are not Warriors"
    );

    // CR 701.21a: test P1's Warrior with P1's own sacrifice outlet.
    runner.pass_holding_team().unwrap();
    runner.cast(secure).x(1).resolve();
    let opposing: Vec<_> = tokens(&runner, "Warrior")
        .into_iter()
        .filter(|id| runner.state().objects[id].controller == P1)
        .collect();
    let [opposing_warrior] = opposing[..] else {
        panic!("expected one opposing Warrior, got {opposing:?}");
    };
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::End);
    let after_secure = eligible(&runner);
    assert!(warriors.iter().all(|w| !after_secure.contains(w)));
    runner.pass_holding_team().unwrap();
    runner
        .act(GameAction::ActivateAbility {
            source_id: opposing_seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { player: P1, kind: PayCostKind::Sacrifice, choices, count: 1, .. }
                if choices.contains(&opposing_warrior)
        ),
        "P1 must be able to sacrifice its Warrior: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![opposing_warrior],
        })
        .unwrap();
    assert_eq!(tokens(&runner, "Warrior"), warriors);
    runner.resolve_top();
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::ScryChoice { player: P1, cards } if cards.len() == 1
    ));
    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .unwrap();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    pass_to(&mut runner, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    pass_to(&mut runner, Phase::End);
    assert_eq!(runner.state().active_player, P1);
    let opponent_end = eligible(&runner);
    assert!(warriors.iter().all(|w| opponent_end.contains(w)));
}

/// CR 609.3 + CR 702.181a: the same delayed trigger sacrifices each token it can.
#[test]
fn mobilize_sacrifices_only_the_token_that_lost_its_creature_types() {
    let db = shared_card_db().expect("integration card data");
    let mut game = GameScenario::new();
    game.at_phase(Phase::PreCombatMain);
    let zurgo = game.add_real_card(P0, "Zurgo, Thunder's Decree", Zone::Battlefield, db);
    let amoeboid = game.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db);
    let mut runner = game.build();
    // CR 205.3m: install the game's creature type vocabulary for type loss.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    evaluate_layers(runner.state_mut());

    let warriors = mobilize(&mut runner, zurgo, 2);
    let [warrior, stripped] = warriors[..] else {
        panic!("expected two Mobilize tokens, got {warriors:?}");
    };
    runner
        .activate(amoeboid, 1)
        .target_object(stripped)
        .resolve();
    runner.advance_until_stack_empty();
    assert!(runner.state().battlefield.contains(&stripped));
    assert!(runner.state().objects[&stripped]
        .card_types
        .subtypes
        .is_empty());
    assert_eq!(tokens(&runner, "Warrior"), [warrior]);

    resolve_mobilize_sacrifice(&mut runner);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(tokens(&runner, "Warrior"), [warrior]);
    assert!(!runner.state().battlefield.contains(&stripped));
}

#[test]
fn unprotected_mobilize_sacrifices_the_warrior() {
    let mut game = GameScenario::new();
    game.at_phase(Phase::PreCombatMain);
    let lancer = game.add_creature(P0, "Dragonback Lancer", 3, 3)
        .with_subtypes(vec!["Human", "Soldier"])
        .from_oracle_text_with_keywords(&["Flying", "Mobilize"], "Flying\nMobilize 1 (Whenever this creature attacks, create a tapped and attacking 1/1 red Warrior creature token. Sacrifice it at the beginning of the next end step.)").id();
    let mut runner = game.build();
    let warriors = mobilize(&mut runner, lancer, 1);
    resolve_mobilize_sacrifice(&mut runner);
    assert!(!runner.state().battlefield.contains(&warriors[0]));
}

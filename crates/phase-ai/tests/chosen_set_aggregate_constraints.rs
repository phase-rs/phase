use engine::ai_support::AiDecisionContract;
use engine::database::CardDatabase;
use engine::game::perf_counters::zone_selection_simulations;
use engine::game::players::is_alive;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use phase_ai::config::AiConfig;
use phase_ai::planner::PlannerServices;
use phase_ai::policies::PolicyRegistry;
use phase_ai::search::{choose_action, score_candidates_for_parallel_worker};
use rand::{rngs::SmallRng, SeedableRng};

fn eerie_board(other_card: &str, valakut: bool) -> (GameRunner, [ObjectId; 12]) {
    eerie_board_with_opponent(other_card, valakut, None)
}

fn eerie_board_with_opponent(
    other_card: &str,
    valakut: bool,
    opponent_permanent: Option<&str>,
) -> (GameRunner, [ObjectId; 12]) {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mana = [
        ManaType::White,
        ManaType::White,
        ManaType::Black,
        ManaType::Black,
        ManaType::Black,
        ManaType::Green,
        ManaType::Green,
    ]
    .into_iter()
    .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
    .collect();
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_mana_pool(P0, mana);
    scenario.with_library_top(P0, &["Plains"]);
    scenario.with_library_top(P1, &["Plains"]);
    if let Some(name) = opponent_permanent {
        scenario.with_life(P0, 20).with_life(P1, 20);
        scenario.add_real_card(P1, name, Zone::Battlefield, &db);
    }
    if valakut {
        scenario.with_life(P1, 5);
        scenario.add_real_card(P0, "Valakut, the Molten Pinnacle", Zone::Battlefield, &db);
        for _ in 0..4 {
            scenario.add_real_card(P0, "Mountain", Zone::Battlefield, &db);
        }
    }
    let eerie = scenario.add_real_card(P0, "Eerie Ultimatum", Zone::Hand, &db);
    let pool = [
        "Plains",
        "Island",
        "Swamp",
        "Forest",
        "Wastes",
        "Mountain",
        "Snow-Covered Mountain",
        "Snow-Covered Plains",
        "Snow-Covered Island",
        "Snow-Covered Swamp",
        "Snow-Covered Forest",
        other_card,
    ]
    .map(|name| scenario.add_real_card(P0, name, Zone::Graveyard, &db));
    let mut runner = scenario.build();
    runner
        .act(GameAction::CastSpell {
            object_id: eerie,
            card_id: runner.state().objects[&eerie].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Eerie");
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    let WaitingFor::ChooseFromZoneChoice {
        player: P0, cards, ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Eerie's resolution prompt");
    };
    assert_eq!(cards.as_slice(), &pool);
    (runner, pool)
}

fn choose_eerie(runner: &GameRunner, config: &AiConfig) -> GameAction {
    choose_action(runner.state(), P0, config, &mut SmallRng::seed_from_u64(42))
        .expect("production chooser must answer Eerie")
}

#[test]
fn eerie_ai_avoids_phages_entry_loss() {
    let (mut losing, pool) = eerie_board("Phage the Untouchable", false);
    let contract = AiDecisionContract::issue(losing.state(), P0);
    let full_set = contract
        .candidates
        .iter()
        .find(|candidate| matches!(&candidate.action, GameAction::SelectCards { cards } if cards.len() == pool.len()))
        .expect("the full set including Phage must be offered");
    losing.act(full_set.action.clone()).unwrap();
    losing.advance_until_stack_empty();
    // CR 603.4 + CR 104.3e: Returning Phage triggers its controller's loss.
    assert!(matches!(
        losing.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    ));

    for enabled in [true, false] {
        let (mut runner, pool) = eerie_board("Phage the Untouchable", false);
        let mut config = AiConfig::default().into_measurement(42);
        config.search.enabled = enabled;
        let action = choose_eerie(&runner, &config);
        let GameAction::SelectCards { cards } = &action else {
            panic!("expected SelectCards, got {action:?}");
        };
        assert!(
            !cards.contains(&pool[11]),
            "the AI included Phage: {cards:?}"
        );
        assert!(!cards.is_empty(), "the AI should return some lands");
        runner.act(action).expect("the AI choice is legal");
        runner.advance_until_stack_empty();
        assert!(is_alive(runner.state(), P0));
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(!runner.state().battlefield.is_empty());
    }
}

#[test]
fn eerie_ai_avoids_phage_with_an_opposing_priority_decision() {
    let board = || eerie_board_with_opponent("Phage the Untouchable", false, Some("Mogg Fanatic"));
    let (mut losing, pool) = board();
    let full_set = AiDecisionContract::issue(losing.state(), P0)
        .candidates
        .into_iter()
        .find(|candidate| matches!(&candidate.action, GameAction::SelectCards { cards } if cards.len() == pool.len()))
        .expect("the full set including Phage must be offered");
    losing.act(full_set.action).expect("the Phage set is legal");

    let (mut safe, pool) = board();
    safe.act(GameAction::SelectCards {
        cards: pool[..11].to_vec(),
    })
    .expect("the same lands can enter by themselves");
    let config = AiConfig::default().into_measurement(42);
    let policies = PolicyRegistry::default();
    let mut services = PlannerServices::new_default(P0, &config, &policies);
    let unsafe_score = services.evaluate_state_quiesced(losing.state());
    let safe_score = services.evaluate_state_quiesced(safe.state());
    assert!(
        unsafe_score > safe_score,
        "ordinary quiescence should favor the pending-loss board ({unsafe_score} vs {safe_score})"
    );

    losing.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        losing.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    assert_eq!(losing.state().stack.len(), 1);
    let response = AiDecisionContract::issue(losing.state(), P1);
    assert!(response
        .candidates
        .iter()
        .any(|candidate| candidate.action == GameAction::PassPriority));
    assert!(response.candidates.iter().any(|candidate| matches!(
        candidate.action,
        GameAction::ActivateAbility { source_id, .. }
            if losing.state().objects[&source_id].name == "Mogg Fanatic"
    )));
    losing.advance_until_stack_empty();
    assert!(matches!(
        losing.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    ));

    let (mut runner, pool) = board();
    let action = choose_eerie(&runner, &config);
    let GameAction::SelectCards { cards } = &action else {
        panic!("expected SelectCards, got {action:?}");
    };
    assert!(
        !cards.contains(&pool[11]),
        "the AI included Phage: {cards:?}"
    );
    assert!(!cards.is_empty(), "the AI should return some lands");
    runner.act(action).expect("the AI choice is legal");
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(is_alive(runner.state(), P0));
}

#[test]
fn eerie_ai_choice_on_valakut_board() {
    let (mut runner, _) = eerie_board("Mogg Fanatic", true);
    let action = choose_eerie(&runner, &AiConfig::default().into_measurement(42));
    let GameAction::SelectCards { cards } = &action else {
        panic!("expected SelectCards, got {action:?}");
    };
    let names: Vec<_> = cards
        .iter()
        .map(|id| &runner.state().objects[id].name)
        .collect();
    eprintln!("Valakut board selection: {names:?}");
    runner.act(action).expect("the AI choice is legal");
    for _ in 0..10 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection { player: P0, .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            },
            WaitingFor::OptionalEffectChoice { player: P0, .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.advance_until_stack_empty();
                continue;
            }
            WaitingFor::Priority { .. } | WaitingFor::GameOver { .. } => {
                assert!(is_alive(runner.state(), P0));
                eprintln!("Valakut board result: {:?}", runner.state().waiting_for);
                return;
            }
            other => panic!("unexpected continuation {other:?}"),
        };
        runner.act(action).unwrap();
    }
    panic!("Valakut continuation did not finish");
}

#[test]
fn eerie_scorer_applies_each_issued_selection_once() {
    let (runner, _) = eerie_board("Phage the Untouchable", false);
    let state = runner.state();
    let issued = AiDecisionContract::issue(state, P0).candidates.len();
    assert!(issued > 1);
    let mut config = AiConfig::default().into_measurement(42);
    config.search.determinization_samples = 3;

    let before = zone_selection_simulations();
    let scored = score_candidates_for_parallel_worker(state, P0, &config, None);
    assert_eq!(scored.len(), issued);
    assert_eq!(zone_selection_simulations() - before, issued as u64);
    assert!(issued <= 128);
}

#[test]
fn eerie_scorer_with_expired_deadline_applies_no_selections() {
    let (mut runner, _) = eerie_board("Phage the Untouchable", false);
    let mut config = AiConfig::default();
    config.search.determinization_samples = 3;
    config.search.time_budget_ms = Some(0);

    let before = zone_selection_simulations();
    let scores = score_candidates_for_parallel_worker(runner.state(), P0, &config, None);
    assert_eq!(zone_selection_simulations() - before, 0);
    assert!(!scores.is_empty());
    let action = choose_eerie(&runner, &config);
    assert_eq!(zone_selection_simulations() - before, 0);
    assert_eq!(action, GameAction::SelectCards { cards: vec![] });
    runner.act(action).expect("the fallback must be legal");
    assert!(is_alive(runner.state(), P0));
}

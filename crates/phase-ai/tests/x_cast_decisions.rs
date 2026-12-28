//! Paired Hard decisions. Keep the scenario API independent of the AI changes
//! so the same rows can be run against the base revision.
use engine::ai_support::candidate_actions;
use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, GameState, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::search::{choose_action, score_candidates, select_safe_action_from_scores};
use rand::{rngs::SmallRng, SeedableRng};
use std::sync::OnceLock;

const GENESIS_HYDRA: &str = "When you cast this spell, reveal the top X cards of your library. You may put a nonland permanent card with mana value X or less from among them onto the battlefield. Then shuffle the rest into your library.\nThis creature enters with X +1/+1 counters on it.";

const BALLISTA: &str = "Walking Ballista";
const ANTHEM: &str = "Glorious Anthem";
const F: &str = "Forest";
const I: &str = "Island";

macro_rules! rows {
    ($($test:ident: $card:expr, $lands:expr, $max:expr, $counters:expr; )*) => {
        $(#[test]
        fn $test() {
            run(stringify!($test),$card,$lands,$max,$counters);
        })*
    };
}

rows! {
    // Control rows already chose maximum X at base. Endless One is the X1 regression.
    x1_control_ballista: BALLISTA, &[F;4], 2, Some(2);
    x1_control_primo: "Primo, the Unbounded", &[F,F,F,F,I], 2, Some(4);
    x1_endless: "Endless One", &[F;3], 3, Some(3);
    x1_endless_above_beam: "Endless One", &[F;6], 6, Some(6);
    x2_goldvein: "Goldvein Hydra", &[F;4], 3, None;
    x2_hooded: "Hooded Hydra", &[F;5], 3, None;
    x2_genesis: "Genesis Hydra", &[F;5], 3, None;
}

#[test]
fn x3_fire_covenant_keeps_softmax_draws() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Killing both creatures would cost all five life.
    scenario.with_life(P0, 5);
    for land in ["Swamp", "Mountain", "Forest"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, &db);
    }
    for creature in ["Grizzly Bears", "Hill Giant"] {
        scenario.add_real_card(P1, creature, Zone::Battlefield, &db);
    }
    let id = scenario.add_real_card(P0, "Fire Covenant", Zone::Hand, &db);
    let mut runner = scenario.build();
    let cast = candidate_actions(runner.state()).into_iter()
        .find(|c| matches!(c.action, GameAction::CastSpell { object_id, payment_mode: CastPaymentMode::Auto, .. } if object_id == id))
        .expect("issued Fire Covenant cast");
    runner.act(cast.action).unwrap();
    let state = runner.state();
    assert!(matches!(&state.waiting_for, WaitingFor::ChooseXValue {
        player: P0, pending_cast, max: 5, ..
    } if pending_cast.object_id == id && !pending_cast.cost.has_x()));
    assert_softmax_draws(state);
}

#[test]
fn x3_bond_of_agony_keeps_softmax_draws() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..5 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, &db);
    }
    let id = scenario.add_real_card(P0, "Bond of Agony", Zone::Hand, &db);
    let mut runner = scenario.build();
    let cast = candidate_actions(runner.state()).into_iter()
        .find(|c| matches!(c.action, GameAction::CastSpell { object_id, payment_mode: CastPaymentMode::Auto, .. } if object_id == id))
        .expect("issued Bond of Agony cast");
    runner.act(cast.action).unwrap();
    let state = runner.state();
    assert!(matches!(&state.waiting_for, WaitingFor::ChooseXValue {
        player: P0, pending_cast, max: 4, ..
    } if pending_cast.object_id == id && pending_cast.cost.has_x()));
    assert_softmax_draws(state);
}

fn assert_softmax_draws(state: &GameState) {
    let config =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, 2).into_measurement(42);
    let mut scores = score_candidates(state, P0, &config);
    scores.sort_by(|a, b| a.0.cmp_stable(&b.0));
    let mut sampled_lower = false;
    for seed in 0..64 {
        let expected = select_safe_action_from_scores(
            state,
            &scores,
            config.temperature,
            &mut SmallRng::seed_from_u64(seed),
        )
        .unwrap();
        let choice = choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(seed)).unwrap();
        assert_eq!(choice, expected, "seed {seed}, scores {scores:?}");
        assert!(matches!(choice, GameAction::ChooseX { .. }));
        let (_, sampled) = scores.iter().find(|(action, _)| *action == choice).unwrap();
        sampled_lower |= scores
            .iter()
            .any(|(action, score)| matches!(action, GameAction::ChooseX { .. }) && score > sampled);
    }
    assert!(sampled_lower, "expected a below-best draw in {scores:?}");
}

fn run(name: &str, card: &str, lands: &[&str], max: u32, expected_counters: Option<u32>) {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    let db = DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap());
    let seats = 2;
    let config =
        create_config_for_players(AiDifficulty::Hard, Platform::Native, seats).into_measurement(42);
    let mut failures = Vec::new();
    for reverse in [false, true] {
        let mut s = GameScenario::new_n_player(seats, 42);
        s.at_phase(Phase::PreCombatMain);
        for seat in 0..seats {
            for _ in 0..6 {
                s.add_real_card(PlayerId(seat), "Wastes", Zone::Library, db);
            }
        }
        for land in lands {
            s.add_real_card(P0, land, Zone::Battlefield, db);
        }
        if reverse {
            s.add_real_card(P0, ANTHEM, Zone::Hand, db);
        }
        let id = if card == "Genesis Hydra" {
            // Genesis Hydra is absent from the shared integration fixture.
            s.add_creature_to_hand_from_oracle(P0, card, 0, 0, GENESIS_HYDRA)
                .with_subtypes(vec!["Plant", "Hydra"])
                .with_mana_cost(ManaCost::Cost {
                    generic: 0,
                    shards: vec![ManaCostShard::X, ManaCostShard::Green, ManaCostShard::Green],
                })
                .id()
        } else {
            s.add_real_card(P0, card, Zone::Hand, db)
        };
        if !reverse {
            s.add_real_card(P0, ANTHEM, Zone::Hand, db);
        }
        let mut r = s.build();
        r.state_mut().players[0].lands_played_this_turn = 1;
        r.state_mut().lands_played_this_turn = 1;
        let state = r.state();
        let issued = candidate_actions(state);
        let cast = issued
            .iter()
            .find(|c| {
                matches!(c.action, GameAction::CastSpell {
                object_id, payment_mode: CastPaymentMode::Auto, ..
            } if object_id == id)
            })
            .expect("issued Auto cast")
            .action
            .clone();
        r.act(cast).unwrap();
        if name == "x2_hooded" {
            // CR 702.37a: Decline morph to announce X on the face-up spell.
            assert!(
                matches!(r.state().waiting_for, WaitingFor::AlternativeCastChoice {
                player: P0, object_id, keyword: AlternativeCastKeyword::FaceDown, ..
            } if object_id == id)
            );
            r.act(GameAction::ChooseAlternativeCast {
                choice: AlternativeCastDecision::Normal,
            })
            .unwrap();
        }
        assert!(
            matches!(&r.state().waiting_for,WaitingFor::ChooseXValue{player:P0,min:0,max:m,pending_cast,..} if *m==max && pending_cast.object_id==id),
            "{:?}",
            r.state().waiting_for
        );
        let decision = r.state();
        let scores = score_candidates(decision, P0, &config);
        let score = |action: &GameAction| {
            scores
                .iter()
                .find(|(a, _)| a == action)
                .unwrap_or_else(|| panic!("missing {action:?} in {scores:?}"))
                .1
        };
        let x_max = GameAction::ChooseX { value: max };
        // Above the beam width, zero can fall outside the scored candidates.
        let above_beam = name == "x1_endless_above_beam";
        let comparison = GameAction::ChooseX {
            value: if above_beam { max - 1 } else { 0 },
        };
        let answers = candidate_actions(decision);
        for action in [&x_max, &comparison] {
            assert!(answers.iter().any(|c| &c.action == action));
            assert!(score(action).is_finite());
        }
        // Without the preference, plain sampling over the same scores still draws a
        // lower-scored X on some seed: that is what the regression rows correct.
        let mut sorted = scores.clone();
        sorted.sort_by(|a, b| a.0.cmp_stable(&b.0));
        let plain_draws_lower = (0..64).any(|seed| {
            let draw = select_safe_action_from_scores(
                decision,
                &sorted,
                config.temperature,
                &mut SmallRng::seed_from_u64(seed),
            )
            .unwrap();
            scores
                .iter()
                .any(|(a, v)| matches!(a, GameAction::ChooseX { .. }) && *v > score(&draw))
        });
        if !name.starts_with("x1_control") {
            assert!(
                plain_draws_lower,
                "{name} reverse={reverse}: plain sampling never drew below the best X in {scores:?}"
            );
        }
        let mut inferior = None;
        for seed in 0..64 {
            let choice =
                choose_action(decision, P0, &config, &mut SmallRng::seed_from_u64(seed)).unwrap();
            assert!(matches!(choice, GameAction::ChooseX { .. }));
            if above_beam {
                assert_eq!(choice, x_max, "reverse={reverse} seed={seed} {scores:?}");
            }
            let mut trial = GameRunner::from_state(decision.clone());
            trial.act(choice.clone()).unwrap();
            assert!(matches!(
                trial.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            if scores
                .iter()
                .any(|(a, v)| matches!(a, GameAction::ChooseX { .. }) && *v > score(&choice))
            {
                inferior.get_or_insert(seed);
            }
        }
        if score(&x_max) <= score(&comparison) || inferior.is_some() {
            failures.push((reverse, inferior, scores));
        }
        if let Some(n) = expected_counters {
            r.act(x_max).unwrap();
            check_resolution(&mut r, id, n);
        }
    }
    assert!(failures.is_empty(), "{name} {failures:?}");
}

fn check_resolution(r: &mut GameRunner, id: ObjectId, n: u32) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    let spell = &r.state().stack[0];
    assert_eq!(spell.source_id, id);
    assert!(matches!(spell.kind, StackEntryKind::Spell { .. }));
    r.advance_until_stack_empty();
    let state = r.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    let obj = &state.objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield);
    // CR 107.3m: the entry counters use the X announced for the spell.
    let counters = obj.counters(Reader::Outside);
    assert_eq!(counters.get(&CounterType::Plus1Plus1), Some(&n));
}

//! Paired Hard decisions. Keep the scenario API independent of the AI changes
//! so the same rows can be run against the base revision.
use engine::ai_support::candidate_actions;
use engine::database::CardDatabase;
use engine::game::max_x_value;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::config::{create_config_for_players, AiDifficulty, Platform};
use phase_ai::search::{choose_action, score_candidates, select_safe_action_from_scores};
use rand::{rngs::SmallRng, SeedableRng};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
enum Outcome {
    Dies,
    DeathTrigger,
    Body(i32, i32),
    Chalice,
    CastTrigger,
    Draw,
    Funded,
    Choose(u32),
}
use Outcome::*;

const BALLISTA: &str = "Walking Ballista";
const ANTHEM: &str = "Glorious Anthem";
const INSPECTOR: &str = "Foundry Inspector";
const F: &str = "Forest";
const I: &str = "Island";

macro_rules! rows {
    ($($test:ident: $card:expr, $lands:expr, $support:expr, $max:expr, $outcome:expr; )*) => {
        $(#[test]
        fn $test() {
            run(stringify!($test),$card,$lands,$support,$max,$outcome);
        })*
    };
}

rows! {
    g1_empty: BALLISTA, &[], None, 0, Dies;
    g1_tapped: BALLISTA, &[F;3], None, 0, Dies;
    g1_four: BALLISTA, &[F;3], None, 0, Dies;
    g1_one: BALLISTA, &[F], None, 0, Dies;
    g1_endless: "Endless One", &[], None, 0, Dies;
    g1_stonecoil: "Stonecoil Serpent", &[], None, 0, Dies;
    g2_hungering: "Hungering Hydra", &[F], None, 0, Dies;
    g2_walker: "Hangarback Walker", &[], None, 0, DeathTrigger;
    g2_goldvein: "Goldvein Hydra", &[F], None, 0, DeathTrigger;
    g2_hooded: "Hooded Hydra", &[F;2], None, 0, DeathTrigger;
    g3_nyxborn: "Nyxborn Hydra", &[F], None, 0, Body(0,1);
    g3_prodigy: "Ingenious Prodigy", &[I], None, 0, Body(0,1);
    g3_anthem: "Nyxborn Hydra", &[F], Some((P0,ANTHEM)), 0, Body(1,2);
    g4_chalice: "Chalice of the Void", &[], None, 0, Chalice;
    g5_krasis: "Hydroid Krasis", &[F,I], None, 0, CastTrigger;
    g5_genesis: "Genesis Hydra", &[F;2], None, 0, CastTrigger;
    g5_whisperer: BALLISTA, &[], Some((P0,"Beast Whisperer")), 0, Draw;
    g6_ugin: BALLISTA, &[], Some((P0,"Ugin, the Ineffable")), 1, Funded;
    g6_inspector: BALLISTA, &[F], Some((P0,INSPECTOR)), 1, Funded;
    g6_short: BALLISTA, &[], Some((P0,INSPECTOR)), 0, Dies;
    g6_paid: BALLISTA, &[F;2], None, 1, Funded;
    g7_own: BALLISTA, &[], Some((P0,ANTHEM)), 0, Body(1,1);
    g7_opponent: BALLISTA, &[], Some((P1,ANTHEM)), 0, Dies;
    // Control rows already chose maximum X at base. Endless One is the X1 regression.
    x1_control_ballista: BALLISTA, &[F;4], None, 2, Choose(2);
    x1_control_primo: "Primo, the Unbounded", &[F,F,F,F,I], None, 2, Choose(4);
    x1_endless: "Endless One", &[F;3], None, 3, Choose(3);
    x2_goldvein: "Goldvein Hydra", &[F;4], None, 3, Choose(3);
    x2_hooded: "Hooded Hydra", &[F;5], None, 3, Choose(3);
    x2_genesis: "Genesis Hydra", &[F;5], None, 3, Choose(3);
}

#[test]
fn x3_fire_covenant_keeps_softmax_draws() {
    let db = CardDatabase::from_integration_fixture_cached().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 8);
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
        player: P0, pending_cast, max: 8, ..
    } if pending_cast.object_id == id && !pending_cast.cost.has_x()));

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

fn run(
    name: &str,
    card: &str,
    lands: &[&str],
    support: Option<(PlayerId, &str)>,
    max: u32,
    outcome: Outcome,
) {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    let db = DB.get_or_init(|| CardDatabase::from_integration_fixture_cached().unwrap());
    let seats = if name == "g1_four" { 4 } else { 2 };
    let tapped = matches!(name, "g1_tapped" | "g1_four");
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
        let mana: Vec<_> = lands
            .iter()
            .map(|l| s.add_real_card(P0, l, Zone::Battlefield, db))
            .collect();
        let other = support.map(|(p, n)| s.add_real_card(p, n, Zone::Battlefield, db));
        let mut hand = if tapped {
            vec![card, F, F]
        } else {
            vec![card, ANTHEM]
        };
        if reverse {
            hand.reverse();
        }
        let mut ids: Vec<_> = hand
            .iter()
            .map(|n| s.add_real_card(P0, n, Zone::Hand, db))
            .collect();
        if reverse {
            ids.reverse();
        }
        let id = ids[0];
        let mut r = s.build();
        for land in mana {
            r.state_mut().objects.get_mut(&land).unwrap().tapped = tapped;
        }
        if !tapped {
            r.state_mut().players[0].lands_played_this_turn = 1;
            r.state_mut().lands_played_this_turn = 1;
        }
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
        if matches!(outcome, Funded) && other.is_some() {
            // CR 601.2b + CR 601.2f: Announce X before applying reductions.
            assert_eq!(
                max_x_value(state, P0, &state.objects[&id].mana_cost, Some(id)),
                0
            );
        }
        let choosing = matches!(outcome, Choose(_));
        let root = state.clone();
        r.act(cast.clone()).unwrap();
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
        let decision = if choosing { r.state() } else { &root };
        let scores = score_candidates(decision, P0, &config);
        let score = |action: &GameAction| {
            scores
                .iter()
                .find(|(a, _)| a == action)
                .unwrap_or_else(|| panic!("missing {action:?} in {scores:?}"))
                .1
        };
        let x_max = GameAction::ChooseX { value: max };
        let zero = GameAction::ChooseX { value: 0 };
        if choosing {
            let answers = candidate_actions(decision);
            for action in [&zero, &x_max] {
                assert!(answers.iter().any(|c| &c.action == action));
                assert!(score(action).is_finite());
            }
        } else {
            assert!(score(&GameAction::PassPriority).is_finite());
            if tapped {
                for land in &ids[1..] {
                    assert!(scores.iter().any(
                        |(a, v)| matches!(a,GameAction::PlayLand{object_id,..} if object_id==land)
                            && v.is_finite()
                    ));
                }
            }
        }
        let reject = matches!(outcome, Dies | DeathTrigger);
        let mut inferior = None;
        let mut maxima = 0;
        let mut below_maximum = None;
        for seed in 0..64 {
            let choice =
                choose_action(decision, P0, &config, &mut SmallRng::seed_from_u64(seed)).unwrap();
            if choosing {
                assert!(matches!(choice, GameAction::ChooseX { .. }));
                let mut trial = GameRunner::from_state(decision.clone());
                trial.act(choice.clone()).unwrap();
                assert!(matches!(
                    trial.state().waiting_for,
                    WaitingFor::Priority { .. }
                ));
                if choice == x_max {
                    maxima += 1;
                } else {
                    below_maximum.get_or_insert(seed);
                }
                if scores
                    .iter()
                    .any(|(a, v)| matches!(a, GameAction::ChooseX { .. }) && *v > score(&choice))
                {
                    inferior.get_or_insert(seed);
                }
            } else if reject && choice == cast {
                inferior.get_or_insert(seed);
            }
        }
        eprintln!("{name} {card} {outcome:?} reverse={reverse} first inferior={inferior:?} first below maximum={below_maximum:?} numerical maxima={maxima} scores={scores:?}");
        if !name.starts_with("x2_") {
            r.act(x_max.clone()).unwrap();
            check_resolution(&mut r, id, other, outcome);
        }
        let score_ok = if choosing {
            score(&x_max) > score(&zero)
        } else if reject {
            score(&cast) == f64::NEG_INFINITY
        } else {
            score(&cast).is_finite()
        };
        if !score_ok || inferior.is_some() {
            failures.push((reverse, inferior, below_maximum, scores));
        }
    }
    assert!(failures.is_empty(), "{name} {failures:?}");
}

fn check_resolution(r: &mut GameRunner, id: ObjectId, other: Option<ObjectId>, outcome: Outcome) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
    let spell = &r.state().stack[0];
    assert_eq!(spell.source_id, id);
    assert!(matches!(spell.kind, StackEntryKind::Spell { .. }));
    // CR 603.3: Cast triggers go above the spell. Death triggers follow resolution.
    if matches!(outcome, CastTrigger | Draw) {
        assert_eq!(r.state().stack.len(), 2);
        let trigger = &r.state().stack[1];
        assert_eq!(trigger.source_id, other.unwrap_or(id));
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
        if matches!(outcome, CastTrigger) {
            return;
        }
        let hand = r.state().players[0].hand.len();
        r.resolve_top();
        assert_eq!(r.state().players[0].hand.len(), hand + 1);
    }
    if matches!(outcome, DeathTrigger) {
        // CR 117.4: One round of passes resolves just the creature spell.
        assert_eq!(r.state().stack.len(), 1);
        for _ in 0..r.state().players.len() {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert_eq!(r.state().stack.len(), 1);
        let trigger = &r.state().stack[0];
        assert_eq!(trigger.source_id, id);
        assert!(matches!(
            trigger.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
    }
    r.advance_until_stack_empty();
    let state = r.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    let obj = &state.objects[&id];
    // CR 704.5f: Creatures with nonpositive toughness go to the graveyard.
    if matches!(outcome, Dies | DeathTrigger | Draw) {
        assert_eq!(obj.zone, Zone::Graveyard);
        assert!(!state
            .objects
            .values()
            .any(|o| o.is_token && o.zone == Zone::Battlefield));
        return;
    }
    assert_eq!(obj.zone, Zone::Battlefield);
    // CR 107.3m + CR 613.4c: Entry counters use the spell's X and combine with live boosts.
    let counters = obj.counters(Reader::Outside);
    let pt = (obj.power(Reader::Outside), obj.toughness(Reader::Outside));
    match outcome {
        Body(p, t) => assert_eq!(pt, (Some(p), Some(t))),
        Chalice => assert!(counters.is_empty()),
        Funded | Choose(_) => {
            let n = if let Choose(n) = outcome { n } else { 1 };
            assert_eq!(counters.get(&CounterType::Plus1Plus1), Some(&n));
            if matches!(outcome, Funded) {
                assert_eq!(pt, (Some(1), Some(1)));
            }
        }
        _ => unreachable!(),
    }
}

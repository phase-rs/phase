//! Yusri, Fortune's Flame: "choose a number between 1 and 5. Flip that many coins. For each
//! flip you win, draw a card. For each flip you lose, Yusri deals 2 damage to you. If you won
//! five flips this way, you may cast spells from your hand this turn without paying their mana
//! costs." The flips are still read after a draw pauses the resolution, so two positions that
//! differ only in them must not share a search key.

use engine::ai_support::{candidate_actions, legal_actions};
use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::CoinFlipResult::{Lost, Won};
use engine::types::actions::GameAction;
use engine::types::events::CoinFlipReading;
use engine::types::game_state::{GameRng, RandomDraw, WaitingFor};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use phase_ai::planner::{candidate_cache_key, transposition_key};
use rand::Rng;

/// Krark's Thumb ("If you would flip a coin, instead flip two coins and ignore one.") shows
/// four pairs of wins and one mixed pair, so the AI may keep five wins or four. P1's Alms
/// Collector ("If an opponent would draw two or more cards, instead you and that player each
/// draw a card.") turns five draws and four draws into the same two draws (CR 121.2a), and
/// Stinkweed Imp ("Dredge 5") pauses P1's. The five-win branch grants the free casting; the
/// four-win branch deals 2 damage.
#[test]
fn two_keep_answers_that_meet_at_one_prompt_have_different_search_keys() {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..10 {
            scenario.add_real_card(player, "Grizzly Bears", Zone::Library, &db);
        }
    }
    let yusri = scenario.add_real_card(P0, "Yusri, Fortune's Flame", Zone::Battlefield, &db);
    scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, &db);
    let opportunity = scenario.add_real_card(P0, "Opportunity", Zone::Hand, &db);
    scenario.add_real_card(P1, "Alms Collector", Zone::Battlefield, &db);
    scenario.add_real_card(P1, "Stinkweed Imp", Zone::Graveyard, &db);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(yusri, AttackTarget::Player(P1))])
        .expect("the attack is legal");
    let coins = [true, true, true, true, true, true, true, true, true, false];
    let seed = (0..200_000)
        .find(|&seed| {
            let mut rng = GameRng::seed_from_u64(seed);
            coins
                .iter()
                .all(|&won| rng.draw(RandomDraw::Outcome).random_bool(0.5) == won)
        })
        .expect("a seed produces the pinned coins");
    runner.state_mut().rng_seed = seed;
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass");
    }
    runner
        .act(GameAction::ChooseOption {
            choice: "5".to_string(),
        })
        .expect("P0 chooses 5");
    let WaitingFor::CoinFlipKeepChoice {
        player: P0, sets, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("Krark's Thumb asks P0: {:?}", runner.state().waiting_for);
    };
    let answers: Vec<_> = candidate_actions(runner.state())
        .into_iter()
        .filter_map(|candidate| match &candidate.action {
            GameAction::SelectCoinFlips { keep_indices } => {
                let wins = keep_indices
                    .iter()
                    .zip(&sets)
                    .filter(|(&index, set)| set[index] == Won)
                    .count();
                Some((wins, candidate.action))
            }
            _ => None,
        })
        .collect();
    let wins: Vec<_> = answers.iter().map(|(wins, _)| *wins).collect();
    assert_eq!(wins, [5, 4], "the AI's two keep answers");

    let paused: Vec<GameRunner> = answers
        .into_iter()
        .map(|(_, answer)| {
            let mut branch = GameRunner::from_state(runner.state().clone());
            branch.act(answer).expect("the AI's answer is legal");
            branch
        })
        .collect();
    let [five, four] = &paused[..] else {
        unreachable!("two answers");
    };
    assert!(
        matches!(
            five.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "dredge asks P1: {:?}",
        five.state().waiting_for
    );
    assert_eq!(five.state().waiting_for, four.state().waiting_for);
    let called = |result| CoinFlipReading::Called { result };
    let mut one_loss = vec![called(Won); 5];
    one_loss[4] = called(Lost);
    assert_eq!(
        five.state().coin_flips_this_resolution,
        vec![called(Won); 5]
    );
    assert_eq!(four.state().coin_flips_this_resolution, one_loss);
    // The flips are the only thing the key can tell the positions apart by.
    let mut blind = four.state().clone();
    blind.coin_flips_this_resolution = five.state().coin_flips_this_resolution.clone();
    assert_eq!(transposition_key(five.state()), transposition_key(&blind));

    assert_ne!(
        transposition_key(five.state()),
        transposition_key(four.state())
    );
    assert_ne!(
        candidate_cache_key(five.state()),
        candidate_cache_key(four.state())
    );

    for (mut branch, damage, free) in paused
        .into_iter()
        .zip([(0, true), (2, false)])
        .map(|(branch, (damage, free))| (branch, damage, free))
    {
        let life = branch.life(P0);
        let WaitingFor::ReplacementChoice { candidates, .. } = &branch.state().waiting_for else {
            unreachable!("asserted above");
        };
        let decline = candidates
            .iter()
            .position(|candidate| candidate.description == "Decline")
            .expect("dredge may be declined");
        branch
            .act(GameAction::ChooseReplacement { index: decline })
            .expect("P1 draws instead");
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        assert_eq!(branch.life(P0), life - damage);
        let castable = legal_actions(branch.state()).iter().any(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == opportunity)
        });
        assert_eq!(castable, free, "Opportunity without mana");
    }
}

//! CR 733.2a: every loop offer the combo corpus reaches is shown to its AI proposer at one count,
//! and every difficulty answers it the same way; a library-spending loop's count leaves the
//! proposer the cards its draw steps take up to and including its next turn's (CR 504.1 +
//! CR 704.5b).

use engine::analysis::corpus;
use engine::analysis::decision_template::{IterationCount, ShortcutDecisionSchema};
use engine::analysis::loop_check::{
    offered_fixed_count, CountedTake, LoopCertificate, ShortcutResponse, UnperformableCause,
};
use engine::analysis::resource::{PeriodSignature, ResourceAxis};
use engine::database::card_db::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::period_confirm::{ConfirmedPeriod, PeriodPerformance};
use engine::types::ability::Effect;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, PersistedGameState, WaitingFor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use phase_ai::config::{create_config, AiDifficulty, Platform};
use phase_ai::search::choose_action;
use rand::rngs::SmallRng;
use rand::SeedableRng;

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

/// Every AI difficulty, each named by `every_difficulty_is_listed`'s wildcard-free match.
const EVERY_DIFFICULTY: [AiDifficulty; 6] = [
    AiDifficulty::VeryEasy,
    AiDifficulty::Easy,
    AiDifficulty::Medium,
    AiDifficulty::Hard,
    AiDifficulty::VeryHard,
    AiDifficulty::CEDH,
];

#[test]
fn every_difficulty_is_listed() {
    for (at, difficulty) in EVERY_DIFFICULTY.into_iter().enumerate() {
        let rank = match difficulty {
            AiDifficulty::VeryEasy => 0,
            AiDifficulty::Easy => 1,
            AiDifficulty::Medium => 2,
            AiDifficulty::Hard => 3,
            AiDifficulty::VeryHard => 4,
            AiDifficulty::CEDH => 5,
        };
        assert_eq!(at, rank, "{difficulty:?}");
    }
}

fn db() -> CardDatabase {
    CardDatabase::from_integration_fixture().expect("the integration fixture loads")
}

/// The open offer's fields.
struct Offer<'a> {
    proposer: PlayerId,
    predicted_winner: Option<PlayerId>,
    schema: &'a ShortcutDecisionSchema,
    certificate: &'a LoopCertificate,
    period: &'a ConfirmedPeriod,
}

fn offer(state: &GameState) -> Offer<'_> {
    let WaitingFor::LoopShortcut {
        proposer,
        predicted_winner,
        schema,
        certificate,
        period,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a loop offer, got {:?}", state.waiting_for);
    };
    Offer {
        proposer: *proposer,
        predicted_winner: *predicted_winner,
        schema,
        certificate,
        period,
    }
}

/// The answers the engine issues the proposer.
fn issued(state: &GameState) -> Vec<GameAction> {
    engine::ai_support::candidate_actions(state)
        .into_iter()
        .map(|candidate| candidate.action)
        .collect()
}

/// The declaration of `count` the offer's own suggestion carries.
fn declare(state: &GameState, count: u32) -> GameAction {
    let WaitingFor::LoopShortcut {
        schema,
        declaration,
        ..
    } = &state.waiting_for
    else {
        panic!("expected a loop offer, got {:?}", state.waiting_for);
    };
    GameAction::DeclareShortcut {
        count: IterationCount::Fixed(count),
        template: schema.suggestion(declaration.as_ref()).cloned(),
    }
}

/// The proposer answers `state` with `expected` on every difficulty and seeds 0, 1 and 2.
fn assert_every_answer(state: &GameState, expected: &GameAction, row: &str) {
    let proposer = offer(state).proposer;
    for difficulty in EVERY_DIFFICULTY {
        let config = create_config(difficulty, Platform::Native);
        for seed in 0..3u64 {
            let action =
                choose_action(state, proposer, &config, &mut SmallRng::seed_from_u64(seed));
            assert_eq!(
                action.as_ref(),
                Some(expected),
                "{row}: {difficulty:?} seed {seed}"
            );
        }
    }
}

/// CR 733.2a + CR 733.2b: the proposer's library after it declares `count`, every other player
/// accepts, and the proposer finds every card the take searches for (CR 701.23a).
fn library_after_take(state: &GameState, count: u32) -> usize {
    let proposer = offer(state).proposer;
    let mut after = state.clone();
    engine::game::engine::apply(&mut after, proposer, declare(state, count))
        .expect("the declaration is legal");
    while let WaitingFor::RespondToShortcut { player, .. } = after.waiting_for {
        engine::game::engine::apply(
            &mut after,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("the acceptance is legal");
    }
    if let WaitingFor::SearchChoice { cards, count, .. } = &after.waiting_for {
        let cards = cards.iter().take(*count).copied().collect();
        engine::game::engine::apply(&mut after, proposer, GameAction::SelectCards { cards })
            .expect("the cards found are legal");
    }
    after.library_of(proposer).len()
}

/// What one repetition moves in the proposer's library, when the signature states it for every
/// repetition.
fn library_rate(state: &GameState) -> Option<i64> {
    let offer = offer(state);
    offer
        .certificate
        .per_cycle
        .as_ref()
        .and_then(PeriodSignature::every_repetition)
        .and_then(|period| period.delta.library_delta.get(&offer.proposer).copied())
}

/// Whether the offer's first repetition takes cards from the proposer's library.
fn spends_library(state: &GameState) -> bool {
    let offer = offer(state);
    offer
        .certificate
        .per_cycle
        .as_ref()
        .is_some_and(|signature| {
            signature
                .period
                .delta
                .library_delta
                .get(&offer.proposer)
                .is_some_and(|moved| *moved < 0)
        })
}

/// CR 605.3a: whether the period is made of mana abilities alone and moves only the proposer's
/// mana.
fn mana_abilities_alone(state: &GameState) -> bool {
    let offer = offer(state);
    offer.period.performance() == Some(PeriodPerformance::ManaAbilitiesOnly)
        && offer
            .certificate
            .per_cycle
            .as_ref()
            .is_some_and(|signature| {
                signature
                    .period
                    .delta
                    .unbounded_axes_for(offer.proposer)
                    .iter()
                    .all(|axis| matches!(axis, ResourceAxis::Mana(..)))
            })
}

/// The draws functioning statics grant `player` in other players' draw steps.
fn draw_step_grants(state: &GameState, player: PlayerId) -> usize {
    engine::game::functioning_abilities::game_functioning_statics(state)
        .filter(|(object, definition)| {
            object.controller == player
                && definition.mode == StaticMode::DrawsDuringEachOtherPlayersDrawStep
        })
        .count()
}

/// How a row is answered, by its offer's shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Shape {
    Unstated,
    ManaOnly,
    WinsForProposer,
    SpendsLibrary,
    Other,
}

fn shape(state: &GameState) -> Shape {
    let offer = offer(state);
    if mana_abilities_alone(state) {
        return Shape::ManaOnly;
    }
    let unstated =
        offered_fixed_count(offer.schema, offer.predicted_winner, offer.certificate).is_none();
    match offer.predicted_winner {
        None if (unstated || offer.schema.is_bounded()) && spends_library(state) => {
            Shape::SpendsLibrary
        }
        None if unstated => Shape::Unstated,
        Some(winner) if winner == offer.proposer && offer.schema.is_bounded() => {
            Shape::WinsForProposer
        }
        _ => Shape::Other,
    }
}

/// CR 733.2a: on every difficulty each offer of the corpus's rows `quarter`, `quarter + 4` and so on
/// is shown its count and answered by its shape, and each shape but `Other` holds one of them,
/// `ManaOnly` where `also` names it: an offer stating no take, naming no winner and spending no
/// library is declared at its suggestion, a period of mana abilities alone is declined (CR 605.3a),
/// a bounded offer naming its proposer is declared at its winning count (CR 104.2a), and a loop
/// that spends the proposer's library is declared at the most repetitions that leave the proposer a
/// card for its next draw step (CR 504.1 + CR 704.5b).
fn assert_corpus_offers_answered(quarter: usize, also: &[Shape]) {
    let db = db();
    let offers = corpus::driven_offers(&db, quarter, 4);
    let mut reached = std::collections::BTreeMap::<Shape, usize>::new();
    for (row, state) in &offers {
        let IterationCount::Fixed(suggestion) = offer(state).schema.iteration_count else {
            continue;
        };
        let shape = shape(state);
        // The count the proposer is shown, and its answer.
        let (shown, answer) = match shape {
            Shape::Unstated | Shape::WinsForProposer => (suggestion, declare(state, suggestion)),
            Shape::ManaOnly => (suggestion, GameAction::DeclineShortcut),
            Shape::SpendsLibrary => {
                // The buffer is 1: the frame is on the proposer's turn past its draw step, and no
                // static grants it another player's draw step.
                assert_eq!(state.active_player, offer(state).proposer, "{row}");
                assert!(state.phase > Phase::Draw, "{row}: {:?}", state.phase);
                assert_eq!(draw_step_grants(state, offer(state).proposer), 0, "{row}");
                let issued = issued(state);
                let Some(GameAction::DeclareShortcut {
                    count: IterationCount::Fixed(count),
                    ..
                }) = issued.first()
                else {
                    panic!("{row}: the offer is shown at a count, got {issued:?}");
                };
                assert!(
                    library_after_take(state, *count) >= 1,
                    "{row}: take {count}"
                );
                if *count < suggestion {
                    assert_eq!(library_after_take(state, count + 1), 0, "{row}");
                }
                (*count, declare(state, *count))
            }
            Shape::Other => continue,
        };
        *reached.entry(shape).or_default() += 1;
        assert_eq!(
            issued(state),
            vec![declare(state, shown), GameAction::DeclineShortcut],
            "{row}"
        );
        assert_every_answer(state, &answer, row);
    }
    let always = [
        Shape::Unstated,
        Shape::WinsForProposer,
        Shape::SpendsLibrary,
    ];
    for branch in always.iter().chain(also) {
        assert!(
            reached.get(branch).is_some_and(|rows| *rows > 0),
            "REACH-GUARD: no corpus row reached {branch:?}: {reached:?}"
        );
    }
}

#[test]
fn the_first_quarter_of_the_corpus_offers_is_answered_by_its_shape() {
    assert_corpus_offers_answered(0, &[Shape::ManaOnly]);
}

#[test]
fn the_second_quarter_of_the_corpus_offers_is_answered_by_its_shape() {
    assert_corpus_offers_answered(1, &[]);
}

#[test]
fn the_third_quarter_of_the_corpus_offers_is_answered_by_its_shape() {
    assert_corpus_offers_answered(2, &[]);
}

#[test]
fn the_last_quarter_of_the_corpus_offers_is_answered_by_its_shape() {
    assert_corpus_offers_answered(3, &[Shape::ManaOnly]);
}

/// The Archaeomancer, Mnemonic Wall, Ghostly Flicker and Time Warp row's offer frame.
fn archaeomancer_offer(db: &CardDatabase) -> GameState {
    corpus::archaeomancer_time_warp_offer(db).expect("the Archaeomancer row is offered")
}

/// Teferi, Who Slows the Sunset's −7 emblem ("You draw a card during each opponent's draw
/// step.") granted to P0 by hand, since no opening can pay −7 from its printed loyalty of 4.
fn grant_teferi_emblem(state: &mut GameState, db: &CardDatabase) {
    let statics = db
        .get_face_by_name("Teferi, Who Slows the Sunset")
        .expect("Teferi is in the fixture")
        .abilities
        .iter()
        .find_map(|ability| match &*ability.effect {
            Effect::CreateEmblem { statics, .. } => Some(statics.clone()),
            _ => None,
        })
        .expect("the −7 creates the emblem");
    engine::game::effects::create_emblem::grant_emblem(state, P0, statics, vec![], vec![]);
    assert_eq!(
        draw_step_grants(state, P0),
        1,
        "REACH-GUARD: the emblem's grant"
    );
}

/// Asserts the frame's offer: P0 proposes, names no winner, and draws a card a repetition from
/// `library` cards at a suggestion of `suggestion`.
fn assert_draw_frame(state: &GameState, library: usize, suggestion: u32) {
    let offer = offer(state);
    assert_eq!(offer.proposer, P0);
    assert_eq!(offer.predicted_winner, None);
    assert_eq!(state.library_of(P0).len(), library);
    assert_eq!(
        offer.schema.iteration_count,
        IterationCount::Fixed(suggestion)
    );
    assert_eq!(library_rate(state), Some(-1));
}

/// CR 504.1 + CR 704.5b: Archaeomancer ("When this creature enters, return target instant or
/// sorcery card from your graveyard to your hand.") and Mnemonic Wall flickered by Ghostly Flicker
/// return Time Warp ("Target player takes an extra turn after this one."), and each extra turn's
/// draw step draws a card. The AI declares the most repetitions that leave P0 a card for its next
/// draw step, while a human proposer is still offered the max safe count.
#[test]
fn an_ai_draw_loop_declares_a_count_that_leaves_its_next_draw() {
    use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionResponseSpec, InteractionSessionId,
        InteractionShortcutCountSpec,
    };

    let db = db();
    let state = archaeomancer_offer(&db);
    assert_draw_frame(&state, 24, 24);
    assert_eq!(
        issued(&state),
        vec![declare(&state, 23), GameAction::DeclineShortcut]
    );
    assert_every_answer(&state, &declare(&state, 23), "Archaeomancer");
    assert_eq!(library_after_take(&state, 23), 1);
    assert_eq!(library_after_take(&state, 24), 0);

    let mut probe = state.clone();
    bind_interaction_authority(&mut probe, InteractionSessionId("draw-buffer".to_string()))
        .expect("bind the interaction authority over the live offer");
    let filtered = filter_state_for_viewer(&probe, P0);
    let view = derive_viewer_interaction(&probe, &filtered, P0);
    let response = &view
        .opportunities
        .first()
        .expect("the live offer publishes an opportunity")
        .response;
    let InteractionOpportunityResponse::Schema {
        spec: InteractionResponseSpec::Shortcut { count, .. },
        ..
    } = response
    else {
        panic!("the live offer publishes a Shortcut response, got {response:?}");
    };
    assert_eq!(
        *count,
        InteractionShortcutCountSpec::Fixed {
            min: 1,
            max: 24,
            suggested: 24
        }
    );
    assert_eq!(
        offer(&state).schema.iteration_count,
        IterationCount::Fixed(24)
    );
}

/// CR 121.4 + CR 504.1: with one library card left the Archaeomancer loop's every count empties
/// P0's library before its next draw step, so no count is issued and every difficulty declines.
/// Hand-cut frame: no driven board reaches a draw offer at one card in this file's population; the
/// F4 board does but drives only in the engine's tests.
#[test]
fn an_ai_draw_loop_that_cannot_keep_its_next_draw_declines() {
    let db = db();
    let mut state = archaeomancer_offer(&db);
    let library: Vec<_> = state.library_of(P0).iter().skip(1).copied().collect();
    for id in library {
        engine::game::zones::move_to_zone(
            &mut state,
            id,
            engine::types::zones::Zone::Exile,
            &mut Vec::new(),
        );
    }
    assert_draw_frame(&state, 1, 24);
    assert_eq!(state.active_player, P0, "REACH-GUARD");
    assert!(state.phase > Phase::Draw, "REACH-GUARD: {:?}", state.phase);
    assert_eq!(draw_step_grants(&state, P0), 0, "REACH-GUARD");
    assert_eq!(issued(&state), vec![GameAction::DeclineShortcut]);
    assert_every_answer(
        &state,
        &GameAction::DeclineShortcut,
        "Archaeomancer at one card",
    );
}

/// CR 733.2a: a shortcut is a sequence of choices that may be legally taken, so when the engine
/// refuses the proposer's issued count, every difficulty and the parallel worker decline.
/// Restored offer: Worldgorger Dragon + Animate Dead + Banisher Priest + Altar of the Brood, the
/// printed board tried for a fixed count over an unperformable take, never reaches the offer.
#[test]
fn an_ai_offer_whose_counted_take_refuses_its_count_declines() {
    let db = db();
    let mut carried = archaeomancer_offer(&db);
    let WaitingFor::LoopShortcut { counted_take, .. } = &mut carried.waiting_for else {
        panic!("expected a loop offer, got {:?}", carried.waiting_for);
    };
    *counted_take = CountedTake::Unperformable(UnperformableCause::UncontainedChoice);
    let restored = serde_json::from_value::<PersistedGameState>(
        serde_json::to_value(&carried).expect("the offer encodes"),
    )
    .expect("the offer decodes")
    .into_game_state()
    .expect("the offer restores");

    assert_eq!(
        offer(&restored).schema.iteration_count,
        IterationCount::Fixed(24)
    );
    let WaitingFor::LoopShortcut { counted_take, .. } = &restored.waiting_for else {
        panic!("expected a loop offer, got {:?}", restored.waiting_for);
    };
    assert_eq!(
        *counted_take,
        CountedTake::Unperformable(UnperformableCause::UncontainedChoice)
    );
    assert_eq!(
        issued(&restored),
        vec![declare(&restored, 23), GameAction::DeclineShortcut]
    );
    let mut refused = restored.clone();
    let refusal = engine::game::engine::apply(&mut refused, P0, declare(&restored, 23));
    assert!(
        matches!(refusal, Err(EngineError::InvalidAction(_))),
        "REACH-GUARD: the engine refuses the issued count, got {refusal:?}"
    );
    let mut declined = restored.clone();
    engine::game::engine::apply(&mut declined, P0, GameAction::DeclineShortcut)
        .expect("the decline is accepted");
    assert_eq!(declined.waiting_for, WaitingFor::Priority { player: P0 });

    assert_every_answer(
        &restored,
        &GameAction::DeclineShortcut,
        "Archaeomancer restored over an unperformable take",
    );
    for difficulty in EVERY_DIFFICULTY {
        let config = create_config(difficulty, Platform::Native);
        assert_eq!(
            phase_ai::score_candidates_for_parallel_worker(&restored, P0, &config, None),
            vec![(GameAction::DeclineShortcut, 1.0)],
            "{difficulty:?} worker"
        );
    }
}

/// CR 503.1 + CR 504.1: Chulane, Teller of Tales, Selvala, Heart of the Wilds and Village
/// Bell-Ringer played from P0's upkeep: this turn's draw step and the next turn's both lie ahead,
/// so the AI leaves P0 two cards.
#[test]
fn an_ai_draw_loop_offered_in_its_upkeep_also_keeps_this_turns_draw() {
    let db = db();
    let state = corpus::chulane_selvala_bell_ringer_upkeep_offer(&db).expect("the upkeep offer");
    assert_eq!(state.phase, Phase::Upkeep, "REACH-GUARD");
    assert_eq!(state.active_player, P0, "REACH-GUARD");
    assert_draw_frame(&state, 29, 29);
    assert_eq!(
        issued(&state),
        vec![declare(&state, 27), GameAction::DeclineShortcut]
    );
    assert_every_answer(&state, &declare(&state, 27), "Chulane upkeep");
    assert_eq!(library_after_take(&state, 27), 2);
}

/// CR 504.1 + CR 102.3: with Teferi, Who Slows the Sunset's emblem P0 also draws in P1's draw
/// step, and P1's turn lies between the Archaeomancer offer and P0's next turn.
#[test]
fn an_ai_draw_loop_keeps_the_draws_a_grant_adds_in_opponents_draw_steps() {
    let db = db();
    let mut state = archaeomancer_offer(&db);
    grant_teferi_emblem(&mut state, &db);
    assert_draw_frame(&state, 24, 24);
    assert_eq!(
        engine::game::turns::projected_turn_order(&state, 3),
        vec![P0, P1, P0]
    );
    assert_eq!(
        issued(&state),
        vec![declare(&state, 22), GameAction::DeclineShortcut]
    );
}

/// CR 614.10a + CR 504.1: Chronosavant ("{1}{W}: Return this card from your graveyard to the
/// battlefield tapped. You skip your next turn.") activated twice skips P0's next two turns, so
/// with Teferi, Who Slows the Sunset's emblem P1's three turns each draw P0 a card before its
/// next draw step.
#[test]
fn an_ai_draw_loop_counts_the_draw_steps_of_its_skipped_turns() {
    let db = db();
    let frame =
        corpus::chulane_selvala_bell_ringer_skipping_offer(&db).expect("the skipping offer");
    assert_eq!(frame.turns_to_skip.first(), Some(&2), "REACH-GUARD");
    assert_eq!(frame.phase, Phase::PreCombatMain);
    assert_eq!(frame.active_player, P0);
    assert_draw_frame(&frame, 29, 29);
    assert_eq!(
        issued(&frame),
        vec![declare(&frame, 28), GameAction::DeclineShortcut],
        "without the emblem the skipped turns draw P0 nothing"
    );

    let mut state = frame;
    grant_teferi_emblem(&mut state, &db);
    assert_eq!(
        engine::game::turns::projected_turn_order(&state, 5),
        vec![P0, P1, P1, P1, P0]
    );
    assert_eq!(
        issued(&state),
        vec![declare(&state, 25), GameAction::DeclineShortcut]
    );
    assert_every_answer(&state, &declare(&state, 25), "Chulane skipping");
    assert_eq!(library_after_take(&state, 25), 4);
}

/// CR 733.2a: with Kiki-Jiki, Mirror Breaker and Zealous Conscripts, the real activation that makes
/// the offer checks its count, and the asks a Hard search makes over the same board check nothing.
#[test]
fn a_search_does_not_check_the_counts_of_its_asks() {
    use engine::game::perf_counters::{period_batch_counters, play_out_counters};
    use engine::game::scenario::GameScenario;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::TargetRef;
    use engine::types::game_state::{CastPaymentMode, LoopDetectionMode};
    use engine::types::zones::Zone;
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [kiki, conscripts] = ["Kiki-Jiki, Mirror Breaker", "Zealous Conscripts"]
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, &db));
    for seat in [P0, P1] {
        scenario.with_library_top(seat, &["Forest"; 30]);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    let work = || {
        let batch = period_batch_counters();
        let checked = batch.applied + play_out_counters().lines;
        [batch.performed, checked]
    };
    let [_, before] = work();
    while !matches!(runner.state().waiting_for, WaitingFor::LoopShortcut { .. }) {
        let aim = |target| GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        };
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().objects[&kiki].tapped => {
                GameAction::ActivateAbility {
                    source_id: kiki,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                }
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TargetSelection { .. } => aim(conscripts),
            WaitingFor::TriggerTargetSelection { .. } => aim(kiki),
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            ref other => panic!("{other:?}"),
        };
        runner.act(action).expect("the answer is taken");
    }
    assert!(work()[1] > before, "reach: the offer's count is checked");
    assert_eq!(
        offer(runner.state()).schema.iteration_count,
        IterationCount::Fixed(1000)
    );
    runner
        .act(GameAction::DeclineShortcut)
        .expect("P0 declines the offer");
    let state = runner.state();
    assert!(
        state.stack.is_empty() && !state.objects[&kiki].tapped,
        "reach"
    );

    let [asked, before] = work();
    let mut config = create_config(AiDifficulty::Hard, Platform::Native);
    config.search.time_budget_ms = None;
    choose_action(state, P0, &config, &mut SmallRng::seed_from_u64(1)).expect("an action");
    let [performed, checked] = work();
    assert!(performed > asked, "reach: the search asks");
    assert_eq!(checked, before);
}

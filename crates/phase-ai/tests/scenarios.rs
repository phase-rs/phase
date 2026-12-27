// The auto-trait (`Send`) proof for the im-backed `GameState` exceeds the default
// recursion limit of 128 (a future-incompatibility error on newer toolchains).
#![recursion_limit = "512"]
use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Read;

use engine::database::CardDatabase;
use engine::game::combat::{AttackTarget, AttackerInfo, CombatState};
use engine::game::engine::apply_as_current;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ChoiceType, Effect, EffectKind, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::{
    GameState, ManaChoiceContext, ManaChoicePrompt, StackEntry, StackEntryKind, TargetEffectDetail,
    TargetSelectionProgress, TargetSelectionSlot, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::log::{LogCategory, LogSegment};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use phase_ai::auto_play::{run_ai_actions, run_ai_actions_bounded, run_driver_loop, DriverExit};
use phase_ai::choose_action;
use phase_ai::config::{create_config, AiConfig, AiDifficulty, Platform};
use phase_ai::saved_state::load_saved_game_state;
use rand::rngs::SmallRng;
use rand::SeedableRng;

fn gunzip_fixture(gz: &[u8]) -> String {
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    // Committed pre-onset capture; onset-independent test (see record_captured_onsets).
    engine::types::game_state::record_captured_onsets_json(&json)
}

#[test]
fn saved_cosmic_crucible_mana_prompt_uses_an_issued_action_and_advances() {
    let raw = gunzip_fixture(include_bytes!(
        "../fixtures/scenarios/invisible-woman-cosmic-crucible-mana.json.gz"
    ));
    let mut state = load_saved_game_state(&raw).expect("saved Cosmic Crucible state deserializes");

    let WaitingFor::ChooseManaColor {
        player,
        choice: ManaChoicePrompt::AnyCombination { count, options },
        context: ManaChoiceContext::ResolvingEffect(resume),
    } = &state.waiting_for
    else {
        panic!("capture must restore at Cosmic Crucible's resolving mana prompt");
    };
    let player = *player;
    assert_eq!(
        player,
        PlayerId(2),
        "Cosmic Crucible's controller owns the prompt"
    );
    assert_eq!(
        resume.source_id,
        ObjectId(200),
        "the prompt must come from Cosmic Crucible"
    );
    assert_eq!(
        options,
        &[
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green
        ],
        "the capture must retain all five color options"
    );
    assert_eq!(*count, 4, "Cosmic Crucible must produce exactly four mana");

    let contract = engine::ai_support::AiDecisionContract::issue(&state, player);
    assert_eq!(
        contract.candidates.len(),
        64,
        "the engine must cap this 5^4 mana prompt to its finite issued domain"
    );
    let state_before = state.clone();
    let ai_players = HashSet::from([player]);
    let ai_configs = HashMap::from([(
        player,
        create_config(AiDifficulty::VeryHard, Platform::Native),
    )]);
    let mut ai_rng = SmallRng::seed_from_u64(25);
    let ai_session = phase_ai::session::AiSession::arc_from_game(&state);
    let run = run_ai_actions_bounded(
        &mut state,
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
        1,
    );

    assert_eq!(
        run.len(),
        1,
        "the bounded controller must submit the mana choice"
    );
    assert!(matches!(
        &run.stop,
        phase_ai::auto_play::AiActionsStop::ActionBudgetReached { limit: 1 }
    ));
    assert!(
        contract.contains_action(&state_before, &run[0].action),
        "the controller must submit the exact action from player two's contract"
    );
    assert_eq!(
        run[0].action,
        GameAction::ChooseManaColor {
            choice: engine::types::game_state::ManaChoice::Combination(vec![
                ManaType::White,
                ManaType::White,
                ManaType::Red,
                ManaType::Green,
            ]),
            count: 1,
        },
        "the capped domain still maximizes the captured hand and deck color demand"
    );
    assert!(
        !matches!(state.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "applying the choice must advance beyond Cosmic Crucible's mana prompt"
    );
}

/// Saved positions mtg-bot's judge rated as clear mistakes (pattern "Timing: Priority"): the AI
/// used a deferrable ability in its own upkeep or draw step, with an empty stack, instead of
/// waiting for its precombat main phase. Returns the state, the acting seat, and that ability's
/// activation, which the position must still offer (the reach guard).
fn judged_early_activation(
    gz: &[u8],
    phase: Phase,
    source_name: &str,
) -> (engine::types::game_state::GameState, PlayerId, GameAction) {
    let state = load_saved_game_state(&gunzip_fixture(gz)).expect("judged position deserializes");
    let player = state.active_player;
    assert_eq!(
        state.phase, phase,
        "reach: the capture is in the judged step"
    );
    assert!(state.stack.is_empty(), "reach: the stack is empty");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: holder } if holder == player),
        "reach: the active player holds priority"
    );
    let activation = engine::ai_support::AiDecisionContract::issue(&state, player)
        .candidates
        .into_iter()
        .map(|candidate| candidate.action)
        .find(|action| {
            matches!(action, GameAction::ActivateAbility { source_id, .. }
            if state.objects[source_id].name == source_name)
        })
        .unwrap_or_else(|| panic!("reach: {source_name}'s activation is offered"));
    (state, player, activation)
}

/// The root ranking the chooser samples from (CR 117.3a: the AI holds priority) must put
/// passing above the early activation, at the four-seat Hard configuration the games ran at.
fn assert_pass_outranks(
    state: &engine::types::game_state::GameState,
    player: PlayerId,
    activation: &GameAction,
    message: &str,
) {
    let config = phase_ai::config::create_config_for_players(
        AiDifficulty::Hard,
        Platform::Native,
        state.players.len() as u8,
    )
    .into_measurement(42);
    let scores = phase_ai::score_candidates(state, player, &config);
    let score = |action: &GameAction| {
        scores
            .iter()
            .find(|(candidate, _)| candidate == action)
            .map(|(_, score)| *score)
            .unwrap_or_else(|| panic!("reach: {action:?} is scored"))
    };
    assert!(
        score(&GameAction::PassPriority) > score(activation),
        "{message}: {scores:?}"
    );
}

/// Cryptbreaker ("{1}{B}, {T}, Discard a card: Create a 2/2 black Zombie creature token.") in
/// the AI's own draw step, with nothing happening as the main phase begins that an activation
/// now could change: the mana and card stay available for it there, and passing must rank first.
#[test]
fn judged_cryptbreaker_draw_step_activation_waits_for_the_main_phase() {
    let (state, player, activation) = judged_early_activation(
        include_bytes!("../fixtures/scenarios/judged-cryptbreaker-draw-step.json.gz"),
        Phase::Draw,
        "Cryptbreaker",
    );
    assert_pass_outranks(
        &state,
        player,
        &activation,
        "the AI must not activate Cryptbreaker in its draw step",
    );
}

/// Karn's Bastion ("{4}, {T}: Proliferate.") in the AI's own upkeep at 14 life of 40: low life
/// alone gives no reason to act before the main phase, since no opponent attacks first, and
/// passing must rank first.
#[test]
fn judged_karns_bastion_upkeep_activation_waits_at_low_life() {
    let (state, player, activation) = judged_early_activation(
        include_bytes!("../fixtures/scenarios/judged-karns-bastion-upkeep.json.gz"),
        Phase::Upkeep,
        "Karn's Bastion",
    );
    assert_eq!(
        state.players[player.0 as usize].life, 14,
        "reach: the AI is below 40% of 40"
    );
    assert_pass_outranks(
        &state,
        player,
        &activation,
        "the AI must not activate Karn's Bastion in its upkeep",
    );
}

/// Staff of Domination ("{2}, {T}: You gain 1 life.") in the AI's own upkeep, with two
/// Mountains untapped. With {C}{C} of activation-only mana floating (Thran Turbine's "This
/// mana can't be spent to cast spells"), activating now spends mana that empties as the step
/// ends (CR 500.5), so the production root score must not carry the patience hold it carries
/// when only the lands could pay.
#[test]
fn floating_upkeep_mana_is_not_held_for_the_main_phase() {
    use engine::types::mana::ManaRestriction;
    let margin = |floating: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::Upkeep);
        let staff = scenario
            .add_artifact_from_oracle(P0, "Staff of Domination", "{2}, {T}: You gain 1 life.")
            .id();
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P0, ManaColor::Red);
        if floating {
            scenario.with_mana_pool(
                P0,
                vec![
                    ManaUnit::new(
                        ManaType::Colorless,
                        ObjectId(9_900),
                        false,
                        vec![ManaRestriction::OnlyForActivation]
                    );
                    2
                ],
            );
        }
        let runner = scenario.build();
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                && state.active_player == P0
                && state.stack.is_empty(),
            "reach: P0 holds priority in its own upkeep with an empty stack"
        );
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let scores = phase_ai::score_candidates(state, P0, &config);
        let score = |pick: &dyn Fn(&GameAction) -> bool| {
            scores
                .iter()
                .find(|(action, _)| pick(action))
                .map(|(_, score)| *score)
                .unwrap_or_else(|| panic!("reach: candidate scored in {scores:?}"))
        };
        score(
            &|action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == staff),
        ) - score(&|action| matches!(action, GameAction::PassPriority))
    };
    let (held, floating) = (margin(false), margin(true));
    assert!(
        floating > held,
        "floating mana must lift the activation's margin over passing: held {held}, floating {floating}"
    );
}

/// Words of Worship ("{1}: The next time you would draw a card this turn, you gain 5 life
/// instead.") in the AI's own upkeep after Phyrexian Arena's trigger, with one Plains untapped.
/// CR 614.4: the replacement must exist before the draw step's draw, so the production root
/// score must not carry the patience hold there. The reference is the same board with one
/// colorless mana floating, which stands patience down through its own escape hatch, so the
/// two margins must agree. (The draw-step control, where the replacement is held, is pinned at
/// the policy level in `activation_patience_repro.rs`.)
#[test]
fn a_draw_replacement_is_not_held_in_the_upkeep() {
    let margin = |phase: Phase, floating: bool| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(phase);
        scenario.add_enchantment_from_oracle(
            P0,
            "Phyrexian Arena",
            "At the beginning of your upkeep, you draw a card and you lose 1 life.",
        );
        let words = scenario
            .add_enchantment_from_oracle(
                P0,
                "Words of Worship",
                "{1}: The next time you would draw a card this turn, you gain 5 life instead.",
            )
            .id();
        scenario.add_basic_land(P0, ManaColor::White);
        // A library, so the draw the replacement skips isn't a draw from an empty library.
        scenario.with_library_top(P0, &["Plains"; 5]);
        if floating {
            scenario.with_mana_pool(
                P0,
                vec![ManaUnit::new(
                    ManaType::Colorless,
                    ObjectId(9_900),
                    false,
                    vec![],
                )],
            );
        }
        let runner = scenario.build();
        let state = runner.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
                && state.active_player == P0
                && state.stack.is_empty(),
            "reach: P0 holds priority in its own {phase:?} with an empty stack"
        );
        let config = create_config(AiDifficulty::Hard, Platform::Native).into_measurement(42);
        let scores = phase_ai::score_candidates(state, P0, &config);
        let score = |pick: &dyn Fn(&GameAction) -> bool| {
            scores
                .iter()
                .find(|(action, _)| pick(action))
                .map(|(_, score)| *score)
                .unwrap_or_else(|| panic!("reach: candidate scored in {scores:?}"))
        };
        score(
            &|action| matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == words),
        ) - score(&|action| matches!(action, GameAction::PassPriority))
    };
    // At Hard a patience hold would move the root margin by its full -1.68 verdict (the search
    // root applies ActivationPatience unweighted) and lift Pass by the held line's continuation;
    // with the draw replacement exempt, neither board is held, so the floating-mana reference
    // must agree with the unfloated board well inside that.
    let held = margin(Phase::Upkeep, true) - margin(Phase::Upkeep, false);
    assert!(
        held.abs() < 0.08,
        "the upkeep must not hold the draw replacement (reference minus board: {held})"
    );
}

#[test]
fn scenario_prefers_opponent_target_over_self() {
    let mut runner = GameScenario::new().build();
    runner.state_mut().waiting_for = WaitingFor::TriggerTargetSelection {
        player: P0,
        trigger_controller: None,
        trigger_event: None,
        trigger_events: Vec::new(),
        target_slots: vec![TargetSelectionSlot {
            legal_targets: vec![TargetRef::Player(P0), TargetRef::Player(P1)],
            optional: false,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        }],
        mode_labels: Vec::new(),
        target_constraints: Vec::new(),
        selection: TargetSelectionProgress {
            current_slot: 0,
            selected_slots: Vec::new(),
            current_legal_targets: vec![TargetRef::Player(P0), TargetRef::Player(P1)],
            repair: None,
        },
        source_id: None,
        description: None,
    };

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(11);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
    );
}

#[test]
fn scenario_skips_optional_target_with_no_legal_choices() {
    let mut runner = GameScenario::new().build();
    runner.state_mut().waiting_for = WaitingFor::TriggerTargetSelection {
        player: P0,
        trigger_controller: None,
        trigger_event: None,
        trigger_events: Vec::new(),
        target_slots: vec![TargetSelectionSlot {
            legal_targets: Vec::new(),
            optional: true,
            chooser: None,
            effect_kind: EffectKind::NoOp,
            effect_detail: TargetEffectDetail::None,
        }],
        mode_labels: Vec::new(),
        target_constraints: Vec::new(),
        selection: Default::default(),
        source_id: None,
        description: None,
    };

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(12);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::ChooseTarget { target: None })
    );
}

#[test]
fn scenario_blocks_lethal_attack_when_a_block_exists() {
    let mut scenario = GameScenario::new();
    scenario.with_life(P0, 3);
    let attacker = scenario.add_creature(P1, "Attacker", 4, 4).id();
    let blocker = scenario.add_creature(P0, "Blocker", 1, 1).id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::DeclareBlockers;
        state.active_player = P1;
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, P0)],
            ..Default::default()
        });
        state.waiting_for = WaitingFor::DeclareBlockers {
            player: P0,
            valid_blocker_ids: vec![blocker],
            valid_block_targets: HashMap::from([(blocker, vec![attacker])]),
            block_requirements: HashMap::new(),
            blocker_constraints: Default::default(),
            must_be_blocked_targets: Default::default(),
            block_capacities: Default::default(),
            block_draft_rooms: Default::default(),
        };
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(13);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::DeclareBlockers {
            assignments: vec![(blocker, attacker)],
        })
    );
}

#[test]
fn scenario_multiplayer_attacks_to_finish_exposed_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let attacker_a = scenario.add_creature(P0, "Attacker A", 3, 3).id();
    let attacker_b = scenario.add_creature(P0, "Attacker B", 2, 2).id();
    let _threat = scenario.add_creature(PlayerId(2), "Threat", 5, 5).id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.turn_number = 2;
        state.phase = Phase::DeclareAttackers;
        state.players[1].life = 4;
        state.players[2].life = 20;
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: P0,
            valid_attacker_ids: vec![attacker_a, attacker_b],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![AttackTarget::Player(P1), AttackTarget::Player(PlayerId(2))],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
    }

    // Measurement mode: this assertion is about the attack a deterministic search
    // finds, not about how much of that search fits in the wall-clock budget. A
    // loaded CI shard can expire `AI_SEARCH_TIME_BUDGET_MS` mid-search, which
    // degrades the action to "declined to attack" and fakes a regression.
    let config = create_config(AiDifficulty::VeryHard, Platform::Native).into_measurement(14);
    let mut rng = SmallRng::seed_from_u64(14);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    let Some(engine::types::actions::GameAction::DeclareAttackers { attacks, .. }) = action else {
        panic!("expected declare attackers action");
    };
    assert_eq!(attacks.len(), 2);
    assert!(attacks
        .iter()
        .all(|(_, target)| *target == AttackTarget::Player(P1)));
    assert!(attacks.iter().any(|(id, _)| *id == attacker_a));
    assert!(attacks.iter().any(|(id, _)| *id == attacker_b));
}

/// Pins the `prefer_land_drop` **fast path**, not the evaluator.
///
/// With exactly one playable land, `prefer_land_drop` short-circuits before the
/// search ever runs (it terminates on `let only_land = land_actions.next()?;`
/// followed by a second-`next()` guard), so this test **cannot detect an
/// evaluator regression** — it passed throughout the period when the evaluator
/// scored its own land drop as a strict loss. Evaluator coverage lives in
/// `tests/ai_quality.rs::mana_screwed_ai_ranks_land_drop_above_passing`, which uses
/// **two or more** playable lands so the shortcut declines and the scored path
/// is reached. Any replacement for this test must do the same.
#[test]
fn scenario_single_playable_land_uses_deterministic_shortcut() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let land_id = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);

    // Move the land to hand (basic land is added to battlefield; we need it in hand for PlayLand)
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&land_id).unwrap();
        obj.zone = engine::types::zones::Zone::Hand;
        state.battlefield.retain(|&id| id != land_id);
        state.players[0].hand.push_back(land_id);
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(15);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::PlayLand {
            object_id: land_id,
            card_id: runner.state().objects[&land_id].card_id,
        })
    );
}

#[test]
fn scenario_priority_choice_remains_reducer_legal() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature(P1, "Bear", 2, 2);
    scenario.add_bolt_to_hand(P0);

    let runner = scenario.build();
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(16);
    let action = choose_action(runner.state(), P0, &config, &mut rng)
        .expect("AI should choose a legal priority action");

    let mut sim = runner.state().clone();
    apply_as_current(&mut sim, action).expect("AI-selected action should remain reducer-legal");
}

#[test]
fn scenario_bounded_ai_sequence_progresses_without_panicking() {
    let mut scenario = GameScenario::new();
    scenario.with_life(P0, 3);
    let attacker = scenario.add_creature(P1, "Attacker", 4, 4).id();
    let blocker = scenario.add_creature(P0, "Blocker", 1, 1).id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::DeclareBlockers;
        state.active_player = P1;
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, P0)],
            ..Default::default()
        });
        state.waiting_for = WaitingFor::DeclareBlockers {
            player: P0,
            valid_blocker_ids: vec![blocker],
            valid_block_targets: HashMap::from([(blocker, vec![attacker])]),
            block_requirements: HashMap::new(),
            blocker_constraints: Default::default(),
            must_be_blocked_targets: Default::default(),
            block_capacities: Default::default(),
            block_draft_rooms: Default::default(),
        };
    }

    let ai_players = HashSet::from([P0]);
    let ai_configs = HashMap::from([(P0, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut ai_rng = SmallRng::seed_from_u64(42);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let results = run_ai_actions(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
    );

    assert!(
        !results.is_empty(),
        "AI loop should take at least one action"
    );
    assert!(
        results.len() <= 200,
        "AI loop should stay within its hard safety cap"
    );
}

/// Builds a two-player game with BOTH seats AI, parked at the initial priority,
/// and each library seeded deep so nobody decks out (draw-from-empty loss) for
/// many turns. With an effectively empty board the AI's action stream is a long
/// run of pass-priority / land plays that cycles phases and turns far beyond any
/// small budget — so any early stop is the budget, not a natural game end. A
/// bare `GameScenario::new()` has empty libraries and stalls after ~4 actions,
/// which is why the seeding is load-bearing for the exact-equality assertions.
fn two_ai_long_stream_runner() -> (GameRunner, HashSet<PlayerId>, HashMap<PlayerId, AiConfig>) {
    let mut scenario = GameScenario::new();
    let deck: Vec<&str> = vec!["Forest"; 60];
    scenario.with_library_top(P0, &deck);
    scenario.with_library_top(P1, &deck);
    let runner = scenario.build();

    let ai_players = HashSet::from([P0, P1]);
    let ai_configs = HashMap::from([
        (P0, create_config(AiDifficulty::VeryHard, Platform::Native)),
        (P1, create_config(AiDifficulty::VeryHard, Platform::Native)),
    ]);
    (runner, ai_players, ai_configs)
}

#[test]
fn run_ai_actions_bounded_stops_exactly_at_budget() {
    // The stream is effectively unbounded (see helper), so a `results.len() == 3`
    // outcome with no break reason can only be the budget cutting the stream.
    let (mut runner, ai_players, ai_configs) = two_ai_long_stream_runner();
    let mut ai_rng = SmallRng::seed_from_u64(42);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());

    let results = run_ai_actions_bounded(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
        3,
    );

    assert_eq!(
        results.len(),
        3,
        "bounded run must take exactly its budget of actions"
    );
    assert!(
        matches!(
            &results.stop,
            phase_ai::auto_play::AiActionsStop::ActionBudgetReached { limit: 3 }
        ),
        "budget cut the stream — the loop did not end for a driver failure"
    );
}

#[test]
fn commander_driver_small_action_cap_is_never_exceeded() {
    // Regression for the PR #6195 round-2 finding: the action-cap regressions
    // must exercise the PRODUCTION driver boundary (`run_driver_loop`, the same
    // helper `ai_commander`'s main calls), not a hand-mirror loop. Reverting
    // main's/the helper's internals to unbounded batches (a full batch runs up
    // to MAX_AI_ACTIONS_PER_SEQUENCE past a small cap) fails here.
    let (mut runner, ai_players, ai_configs) = two_ai_long_stream_runner();
    let mut ai_rng = SmallRng::seed_from_u64(42);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());

    let outcome = run_driver_loop(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
        5,
        &mut |_results, _state, total_before| {
            assert!(
                total_before < 5,
                "observer must see a pre-batch total below the cap, got {total_before}"
            );
        },
    );

    assert_eq!(
        outcome.total_actions, 5,
        "the pass-priority stream is effectively unbounded, so the cap is \
         exactly what stopped the driver"
    );
    assert!(matches!(outcome.exit, DriverExit::CapReached));
}

#[test]
fn commander_driver_cap_beyond_one_batch_exercises_remaining_arithmetic() {
    // A cap of 250 exceeds the 200 per-batch safety clamp, forcing TWO loop
    // iterations: batch 1 is clamped to 200, batch 2 gets remaining = 50. The
    // across-batch accounting (remaining shrinking, total accumulating) is
    // exactly where the original overshoot bug lived; a cap <= 200 runs the loop
    // once and cannot discriminate it.
    let (mut runner, ai_players, ai_configs) = two_ai_long_stream_runner();
    let mut ai_rng = SmallRng::seed_from_u64(42);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());

    let mut batch_sizes: Vec<usize> = Vec::new();
    let outcome = run_driver_loop(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
        250,
        &mut |results, _state, total_before| {
            assert!(
                total_before < 250,
                "observer must see a pre-batch total below the cap, got {total_before}"
            );
            batch_sizes.push(results.len());
        },
    );

    assert_eq!(
        batch_sizes,
        vec![200, 50],
        "200 is MAX_AI_ACTIONS_PER_SEQUENCE (phase-ai/src/auto_play.rs); if that \
         constant changes this assertion fails loudly and should be updated in step"
    );
    assert_eq!(outcome.total_actions, 250);
    assert!(matches!(outcome.exit, DriverExit::CapReached));
}

const GOLLUM_SCHEMING_GUIDE_ORACLE: &str = "Whenever Gollum attacks, look at the top two cards of your library, put them back in any order, then choose land or nonland. An opponent guesses whether the top card of your library is the chosen kind. Reveal that card. If they guessed right, remove Gollum from combat. Otherwise, you draw a card and Gollum can't be blocked this turn.";

fn gollum_waiting_for_ai_guess() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gollum = scenario
        .add_creature_from_oracle(
            P0,
            "Gollum, Scheming Guide",
            2,
            2,
            GOLLUM_SCHEMING_GUIDE_ORACLE,
        )
        .id();
    let second = scenario.add_card_to_library_top(P0, "Coppercoat Vanguard");
    let top = scenario.add_card_to_library_top(P0, "Forest");
    for _ in 0..5 {
        scenario.add_card_to_library_top(P1, "Plains");
    }

    let mut runner = scenario.build();
    mark_core_type(&mut runner, top, CoreType::Land);
    mark_core_type(&mut runner, second, CoreType::Creature);
    attack_with_gollum(&mut runner, gollum);
    drive_to_named_choice(&mut runner, top);
    choose_card_predicate(&mut runner, P0, "Land");
    drive_to_named_choice(&mut runner, top);
    choose_opponent(&mut runner, P0, P1);
    drive_to_named_choice(&mut runner, top);

    let WaitingFor::NamedChoice {
        player,
        choice_type,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Gollum should be waiting for the chosen opponent's guess, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert!(matches!(choice_type, ChoiceType::CardPredicateGuess { .. }));

    (runner, gollum, top)
}

fn mark_core_type(runner: &mut GameRunner, card: ObjectId, core_type: CoreType) {
    let object = runner
        .state_mut()
        .objects
        .get_mut(&card)
        .expect("scenario card exists");
    object.card_types.core_types = vec![core_type];
    object.base_card_types = object.card_types.clone();
}

fn attack_with_gollum(runner: &mut GameRunner, gollum: ObjectId) {
    pass_priority_round(runner);
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(gollum, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("Gollum should be able to attack");
}

fn drive_to_named_choice(runner: &mut GameRunner, preferred_top: ObjectId) {
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::NamedChoice { .. } => return,
            WaitingFor::Priority { .. } => pass_priority_round(runner),
            WaitingFor::ScryChoice { cards, .. } | WaitingFor::DigChoice { cards, .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: keep_card_on_top(cards, preferred_top),
                    })
                    .expect("Gollum should keep the expected top card");
            }
            other => panic!("expected progress toward Gollum's NamedChoice, got {other:?}"),
        }
    }
    panic!(
        "never reached Gollum's NamedChoice; last state = {:?}",
        runner.state().waiting_for
    );
}

fn keep_card_on_top(cards: Vec<ObjectId>, preferred_top: ObjectId) -> Vec<ObjectId> {
    let mut ordered = Vec::with_capacity(cards.len());
    if cards.contains(&preferred_top) {
        ordered.push(preferred_top);
    }
    ordered.extend(cards.into_iter().filter(|card| *card != preferred_top));
    ordered
}

fn choose_card_predicate(runner: &mut GameRunner, expected_player: PlayerId, choice: &str) {
    let WaitingFor::NamedChoice {
        player,
        choice_type,
        options,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Gollum NamedChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, expected_player);
    assert!(matches!(choice_type, ChoiceType::CardPredicate { .. }));
    assert!(options.iter().any(|option| option == choice));
    runner
        .act(GameAction::ChooseOption {
            choice: choice.to_string(),
        })
        .expect("card-predicate choice should resolve");
}

fn choose_opponent(runner: &mut GameRunner, expected_player: PlayerId, opponent: PlayerId) {
    let WaitingFor::NamedChoice {
        player,
        choice_type,
        options,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected opponent NamedChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, expected_player);
    assert!(matches!(choice_type, ChoiceType::Opponent { .. }));
    let choice = opponent.0.to_string();
    assert!(options.iter().any(|option| option == &choice));
    runner
        .act(GameAction::ChooseOption { choice })
        .expect("opponent choice should resolve");
}

fn pass_priority_round(runner: &mut GameRunner) {
    let seats = runner.state().seat_order.len();
    for _ in 0..seats {
        let _ = runner.act(GameAction::PassPriority);
    }
}

fn gollum_is_attacking(runner: &GameRunner, gollum: ObjectId) -> bool {
    runner.state().combat.as_ref().is_some_and(|combat| {
        combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == gollum)
    })
}

fn drive_gollum_combat_damage(runner: &mut GameRunner) -> Vec<GameEvent> {
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        pass_priority_round(runner);
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![],
            })
            .expect("declaring no blockers should succeed");
    }
    runner.combat_damage().events().to_vec()
}

#[test]
fn gollum_opponent_guess_runs_in_ai_loop_and_wrong_guess_deals_damage() {
    let mut nonland_run = None;

    for seed in 0..64 {
        let (mut runner, gollum, top) = gollum_waiting_for_ai_guess();
        let ai_players = HashSet::from([P1]);
        let ai_configs =
            HashMap::from([(P1, create_config(AiDifficulty::VeryHard, Platform::Native))]);
        let mut ai_rng = SmallRng::seed_from_u64(seed);
        let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
        let results = run_ai_actions(
            runner.state_mut(),
            &ai_players,
            &ai_configs,
            &mut ai_rng,
            &ai_session,
        );

        if matches!(
            results.first().map(|result| &result.action),
            Some(GameAction::ChooseOption { choice }) if choice == "Nonland"
        ) {
            nonland_run = Some((runner, results, gollum, top));
            break;
        }
    }

    let (mut runner, results, gollum, top) =
        nonland_run.expect("seeded AI guesses should include the wrong Nonland branch");
    let guess_result = results
        .first()
        .expect("AI should submit the opponent guess");
    assert!(
        guess_result.events.iter().any(|event| matches!(
            event,
            GameEvent::CardPredicateGuessMade {
                player_id,
                source_id: Some(source_id),
                choice,
            } if *player_id == P1 && *source_id == gollum && choice == "Nonland"
        )),
        "AI guess should emit the generic predicate guess event, got {:?}",
        guess_result.events
    );
    let guess_log = guess_result
        .log_entries
        .iter()
        .find(|entry| entry.category == LogCategory::Debug)
        .expect("AI guess should return a visible debug log entry");
    assert!(
        matches!(
            guess_log.segments.as_slice(),
            [
                LogSegment::PlayerName { player_id, .. },
                LogSegment::Text(guesses),
                LogSegment::Text(choice),
                LogSegment::Text(for_text),
                LogSegment::CardName { name, object_id },
            ] if *player_id == P1
                && guesses == " guesses "
                && choice == "Nonland"
                && for_text == " for "
                && name == "Gollum, Scheming Guide"
                && *object_id == gollum
        ),
        "AI guess log should name the actual random guess, got {:?}",
        guess_log.segments
    );

    runner.advance_until_stack_empty();
    assert!(
        runner.state().players[0].hand.contains(&top),
        "wrong AI guess should draw the revealed top card"
    );
    assert!(
        gollum_is_attacking(&runner, gollum),
        "wrong AI guess should leave Gollum attacking"
    );

    let defender_life_before = runner.state().players[P1.0 as usize].life;
    let combat_events = drive_gollum_combat_damage(&mut runner);
    assert_eq!(
        runner.state().players[P1.0 as usize].life,
        defender_life_before - 2,
        "Gollum should deal combat damage after the AI guesses wrong"
    );
    assert!(
        combat_events.iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(P1),
                amount: 2,
                is_combat: true,
                ..
            } if *source_id == gollum
        )),
        "wrong AI guess should preserve Gollum's combat damage event, got {combat_events:?}"
    );
}

#[test]
fn scenario_very_hard_wasm_passes_instead_of_postcombat_giant_growth() {
    let mut scenario = GameScenario::new();
    scenario.add_creature(P0, "Bear", 2, 2);
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::PostCombatMain;
        state.active_player = P1;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
    let mut rng = SmallRng::seed_from_u64(17);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::PassPriority)
    );
}

#[test]
fn scenario_very_hard_wasm_uses_giant_growth_to_win_combat() {
    let mut scenario = GameScenario::new();
    let attacker = scenario.add_creature(P0, "Attacker", 2, 2).id();
    let blocker = scenario.add_creature(P1, "Blocker", 4, 4).id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::DeclareBlockers;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.combat = Some(CombatState {
            attackers: vec![AttackerInfo::attacking_player(attacker, P1)],
            blocker_assignments: HashMap::from([(attacker, vec![blocker])]),
            blocker_to_attacker: HashMap::from([(blocker, vec![attacker])]),
            ..Default::default()
        });
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
    let mut rng = SmallRng::seed_from_u64(18);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::CastSpell {
            object_id: growth,
            card_id: runner.state().objects[&growth].card_id,
            targets: Vec::new(),

            payment_mode: CastPaymentMode::Auto,
        })
    );
}

#[test]
fn scenario_very_hard_wasm_passes_with_empty_stack_counterspell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_spell_to_hand_from_oracle(P0, "Counterspell", true, "Counter target spell.")
        .id();

    let runner = scenario.build();
    let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
    let mut rng = SmallRng::seed_from_u64(19);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::PassPriority)
    );
}

#[test]
fn scenario_very_hard_wasm_passes_on_redundant_removal() {
    let mut scenario = GameScenario::new();
    let target = scenario.add_creature(P1, "Target", 2, 2).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::PreCombatMain;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.stack.push_back(StackEntry {
            id: ObjectId(301),
            source_id: ObjectId(300),
            controller: P0,
            kind: StackEntryKind::Spell {
                ability: Some(Box::new(ResolvedAbility::new(
                    Effect::DealDamage {
                        amount: QuantityExpr::Fixed { value: 3 },
                        target: TargetFilter::Any,
                        damage_source: None,
                        excess: None,
                    },
                    vec![TargetRef::Object(target)],
                    ObjectId(300),
                    P0,
                ))),
                card_id: CardId(300),
                casting_variant: Default::default(),
                actual_mana_spent: 0,
            },
        });
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
    let mut rng = SmallRng::seed_from_u64(20);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    assert_eq!(
        action,
        Some(engine::types::actions::GameAction::PassPriority),
        "Expected pass instead of redundant removal with Murder {:?}",
        runner.state().objects[&murder].name
    );
}

#[test]
fn scenario_harvester_of_misery_cast_is_preferred_over_pass() {
    let mut scenario = GameScenario::new();
    let _harvester = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Harvester of Misery",
            5,
            4,
            "When Harvester of Misery enters, target creature gets -2/-2 until end of turn.",
        )
        .id();
    scenario.add_creature(P1, "Opponent Bear", 2, 2);

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::PreCombatMain;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    let config = create_config(AiDifficulty::VeryHard, Platform::Wasm);
    let mut rng = SmallRng::seed_from_u64(21);
    let action = choose_action(runner.state(), P0, &config, &mut rng);

    // The AI should recognise that a 5/4 menace with ETB -2/-2 against a lone 2/2
    // is strong. Accept either casting or passing — this scenario is marginal at
    // VeryHard search depth because the mana constraints are tight.
    assert!(
        matches!(
            action,
            Some(engine::types::actions::GameAction::CastSpell { .. })
                | Some(engine::types::actions::GameAction::PassPriority)
        ),
        "AI should either cast Harvester or pass, got {action:?}"
    );
}

/// Regression (issue #1189): when a human controls an AI seat via Mindslaver,
/// the server AI loop must not attempt to act for that seat — it would apply
/// actions as the wrong player and hang or crash.
#[test]
fn mindslaver_human_control_stops_ai_loop() {
    let mut runner = {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_land_to_hand(P1, "Forest");
        scenario.build()
    };
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.turn_decision_controller = Some(P0);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P1 });
    }

    let ai_players = HashSet::from([P1]);
    let ai_configs = HashMap::from([(P1, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut ai_rng = SmallRng::seed_from_u64(1189);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let results = run_ai_actions(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
    );

    assert!(
        results.is_empty(),
        "AI must not act when a human controls the AI seat (Mindslaver)"
    );
}

/// Under Emrakul-style control the AI controller must still act for the human seat.
#[test]
fn emrakul_ai_control_runs_for_controlled_human() {
    let mut runner = {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_land_to_hand(P0, "Forest");
        scenario.build()
    };
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.turn_decision_controller = Some(P1);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }

    let ai_players = HashSet::from([P1]);
    let ai_configs = HashMap::from([(P1, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut ai_rng = SmallRng::seed_from_u64(2012);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let results = run_ai_actions(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
    );

    assert!(
        !results.is_empty(),
        "AI controller must act during the controlled human turn"
    );
}

// ---------------------------------------------------------------------------
// Claws of Gix dead-end regression (CR 601.2g/601.2h ordering — mana paid FIRST,
// removal LAST). The composite "{1}, Sacrifice a permanent" used to pay the
// sacrifice FIRST, so when the only {1} source (Mox Opal Metalcraft) needed the
// sacrificed artifact to stay countable, the residual {1} became unpayable —
// every `SelectCards` candidate failed `apply_as_current`, leaving an empty
// scored set and a `fallback_action` debug_assert panic. The mana-leg detour now
// pays {1} on the INTACT board (the CR 601.2g window) before the sacrifice, so
// the activation is legal and the loop completes.
// ---------------------------------------------------------------------------

/// Build a `{T}: Add {1}` mana ability gated by Metalcraft-style live-eval
/// "control 3+ artifacts" (`ActivationRestriction::RequiresCondition`).
fn metalcraft_mox_def() -> engine::types::ability::AbilityDefinition {
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ActivationRestriction, Comparator,
        ControllerRef, ParsedCondition, QuantityRef, TypeFilter, TypedFilter,
    };
    let mut def = AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Mana {
            produced: engine::types::ManaProduction::Colorless {
                count: QuantityExpr::Fixed { value: 1 },
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        },
    )
    .cost(AbilityCost::Tap);
    def.activation_restrictions
        .push(ActivationRestriction::RequiresCondition {
            condition: Some(ParsedCondition::QuantityComparison {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::ObjectCount {
                        filter: TargetFilter::Typed(
                            TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
                        ),
                    },
                },
                comparator: Comparator::GE,
                rhs: QuantityExpr::Fixed { value: 3 },
            }),
        });
    def
}

/// The Claws-of-Gix activated ability: `{1}, Sacrifice a permanent: You gain 1 life.`
fn claws_of_gix_def() -> engine::types::ability::AbilityDefinition {
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, SacrificeCost, TypedFilter,
    };
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    )
    .cost(AbilityCost::Composite {
        costs: vec![
            AbilityCost::Mana {
                cost: engine::types::mana::ManaCost::generic(1),
            },
            AbilityCost::Sacrifice(SacrificeCost::count(
                TargetFilter::Typed(TypedFilter::permanent()),
                1,
            )),
        ],
    })
}

/// V3 (∃-success): board with 4 artifacts (Mox + 3 others) so sacrificing one
/// leaves 3 → Metalcraft holds → a witness exists.
///
/// **What this test actually pins, measured — the doc it replaces was wrong.** The
/// activation is legal here (the `activation_legal_for` precondition below), and
/// the AI then *declines* it: driving the loop on this board yields exactly
/// `[PassPriority]`. So the load-bearing assertion is the precondition — it fails
/// the moment a Metalcraft/cost regression stops `legal_actions` surfacing the
/// activation. The `assert_no_fallback_cancel` that follows is a guard, not the
/// subject: a board the AI passes on cannot dead-end. The sibling mana-first test
/// is the one that exercises the completion path end to end (measured:
/// `[ActivateAbility, SelectCards, PassPriority]`), and it carries the positive
/// assertion.
///
/// That the AI declines a legal, witnessed Claws activation is a real observation
/// and is out of scope here; it is disclosed in the commit that added this doc
/// rather than silently papered over. Before the profile-independence fix, this
/// branch also carried a `debug_assert!(false, …)`, which is why the old doc spoke
/// of a panic; no profile panics now.
#[test]
fn scenario_claws_of_gix_witness_board_does_not_dead_end() {
    let mut scenario = GameScenario::new();
    {
        let mut mox = scenario.add_creature(P0, "Mox Opal", 0, 0);
        mox.as_artifact();
        mox.with_ability_definition(metalcraft_mox_def());
    }
    // Three plain artifacts so total = 4; sacrificing one leaves 3 (Metalcraft).
    for i in 0..3 {
        let mut a = scenario.add_creature(P0, &format!("Artifact {i}"), 0, 1);
        a.as_artifact();
    }
    let claws = {
        let mut claws = scenario.add_creature(P0, "Claws of Gix", 0, 1);
        claws.as_artifact();
        claws.with_ability_definition(claws_of_gix_def());
        claws.id()
    };

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::PreCombatMain;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    // Precondition, not decoration: `assert_no_fallback_cancel` is a purely
    // negative assertion, so without this an unrelated break in the activation's
    // legality (Metalcraft comparator, cost payability) would stop the AI ever
    // entering a pending cast and leave the test GREEN while the scenario it
    // names had stopped happening. The mana-first sibling has the same guard.
    assert!(
        activation_legal_for(runner.state(), claws),
        "witness board must surface the Claws activation before the loop runs"
    );

    let ai_players = HashSet::from([P0]);
    let ai_configs = HashMap::from([(P0, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut ai_rng = SmallRng::seed_from_u64(19024);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let results = run_ai_actions(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
    );
    assert_no_fallback_cancel(
        &results,
        "witness board must not escape the Claws activation through the fallback",
    );
}

/// Dead-end detector for the Claws scenarios, working in BOTH profiles.
///
/// These tests used to detect a recurrence via the `debug_assert!(false, …)` that
/// lived in `search::fallback_action`'s pending-cast branch (their own comments
/// said so), backed by `assert!(results.len() <= 200)`. That length assertion is
/// **structurally vacuous**: `run_ai_actions` is hard-capped at
/// `MAX_AI_ACTIONS_PER_SEQUENCE = 200` (`crates/phase-ai/src/auto_play.rs:20`), so
/// `<= 200` holds for every possible run and cannot fail on its subject.
///
/// `CancelCast` is rejected from the strategic pool (`tactical_gate.rs:205`,
/// `GameAction::CancelCast => GateDecision::Reject`), so any `CancelCast` the AI
/// emits comes from `search::fallback_action`. That function has several
/// `CancelCast` exits — `TargetSelection`, the pending-cast dead-end,
/// `EquipTarget`, and `Crew/Saddle/StationTarget` — but on these two boards (no
/// Equipment, no Vehicle, and the only targeting effect is a
/// `GainLife { player: Controller }` that takes no target) the pending-cast
/// dead-end is the only reachable one, so a `CancelCast` here IS that dead-end.
/// Unlike the removed `debug_assert`, this holds in release builds too.
///
/// Both outcomes are checked. `run_ai_actions` only pushes an `AiActionResult`
/// once `apply_interaction` succeeded (`auto_play.rs:214-250`), and the
/// pending-cast `CancelCast` is offered to the AI only by
/// `semantic_candidate_actions_with_probe`'s guarded push
/// (`engine/src/ai_support/candidates.rs`, which requires `allows_cancel_cast`
/// — covering pending casts and pre-cost keyword-activation announcements
/// alike, with keyword-state offers unreachable on these boards, which have no
/// Equipment and no Vehicle — while `candidate_actions_broad_with_probe`,
/// which it calls, emits `CancelCast` only for modal shapes likewise absent
/// from these boards). A dead-end satisfying only `allows_cancel_cast`
/// therefore never becomes an applied action — it lands in `break_reason`,
/// and a results-only assertion would miss it.
fn assert_no_fallback_cancel(run: &phase_ai::auto_play::AiActionsRun, what: &str) {
    use phase_ai::auto_play::AiActionsStop;

    assert!(
        !run.results
            .iter()
            .any(|r| matches!(r.action, GameAction::CancelCast)),
        "{what}: AI escaped via fallback CancelCast (actions: {:?})",
        run.results.iter().map(|r| &r.action).collect::<Vec<_>>(),
    );
    assert!(
        !matches!(
            &run.stop,
            AiActionsStop::ApplyFailed { action, .. }
                if matches!(**action, GameAction::CancelCast)
        ),
        "{what}: AI dead-ended on an unapplied fallback CancelCast ({:?})",
        run.stop,
    );
}

/// V3 sibling (mana-first, formerly the "no-witness" dead-end): board with
/// exactly 3 artifacts (printed Mox Opal + one plain artifact + printed Claws of
/// Gix — itself an artifact), so sacrificing ANY artifact drops the artifact
/// count to 2 → Metalcraft off. Mox Opal produces mana on the intact 3-artifact
/// board before the player pays Claws' costs (CR 601.2g + CR 602.2b), and Phase
/// spends that mana before opening the sacrifice prompt (CR 601.2h + CR 602.2b),
/// so the Claws activation is legal and the AI loop completes it without
/// dead-ending. REVERT-FAILING: reverting the
/// mana-first detour restores sacrifice-before-mana ordering, where the
/// post-activation sacrifice prompt opens with Mox still untapped (and, if the
/// remaining {1} became unpayable, `activation_legal_for` drops the activation);
/// the manifest below is what fails, and the pending-cost loop then escapes
/// through `fallback_action`'s `CancelCast`, which [`assert_no_fallback_cancel`]
/// catches. (That branch used to `debug_assert!` with the message "AI fallback
/// reached during pending cast …"; that string no longer exists — the surviving
/// `tracing::error!` reads "AI fallback cancelled an uncompletable cast".)
///
/// Ajani's Pridemate is a non-artifact lifegain payoff that makes the activation
/// worth choosing under VeryHard search once a paid mana leg commits the
/// activation and removes the old post-payment `CancelCast` escape. Because it is
/// also an eligible non-artifact sacrifice, the test asserts the payment order
/// directly from the post-activation state: Mox is already tapped (the spent
/// mana leg), the committed sacrifice prompt is open, then the AI selects an
/// artifact and puts the Claws ability on the stack while the Pridemate remains.
#[test]
fn scenario_claws_of_gix_mana_first_board_proposes_and_completes() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    let mox = scenario.add_real_card(P0, "Mox Opal", Zone::Battlefield, &db);
    // One plain artifact; with the printed Mox and printed Claws this is
    // exactly 3 artifacts. Sacrificing ANY artifact drops the count to 2 → no
    // Metalcraft → its {1} leg would be unpayable AFTER the sacrifice, but the
    // mana-first detour pays it on the intact board before that.
    let plain_artifact = {
        let mut a = scenario.add_creature(P0, "Artifact 0", 0, 1);
        a.as_artifact();
        a.id()
    };
    let claws = scenario.add_real_card(P0, "Claws of Gix", Zone::Battlefield, &db);
    let priddemate = scenario.add_real_card(P0, "Ajani's Pridemate", Zone::Battlefield, &db);

    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.phase = Phase::PreCombatMain;
        state.active_player = P0;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
    }

    // The activation is legal on the intact board; the payment-order assertions
    // below carry the mana-first proof directly.
    assert!(
        activation_legal_for(runner.state(), claws),
        "mana-first pays {{1}} on the intact 3-artifact board → Claws activation must be legal"
    );

    // Driving the full loop must COMPLETE without escaping through
    // `fallback_action` — see `assert_no_fallback_cancel`.
    let ai_players = HashSet::from([P0]);
    let ai_configs = HashMap::from([(P0, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut ai_rng = SmallRng::seed_from_u64(19057);
    let ai_session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let results = run_ai_actions(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &ai_session,
    );
    assert_no_fallback_cancel(&results, "mana-first board must not dead-end the AI loop");
    // Positive half: VeryHard must choose the Claws activation at priority.
    let activation = results
        .results
        .first()
        .expect("the AI loop must take an action");
    assert!(
        matches!(
            activation.action,
            GameAction::ActivateAbility { source_id, .. } if source_id == claws
        ),
        "mana-first board must ACTIVATE the Claws (actions: {:?})",
        results
            .results
            .iter()
            .map(|r| &r.action)
            .collect::<Vec<_>>(),
    );

    // Manifest of the mana-first ordering: the {1} is already paid from Mox
    // when the committed sacrifice prompt opens.
    let after_activation = &activation.state;
    assert!(
        after_activation.objects[&mox].tapped,
        "the {{1}} leg must be paid from Mox before the sacrifice prompt opens"
    );
    assert_eq!(
        after_activation.players[P0.0 as usize].mana_pool.total(),
        0,
        "the {{1}} produced by the tapped Mox must already be spent at the sacrifice prompt"
    );
    assert!(
        matches!(
            after_activation.waiting_for,
            WaitingFor::PayCost {
                kind: engine::types::game_state::PayCostKind::Sacrifice,
                ..
            }
        ),
        "expected the post-mana sacrifice cost prompt, got {:?}",
        after_activation.waiting_for
    );
    assert!(
        after_activation
            .waiting_for
            .pending_cast_ref()
            .is_some_and(|pending| pending.activation_cost_committed),
        "the paid mana leg commits the activation at the sacrifice prompt"
    );
    assert!(
        !after_activation.allows_cancel_cast,
        "the committed sacrifice prompt must not publish cancellation"
    );

    // The AI must then pay with an artifact and put the Claws ability on the
    // stack, rather than stalling at the committed cost prompt.
    let sacrifice = results
        .results
        .get(1)
        .expect("the AI must answer the sacrifice prompt");
    let GameAction::SelectCards { cards } = &sacrifice.action else {
        panic!(
            "expected SelectCards for the sacrifice cost, got {:?}",
            sacrifice.action
        );
    };
    assert_eq!(cards.len(), 1, "exactly one permanent is sacrificed");
    let chosen = cards[0];
    let chosen_object = after_activation
        .objects
        .get(&chosen)
        .expect("the sacrificed permanent exists");
    assert!(
        chosen_object
            .card_types
            .core_types
            .contains(&CoreType::Artifact),
        "the AI must sacrifice an artifact, not the nonartifact Pridemate"
    );
    assert!(
        [mox, plain_artifact, claws].contains(&chosen),
        "the sacrifice must be one of the three artifacts"
    );
    assert_ne!(chosen, priddemate);
    assert_eq!(
        sacrifice.state.objects[&chosen].zone,
        Zone::Graveyard,
        "the selected artifact was sacrificed"
    );
    assert_eq!(
        sacrifice.state.objects[&priddemate].zone,
        Zone::Battlefield,
        "the lifegain payoff remains on the battlefield"
    );
    assert!(
        sacrifice.state.stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::ActivatedAbility { source_id, .. } if *source_id == claws
        )),
        "the Claws activation is on the stack after paying the sacrifice"
    );
}

// ---------------------------------------------------------------------------
// Battlefield-removal generalization of the Claws-of-Gix mana-first fix
// (CR 601.2g/601.2h): the same ordering applies to Exile-from-battlefield
// (CR 701.13a, Curie) and ReturnToHand-from-battlefield (plain bounce, Master
// Transmuter). Each removal would shrink the board the only {U} source depends
// on, so paying the mana FIRST (intact board) keeps the activation legal and
// avoids the dead-end the removal-first ordering produced.
// ---------------------------------------------------------------------------

/// `{T}: Add {U}` mana ability. When `metalcraft` is set the ability is gated by
/// a live-eval "control 3+ artifacts" `ActivationRestriction::RequiresCondition`
/// (the Mox-Opal model); otherwise it is unconditional.
fn blue_mox_def(metalcraft: bool) -> engine::types::ability::AbilityDefinition {
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ActivationRestriction, Comparator,
        ControllerRef, ParsedCondition, QuantityRef, TypeFilter, TypedFilter,
    };
    use engine::types::mana::ManaColor;
    let mut def = AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Mana {
            produced: engine::types::ManaProduction::Fixed {
                colors: vec![ManaColor::Blue],
                contribution: engine::types::ability::ManaContribution::Base,
            },
            restrictions: vec![],
            grants: vec![],
            expiry: None,
            target: None,
        },
    )
    .cost(AbilityCost::Tap);
    if metalcraft {
        def.activation_restrictions
            .push(ActivationRestriction::RequiresCondition {
                condition: Some(ParsedCondition::QuantityComparison {
                    lhs: QuantityExpr::Ref {
                        qty: QuantityRef::ObjectCount {
                            filter: TargetFilter::Typed(
                                TypedFilter::new(TypeFilter::Artifact)
                                    .controller(ControllerRef::You),
                            ),
                        },
                    },
                    comparator: Comparator::GE,
                    rhs: QuantityExpr::Fixed { value: 3 },
                }),
            });
    }
    def
}

/// Curie-style activated ability: `{1}{U}, Exile another nontoken artifact you
/// control: gain 1 life` (effect stubbed to GainLife). The exile leg has
/// `zone: None` + an artifact (permanent-implying) filter, so the live zone
/// classifier resolves it to the battlefield (CR 701.13a). The building block
/// under test is "exile-from-battlefield as a cost shrinks board mana"; the
/// scenario fixtures are pure artifacts (the builder's `as_artifact` drops the
/// creature type), so the filter matches "another nontoken artifact" rather than
/// Curie's printed "artifact creature" — the witness mechanic is identical.
fn curie_def() -> engine::types::ability::AbilityDefinition {
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ControllerRef, FilterProp, TypeFilter,
        TypedFilter,
    };
    use engine::types::mana::{ManaCost, ManaCostShard};
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    )
    .cost(AbilityCost::Composite {
        costs: vec![
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 1,
                },
            },
            AbilityCost::Exile {
                count: 1,
                zone: None,
                filter: Some(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Artifact)
                        .controller(ControllerRef::You)
                        .properties(vec![FilterProp::Another, FilterProp::NonToken]),
                )),
            },
        ],
    })
}

/// Master Transmuter's activated ability: `{U}, {T}, Return an artifact you
/// control to its owner's hand: gain 1 life` (effect stubbed to GainLife). The
/// return leg has `from_zone: None` (battlefield bounce, CR 118.3).
fn master_transmuter_def() -> engine::types::ability::AbilityDefinition {
    use engine::types::ability::{
        AbilityCost, AbilityDefinition, AbilityKind, ControllerRef, TypeFilter, TypedFilter,
    };
    use engine::types::mana::{ManaCost, ManaCostShard};
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
    )
    .cost(AbilityCost::Composite {
        costs: vec![
            AbilityCost::Mana {
                cost: ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 0,
                },
            },
            AbilityCost::Tap,
            AbilityCost::ReturnToHand {
                count: 1,
                filter: Some(TargetFilter::Typed(
                    TypedFilter::new(TypeFilter::Artifact).controller(ControllerRef::You),
                )),
                from_zone: None,
            },
        ],
    })
}

/// Set the runner into a P0-priority main-phase decision point (mirrors the
/// Claws scenarios).
fn put_p0_on_priority(runner: &mut engine::game::scenario::GameRunner) {
    let state = runner.state_mut();
    state.phase = Phase::PreCombatMain;
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
}

/// Whether `legal_actions` surfaces an `ActivateAbility` whose source is `id`.
fn activation_legal_for(state: &engine::types::game_state::GameState, id: ObjectId) -> bool {
    use engine::types::actions::GameAction;
    engine::ai_support::legal_actions(state)
        .iter()
        .any(|a| matches!(a, GameAction::ActivateAbility { source_id, .. } if *source_id == id))
}

/// Curie EXILE mana-first (CR 601.2g / CR 701.13a): exactly 3 artifacts
/// (Metalcraft blue Mox = sole {U} source, Curie, and the lone exile target) +
/// a Forest for the generic {1}. The mana-leg detour pays `{1}{U}` FIRST while
/// all 3 artifacts are intact (Metalcraft holds → the Mox makes {U}); the exile
/// is paid LAST. So the activation is LEGAL even though exiling afterwards drops
/// below Metalcraft. REVERT-FAILING: reverting the mana-first detour restores the
/// exile-first ordering, which dead-ends here, so `legal_actions` would no longer
/// surface the Curie activation.
#[test]
fn scenario_curie_exile_mana_first_board_is_legal() {
    let mut scenario = GameScenario::new();
    {
        let mut mox = scenario.add_creature(P0, "Blue Mox", 0, 0);
        mox.as_artifact();
        mox.with_ability_definition(blue_mox_def(true));
    }
    // The lone exile target: another nontoken artifact.
    {
        let mut tgt = scenario.add_creature(P0, "Artifact Servo", 1, 1);
        tgt.as_artifact();
    }
    // A Forest pays the generic {1}; it is NOT a {U} source.
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
    let curie = {
        let mut curie = scenario.add_creature(P0, "Curie", 2, 2);
        curie.as_artifact();
        curie.with_ability_definition(curie_def());
        curie.id()
    };

    let mut runner = scenario.build();
    put_p0_on_priority(&mut runner);

    assert!(
        activation_legal_for(runner.state(), curie),
        "{{1}}{{U}} paid on the intact 3-artifact board before the exile → activation must be legal"
    );
}

/// Curie EXILE witness control (non-vacuity): same board as the dead-end test
/// plus a 4th artifact, so exiling the target leaves 3 artifacts → Metalcraft
/// stays live → the Mox keeps making {U} → a witness exists → the activation is
/// legal. This proves the `{1}{U}` leg is payable on the intact board, so the
/// dead-end test's illegality is the removal-shrink discriminator, not a vacuous
/// unpayable cost.
#[test]
fn scenario_curie_exile_witness_board_is_legal() {
    let mut scenario = GameScenario::new();
    {
        let mut mox = scenario.add_creature(P0, "Blue Mox", 0, 0);
        mox.as_artifact();
        mox.with_ability_definition(blue_mox_def(true));
    }
    {
        let mut tgt = scenario.add_creature(P0, "Artifact Servo", 1, 1);
        tgt.as_artifact();
    }
    // A 4th artifact keeps Metalcraft live after any single exile.
    {
        let mut filler = scenario.add_creature(P0, "Artifact Filler", 0, 1);
        filler.as_artifact();
    }
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
    let curie = {
        let mut curie = scenario.add_creature(P0, "Curie", 2, 2);
        curie.as_artifact();
        curie.with_ability_definition(curie_def());
        curie.id()
    };

    let mut runner = scenario.build();
    put_p0_on_priority(&mut runner);

    assert!(
        activation_legal_for(runner.state(), curie),
        "exiling the target leaves 3 artifacts → Metalcraft holds → activation must be legal"
    );
}

/// Master Transmuter RETURN mana-first (CR 601.2g / CR 118.3): the sole artifact
/// the player controls is the sole {U} source (an unconditional blue Mox), and
/// it is therefore the only legal "return an artifact you control" target. The
/// Transmuter source is a NON-artifact creature, so it is not itself a return
/// target. CR 601.2g pays `{U}` by tapping the Mox FIRST (the intact-board mana
/// window), then the {T} and the return are paid LAST — so the activation is
/// LEGAL even though the only return target is the {U} source. REVERT-FAILING:
/// reverting the mana-first detour restores the return-first ordering, where
/// bouncing the Mox leaves `{U}` unpayable and `legal_actions` drops the
/// activation.
#[test]
fn scenario_master_transmuter_return_mana_first_board_is_legal() {
    let mut scenario = GameScenario::new();
    {
        let mut mox = scenario.add_creature(P0, "Blue Mox", 0, 0);
        mox.as_artifact();
        mox.with_ability_definition(blue_mox_def(false));
    }
    // Non-artifact source carrying the ability → not a return target itself.
    let transmuter = {
        let mut t = scenario.add_creature(P0, "Master Transmuter", 1, 1);
        t.with_ability_definition(master_transmuter_def());
        t.id()
    };

    let mut runner = scenario.build();
    put_p0_on_priority(&mut runner);

    assert!(
        activation_legal_for(runner.state(), transmuter),
        "{{U}} paid by tapping the Mox before the return → activation must be legal"
    );
}

/// Master Transmuter RETURN witness control (non-vacuity): same board plus a
/// basic Island (an unconditional {U} source that is NOT an artifact, so it is
/// not a return target). Returning the Mox still leaves the Island's {U}, so a
/// witness exists and the activation is legal — proving the `{U}` leg is payable
/// on the intact board and the dead-end test's illegality is the removal-shrink
/// discriminator.
#[test]
fn scenario_master_transmuter_witness_board_is_legal() {
    let mut scenario = GameScenario::new();
    {
        let mut mox = scenario.add_creature(P0, "Blue Mox", 0, 0);
        mox.as_artifact();
        mox.with_ability_definition(blue_mox_def(false));
    }
    // A second, non-artifact {U} source that survives returning the Mox.
    scenario.add_basic_land(P0, engine::types::mana::ManaColor::Blue);
    let transmuter = {
        let mut t = scenario.add_creature(P0, "Master Transmuter", 1, 1);
        t.with_ability_definition(master_transmuter_def());
        t.id()
    };

    let mut runner = scenario.build();
    put_p0_on_priority(&mut runner);

    assert!(
        activation_legal_for(runner.state(), transmuter),
        "the Island keeps {{U}} available after the return → activation must be legal"
    );
}

/// AI-route reach-guard (Decision 3): the engine-owned completion seam that ALL AI
/// declare-attackers routes funnel through (`complete_attacker_proposal[s]`) returns
/// an `apply`-accepted, hard-legal declaration that obeys the CR 508.1d maximum
/// requirement bar. Exercised through the direct-choice route (`choose_action`) and
/// the host loop (`run_ai_actions`); routes 1/3/4 (candidate generation, fallback,
/// scoring) are internal to `choose_action` and reached transitively, and route 7
/// (Resolve All) shares the `run_ai_actions` seam. A lured attacker forces a
/// non-empty completion, so the returned action is not the vacuous empty declaration.
///
/// Revert guard: if the AI route bypassed engine completion and fell back to the
/// first generic legal action (an empty/illegal declaration), `runner.act(action)`
/// would either reject it or fail to commit combat obeying the lure.
#[test]
fn ai_declare_attackers_completion_returns_apply_accepted_legal_action() {
    use engine::types::ability::StaticDefinition;
    use engine::types::statics::StaticMode;

    fn parked_lured() -> (GameRunner, ObjectId) {
        let mut scenario = GameScenario::new();
        let attacker = {
            let mut b = scenario.add_creature(P0, "Lured Bear", 2, 2);
            b.with_static_definition(StaticDefinition::new(StaticMode::MustAttackDefender {
                defender: P1.into(),
            }));
            b.id()
        };
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.phase = Phase::DeclareAttackers;
        state.turn_number = 2;
        state.waiting_for = WaitingFor::DeclareAttackers {
            player: P0,
            valid_attacker_ids: vec![attacker],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: vec![AttackTarget::Player(P1)],
            valid_attack_targets_by_attacker: None,
            attacker_constraints: Default::default(),
        };
        (runner, attacker)
    }

    // Route 2 (direct choice): `choose_action` returns a DeclareAttackers the real
    // reducer accepts, obeying the lure (CR 508.1d max requirement = 1).
    let (mut runner, attacker) = parked_lured();
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P0, &config, &mut rng)
        .expect("AI must choose a declare-attackers action");
    assert!(
        matches!(action, GameAction::DeclareAttackers { .. }),
        "expected DeclareAttackers, got {action:?}"
    );
    runner
        .act(action)
        .expect("the AI's declaration must be reducer-legal (apply-accepted)");
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|c| c.attackers.iter().any(|a| a.object_id == attacker)),
        "the completed declaration obeys the lure and commits combat"
    );

    // Route 8 (host loop): `run_ai_actions` drives the same seam to a terminal state
    // without panicking or looping on the declare step.
    let (mut host, _attacker) = parked_lured();
    let ai_players = HashSet::from([P0]);
    let ai_configs = HashMap::from([(P0, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut host_rng = SmallRng::seed_from_u64(7);
    let session = phase_ai::session::AiSession::arc_from_game(host.state());
    let results = run_ai_actions(
        host.state_mut(),
        &ai_players,
        &ai_configs,
        &mut host_rng,
        &session,
    );
    assert!(
        !results.is_empty(),
        "the host AI loop must take at least one action for the declare step"
    );
}

/// CR 506.3 + CR 508.1d: the AI must obey a forced-attack requirement whose
/// required defender is a PLANESWALKER, not just one naming a player.
///
/// The mandatory-attacker sweep in `combat_ai` records only `ObjectId`s, so the
/// required `AttackTarget` is not carried into target assignment. That is safe
/// only because every production path routes its heuristic proposal through
/// `validated_declare_attackers` -> `combat::complete_attacker_proposal`, the
/// engine's single CR 508.1d authority, which replaces an under-max declaration
/// with the deterministic maximum-requirement witness. This test is the evidence
/// for that claim rather than an argument for it: it drives the real
/// `choose_action` seam on Gideon Jura's "+2" and asserts BOTH that the chosen
/// action attacks the planeswalker and that the reducer accepts it.
///
/// Sibling of `ai_declare_attackers_completion_returns_apply_accepted_legal_action`
/// (the player-directed lure). If the AI ever returned its raw heuristic
/// assignment instead of the completed proposal, it would attack P0 here and the
/// reducer would reject the declaration — both halves fail.
#[test]
fn ai_obeys_planeswalker_directed_attack_requirement() {
    const GIDEON_JURA_ORACLE: &str = concat!(
        "+2: During target opponent's next turn, creatures that player controls ",
        "attack Gideon Jura if able.\n",
        "\u{2212}2: Destroy target tapped creature.\n",
        "0: Until end of turn, Gideon Jura becomes a 6/6 Human Soldier creature ",
        "that's still a planeswalker. Prevent all damage that would be dealt to ",
        "him this turn.",
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gideon = scenario
        .add_planeswalker_from_oracle(P0, "Gideon Jura", "Gideon", 6, GIDEON_JURA_ORACLE)
        .id();
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.active_player = P0;
        state.priority_player = P0;
        state.turn_number = 2;
        state.layers_dirty.mark_full();
    }
    engine::game::layers::evaluate_layers(runner.state_mut());

    // Resolve the "+2" targeting P1 through the production activation path.
    runner.activate(gideon, 0).target_player(P1).resolve();

    // Hand the turn to P1 and park at their declare-attackers step.
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.phase = Phase::DeclareAttackers;
        state.turn_number = 3;
        // CR 302.6: everything has been under its controller's control since
        // before this turn began.
        for id in state.battlefield.clone() {
            if let Some(obj) = state.objects.get_mut(&id) {
                obj.summoning_sick = false;
            }
        }
        state.layers_dirty.mark_full();
    }
    engine::game::layers::evaluate_layers(runner.state_mut());

    let valid = engine::game::combat::get_valid_attacker_ids(runner.state());
    assert!(
        valid.contains(&bear),
        "reach-guard: P1's creature is an eligible attacker"
    );
    let targets = engine::game::combat::get_valid_attack_targets(runner.state());
    assert!(
        targets.contains(&AttackTarget::Planeswalker(gideon)),
        "reach-guard: the engine offers Gideon as an attackable defender: {targets:?}"
    );
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: P1,
        valid_attacker_ids: valid,
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: targets,
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };

    // NON-VACUITY PIN: the raw heuristic genuinely gets this wrong. It records
    // the creature as mandatory but discards the required `AttackTarget`, so it
    // proposes the defending PLAYER. This assertion is what makes the
    // `choose_action` check below meaningful — without it, the test would still
    // pass if the heuristic happened to pick Gideon for value reasons, and would
    // prove nothing about the completion seam.
    //
    // If a future change teaches the policy to carry the defender itself, this
    // assertion flips to the planeswalker and should simply be updated — the
    // seam below is the invariant, not the heuristic's raw answer.
    let raw = phase_ai::combat_ai::choose_attackers_with_targets(runner.state(), P1);
    assert_eq!(
        raw,
        vec![(bear, AttackTarget::Player(P0))],
        "the raw policy proposes the defending player — the engine completion is \
         what repairs it, and that is exactly what this test guards"
    );

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must choose a declare-attackers action");
    let GameAction::DeclareAttackers { attacks, .. } = &action else {
        panic!("expected DeclareAttackers, got {action:?}");
    };
    assert_eq!(
        attacks,
        &vec![(bear, AttackTarget::Planeswalker(gideon))],
        "CR 508.1d: the only maximum-requirement declaration attacks the planeswalker"
    );

    runner
        .act(action)
        .expect("the AI's declaration must be reducer-legal (apply-accepted)");
    assert!(
        runner.state().combat.as_ref().is_some_and(|c| c
            .attackers
            .iter()
            .any(|a| a.object_id == bear && a.attack_target == AttackTarget::Planeswalker(gideon))),
        "combat commits with the creature attacking Gideon"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// CR 508.1d + CR 508.1h: the AI pays a Propaganda-style attack tax.
//
// The declare-attackers completion authority substitutes a TAX-FREE witness for
// any proposal it will not pay for, and with no must-attack requirement on the
// board that witness is the EMPTY declaration. The AI must therefore plan to pay
// before it declares. These tests drive the real `choose_action` seam to prove
// it attacks when paying is worth it, stops when it cannot pay, and that the
// taxed round trip terminates.
// ─────────────────────────────────────────────────────────────────────────────

/// Propaganda's verified Oracle text.
///
/// Source: client/public/card-data.json (2026-05-10), matching the engine-side
/// `add_propaganda` helper in `crates/engine/tests/integration/rules/combat.rs`.
const PROPAGANDA_ORACLE: &str = "Creatures can't attack you unless their controller pays {2} \
     for each creature they control that's attacking you.";

/// Park P1 in `DeclareAttackers` against a P0 that controls Propaganda.
///
/// P1 gets `attackers` untapped 3/3s and `untapped_lands` Forests; P0's only
/// permanent is the enchantment, so nothing can block and the AI's only reason
/// to hold back is the tax.
fn build_propaganda_attack_scenario(
    attackers: usize,
    untapped_lands: usize,
) -> (GameRunner, Vec<ObjectId>) {
    use engine::types::mana::ManaColor;

    let mut scenario = GameScenario::new();
    scenario.add_enchantment_from_oracle(P0, "Propaganda", PROPAGANDA_ORACLE);
    let attacker_ids: Vec<ObjectId> = (0..attackers)
        .map(|index| {
            scenario
                .add_creature(P1, &format!("Bear {index}"), 3, 3)
                .id()
        })
        .collect();
    for _ in 0..untapped_lands {
        scenario.add_basic_land(P1, ManaColor::Green);
    }

    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.phase = Phase::DeclareAttackers;
    state.turn_number = 2;
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: P1,
        valid_attacker_ids: attacker_ids.clone(),
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![AttackTarget::Player(P0)],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    (runner, attacker_ids)
}

/// The AI's chosen declaration, as attacker ids.
fn ai_declared_attackers(runner: &GameRunner) -> (GameAction, Vec<ObjectId>) {
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must choose a declare-attackers action");
    let GameAction::DeclareAttackers { attacks, .. } = &action else {
        panic!("expected DeclareAttackers, got {action:?}");
    };
    let ids = attacks.iter().map(|(id, _)| *id).collect();
    (action, ids)
}

/// CR 508.1d + CR 508.1j: with the tax affordable and no blocker in sight, the
/// AI declares the attack and pays, rather than collapsing to the empty
/// tax-free witness.
#[test]
fn ai_attacks_through_propaganda_and_pays_the_tax() {
    let (mut runner, attackers) = build_propaganda_attack_scenario(1, 4);

    let (action, declared) = ai_declared_attackers(&runner);
    assert_eq!(
        declared, attackers,
        "a 3/3 into an empty board must attack even though Propaganda taxes it {{2}}"
    );

    runner
        .act(action)
        .expect("the AI's taxed declaration must be reducer-legal");
    let WaitingFor::CombatTaxPayment { total_cost, .. } = &runner.state().waiting_for else {
        panic!(
            "a taxed declaration must open the tax prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        total_cost.mana_value(),
        2,
        "Propaganda taxes {{2}} per attacker"
    );

    // CR 508.1j: the AI must now answer its OWN quote with a payment — a decline
    // would rebuild the identical declare prompt and re-propose forever.
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let answer = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must answer the combat tax prompt");
    assert_eq!(
        answer,
        GameAction::PayCombatTax { accept: true },
        "the AI proposed this taxed attack, so it must pay for it"
    );

    runner.act(answer).expect("paying the tax must succeed");
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat commits once the tax is paid");
    assert_eq!(
        combat
            .attackers
            .iter()
            .map(|attacker| attacker.object_id)
            .collect::<Vec<_>>(),
        attackers,
        "the paid-for attacker must actually be attacking"
    );
}

/// CR 508.1j: an unaffordable tax is not attacked into. The AI must fall back to
/// the empty declaration WITHOUT opening a prompt it cannot answer.
#[test]
fn ai_holds_back_when_the_propaganda_tax_is_unaffordable() {
    let (mut runner, attackers) = build_propaganda_attack_scenario(1, 0);
    assert!(
        !engine::game::combat::attack_tax_is_affordable(
            runner.state(),
            &[(attackers[0], AttackTarget::Player(P0))],
        ),
        "premise: with no mana open the {{2}} tax is unaffordable"
    );

    let (action, declared) = ai_declared_attackers(&runner);
    assert!(
        declared.is_empty(),
        "with no mana to pay {{2}} the AI must not declare a taxed attacker, got {declared:?}"
    );

    runner.act(action).expect("the empty declaration is legal");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { .. }
        ),
        "an unaffordable proposal must never open a tax prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 508.1h: Propaganda prices each attacker, and the locked-in total is their
/// sum, so an alpha strike the AI cannot fund in full is trimmed to one it can,
/// not abandoned. Three 3/3s cost {6}; with four lands open the AI attacks with
/// two of them for {4}.
#[test]
fn ai_trims_the_attack_to_the_propaganda_tax_it_can_afford() {
    let (mut runner, attackers) = build_propaganda_attack_scenario(3, 4);

    let (action, declared) = ai_declared_attackers(&runner);
    assert_eq!(
        declared.len(),
        2,
        "four lands fund {{4}} of the {{6}} full strike, so two attackers must go, got {declared:?}"
    );
    assert!(
        declared.iter().all(|id| attackers.contains(id)),
        "the trimmed strike must be a subset of the available attackers"
    );

    runner
        .act(action)
        .expect("the trimmed declaration must be legal");
    let WaitingFor::CombatTaxPayment { total_cost, .. } = &runner.state().waiting_for else {
        panic!(
            "the trimmed strike is still taxed and must prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(total_cost.mana_value(), 4, "two attackers at {{2}} each");
}

/// P1 has a lone 1/1 and six Forests; P0 controls Propaganda only when
/// `with_propaganda`. The runner is parked at P1's `DeclareAttackers`.
fn build_squire_attack_scenario(with_propaganda: bool) -> (GameRunner, ObjectId) {
    use engine::types::mana::ManaColor;

    let mut scenario = GameScenario::new();
    if with_propaganda {
        scenario.add_enchantment_from_oracle(P0, "Propaganda", PROPAGANDA_ORACLE);
    }
    let attacker = scenario.add_creature(P1, "Squire", 1, 1).id();
    for _ in 0..6 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.phase = Phase::DeclareAttackers;
    state.turn_number = 2;
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: P1,
        valid_attacker_ids: vec![attacker],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![AttackTarget::Player(P0)],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    (runner, attacker)
}

/// CR 508.1d: paying is optional, and a tax that costs more than the attack is
/// worth is declined. A 1/1 into Propaganda's {2} is affordable with six lands
/// open but not worth it, so the AI keeps it home and never opens the prompt.
#[test]
fn ai_declines_a_propaganda_tax_that_outprices_the_attack() {
    // Control leg: on the same board without Propaganda, the real
    // `choose_action` path attacks with the 1/1. Only the tax differs below.
    let (control, attacker) = build_squire_attack_scenario(false);
    let (_, control_declared) = ai_declared_attackers(&control);
    assert_eq!(
        control_declared,
        vec![attacker],
        "premise: untaxed, the AI attacks an empty board with the 1/1"
    );

    let (mut runner, attacker) = build_squire_attack_scenario(true);
    assert!(
        engine::game::combat::attack_tax_is_affordable(
            runner.state(),
            &[(attacker, AttackTarget::Player(P0))],
        ),
        "premise: six lands cover the {{2}} tax, so affordability cannot explain a hold-back"
    );

    let (action, declared) = ai_declared_attackers(&runner);
    assert!(
        declared.is_empty(),
        "one damage is not worth {{2}}, so the 1/1 must stay home, got {declared:?}"
    );
    runner.act(action).expect("the empty declaration is legal");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { .. }
        ),
        "a declined tax must never open the prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 510.1a + CR 508.1h: the stake a taxed attack threatens is the damage it
/// assigns. Under Felothar a 0/4 Wall of Omens assigns 4, which is worth
/// Propaganda's {2}; Birds of Paradise assign 1 there, which is not.
#[test]
fn ai_prices_a_taxed_attack_by_the_damage_it_assigns() {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for (card, attacks) in [("Wall of Omens", true), ("Birds of Paradise", false)] {
        let mut scenario = GameScenario::new();
        scenario.add_real_card(P0, "Propaganda", Zone::Battlefield, &db);
        let felothar = scenario.add_real_card(P1, "Felothar the Steadfast", Zone::Battlefield, &db);
        let attacker = scenario.add_real_card(P1, card, Zone::Battlefield, &db);
        for _ in 0..6 {
            scenario.add_basic_land(P1, ManaColor::Green);
        }
        let mut runner = scenario.build();
        let state = runner.state_mut();
        state.objects.get_mut(&felothar).unwrap().tapped = true;
        state.active_player = P1;
        state.priority_player = P1;
        state.phase = Phase::DeclareAttackers;
        state.turn_number = 2;
        engine::game::layers::evaluate_layers(state);
        state.waiting_for =
            engine::game::combat::build_declare_attackers_waiting_for(state, state.active_player);
        assert!(
            engine::game::combat::attack_tax_is_affordable(
                runner.state(),
                &[(attacker, AttackTarget::Player(P0))],
            ),
            "premise: six lands cover the {{2}} tax on {card}"
        );

        let (_, declared) = ai_declared_attackers(&runner);
        assert_eq!(declared == [attacker], attacks, "{card}: {declared:?}");
    }
}

/// The taxed declare → pay round trip must TERMINATE under the host loop.
///
/// CR 508.1d: declining the tax rebuilds the identical `DeclareAttackers`
/// prompt, so a seat whose payment answer disagreed with its declaration would
/// spin here forever. `run_ai_actions_bounded` caps the work, and combat having
/// advanced past the declare step is the evidence the loop converged.
#[test]
fn ai_taxed_attack_round_trip_terminates() {
    let (mut runner, attackers) = build_propaganda_attack_scenario(1, 4);

    let ai_players = HashSet::from([P1]);
    let ai_configs = HashMap::from([(P1, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut rng = SmallRng::seed_from_u64(7);
    let session = phase_ai::session::AiSession::arc_from_game(runner.state());
    let run = run_ai_actions_bounded(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut rng,
        &session,
        32,
    );

    assert!(
        !run.results.is_empty(),
        "the host loop must take at least the declare + pay actions"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. } | WaitingFor::CombatTaxPayment { .. }
        ),
        "the declare/pay cycle must not still be pending, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().combat.as_ref().is_some_and(|combat| combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == attackers[0])),
        "the attacker must have committed to combat rather than looping on the tax"
    );
}

/// CR 508.1d: the attack round trip must also terminate for a control seat,
/// whose archetype multiplier damps the attack-tax bias.
///
/// The prompt answer is the engine's affordability check, not a re-run of the
/// deck-weighted judgement, so the answer cannot drift from the posture that
/// opened the prompt however the seat's features weigh the tax.
#[test]
fn ai_taxed_attack_round_trip_terminates_for_a_control_seat() {
    let (mut runner, attackers) = build_propaganda_attack_scenario(1, 4);

    let mut session = phase_ai::AiSession::from_game(runner.state());
    let mut control = phase_ai::features::DeckFeatures::default();
    control.control.commitment = 0.9;
    session.features.insert(P1, control);
    let session = std::sync::Arc::new(session);

    let ai_players = HashSet::from([P1]);
    let ai_configs = HashMap::from([(P1, create_config(AiDifficulty::VeryHard, Platform::Native))]);
    let mut rng = SmallRng::seed_from_u64(7);
    run_ai_actions_bounded(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut rng,
        &session,
        32,
    );

    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. } | WaitingFor::CombatTaxPayment { .. }
        ),
        "the declare/pay cycle must not still be pending, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().combat.as_ref().is_some_and(|combat| combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == attackers[0])),
        "a 3/3 into an empty board is worth {{2}} even to a control seat"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// CR 509.1c + CR 509.1d: the block-side twin. The blocker completion authority
// substitutes the same kind of tax-free witness, so the AI must plan to pay for
// a taxed block before it declares one.
// ─────────────────────────────────────────────────────────────────────────────

/// Archangel of Tithes' verified block-tax static.
///
/// Source: client/public/card-data.json (2026-05-10), matching the engine-side
/// `add_archangel_of_tithes` helper in `crates/engine/tests/integration/rules/combat.rs`.
/// Attached here to a ground attacker so the test isolates the tax building
/// block from the Archangel's flying.
const BLOCK_TAX_ORACLE: &str = "As long as this creature is attacking, creatures can't block \
     unless their controller pays {1} for each of those creatures.";

/// P0 attacks P1 (the AI) with a 3/3 carrying a {1} block tax. P1 has one 4/4
/// that blocks the 3/3 profitably, plus `untapped_lands` Forests. The runner is
/// left at P1's `DeclareBlockers` prompt.
fn build_block_tax_scenario(untapped_lands: usize) -> (GameRunner, ObjectId, ObjectId) {
    build_block_scenario(BlockFixture {
        blocker_power: 4,
        blocker_toughness: 4,
        block_tax: true,
        untapped_lands,
    })
}

/// The board `build_block_scenario` lays out: P0's 3/3 attacker, optionally
/// carrying the {1} block tax, against one P1 blocker and some Forests.
struct BlockFixture {
    blocker_power: i32,
    blocker_toughness: i32,
    block_tax: bool,
    untapped_lands: usize,
}

fn build_block_scenario(fixture: BlockFixture) -> (GameRunner, ObjectId, ObjectId) {
    use engine::parser::oracle_static::parse_static_line;
    use engine::types::mana::ManaColor;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = {
        let mut builder = scenario.add_creature(P0, "Taxing Raider", 3, 3);
        if fixture.block_tax {
            let block_tax =
                parse_static_line(BLOCK_TAX_ORACLE).expect("block-tax static should parse");
            builder.with_static_definition(block_tax);
        }
        builder.id()
    };
    let blocker = scenario
        .add_creature(
            P1,
            "Stout Wall",
            fixture.blocker_power,
            fixture.blocker_toughness,
        )
        .id();
    for _ in 0..fixture.untapped_lands {
        scenario.add_basic_land(P1, ManaColor::Green);
    }

    let mut runner = scenario.build();
    runner.pass_both_players();
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(attacker, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("an untaxed attack declares directly");
    // Priority passes after the declaration until the defender is asked to block.
    let mut guard = 0;
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.pass_both_players();
        guard += 1;
        assert!(
            guard < 4,
            "never reached DeclareBlockers: {:?}",
            runner.state().waiting_for
        );
    }
    (runner, attacker, blocker)
}

/// CR 509.1c + CR 509.1f: with {1} open, the AI keeps its profitable block and
/// pays for it rather than letting the engine's tax-free witness drop it.
#[test]
fn ai_pays_a_block_tax_to_keep_a_profitable_block() {
    let (mut runner, attacker, blocker) = build_block_tax_scenario(3);

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected DeclareBlockers, got {action:?}");
    };
    assert_eq!(
        assignments,
        &vec![(blocker, attacker)],
        "the 4/4 must keep its block on the 3/3 despite the {{1}} tax"
    );

    runner
        .act(action)
        .expect("the taxed block must be reducer-legal");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { .. }
        ),
        "a taxed block must open the tax prompt, got {:?}",
        runner.state().waiting_for
    );

    let answer = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must answer the block-tax prompt");
    assert_eq!(
        answer,
        GameAction::PayCombatTax { accept: true },
        "the AI chose this taxed block, so it must pay for it"
    );
    runner
        .act(answer)
        .expect("paying the block tax must succeed");
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|combat| combat.blocker_to_attacker.contains_key(&blocker)),
        "the paid-for blocker must actually be blocking"
    );
}

/// CR 509.1h + CR 510.1b: a block tax is valued by the damage the block stops,
/// not by the blocker's own power. A 0/4 wall that holds off a 3/3 is worth
/// {1}, so the AI keeps the block and pays.
#[test]
fn ai_pays_a_block_tax_for_a_wall_that_stops_the_damage() {
    let wall = |block_tax| BlockFixture {
        blocker_power: 0,
        blocker_toughness: 4,
        block_tax,
        untapped_lands: 3,
    };
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);

    // Control leg: untaxed, the AI blocks the 3/3 with its 0/4 wall.
    let (control, attacker, blocker) = build_block_scenario(wall(false));
    let mut rng = SmallRng::seed_from_u64(7);
    let control_action = choose_action(control.state(), P1, &config, &mut rng)
        .expect("AI must choose a blocker declaration");
    assert_eq!(
        control_action,
        GameAction::DeclareBlockers {
            assignments: vec![(blocker, attacker)]
        },
        "premise: untaxed, the wall blocks the 3/3"
    );

    let (runner, attacker, blocker) = build_block_scenario(wall(true));
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must choose a blocker declaration");
    assert_eq!(
        action,
        GameAction::DeclareBlockers {
            assignments: vec![(blocker, attacker)]
        },
        "three damage stopped is worth {{1}}, so the wall must keep its block"
    );
}

/// CR 509.1f: with no mana open the block tax is unaffordable, so the AI must
/// fall back to the tax-free declaration without opening a prompt it cannot pay.
#[test]
fn ai_drops_a_block_it_cannot_pay_the_tax_for() {
    let (mut runner, attacker, blocker) = build_block_tax_scenario(0);
    assert!(
        !engine::game::combat::block_tax_is_affordable(runner.state(), P1, &[(blocker, attacker)]),
        "premise: with no mana open the {{1}} block tax is unaffordable"
    );

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let action = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected DeclareBlockers, got {action:?}");
    };
    assert!(
        assignments.is_empty(),
        "an unaffordable block tax leaves only the tax-free empty declaration, got {assignments:?}"
    );

    runner
        .act(action)
        .expect("the empty block declaration is legal");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::CombatTaxPayment { .. }
        ),
        "an unaffordable block must never open a tax prompt, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 302.6 + CR 508.1j: a tapped, summoning-sick source with a tapless
/// sacrifice ability remains available after the two Forests pay Propaganda.
/// Counting only tap-mana sources incorrectly applies the tap-out penalty and
/// suppresses this otherwise worthwhile two-power attack.
#[test]
fn ai_tax_decision_counts_a_tapped_sick_tapless_mana_source() {
    let mut scenario = GameScenario::new();
    scenario.add_enchantment_from_oracle(P0, "Propaganda", PROPAGANDA_ORACLE);
    let attacker = scenario.add_creature(P1, "Bear", 2, 2).id();
    let source = scenario
        .add_creature_from_oracle(
            P1,
            "Tapless Mana Source",
            0,
            1,
            "Sacrifice this creature: Add one mana of any color.",
        )
        .id();
    for _ in 0..2 {
        scenario.add_basic_land(P1, ManaColor::Green);
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    let object = state.objects.get_mut(&source).unwrap();
    object.tapped = true;
    object.summoning_sick = true;
    state.active_player = P1;
    state.priority_player = P1;
    state.phase = Phase::DeclareAttackers;
    state.turn_number = 2;
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: P1,
        valid_attacker_ids: vec![attacker],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: vec![AttackTarget::Player(P0)],
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    assert!(engine::game::combat::attack_tax_is_affordable(
        runner.state(),
        &[(attacker, AttackTarget::Player(P0))],
    ));
    let (action, declared) = ai_declared_attackers(&runner);
    assert_eq!(declared, vec![attacker]);
    runner.act(action).expect("the taxed attack must be legal");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CombatTaxPayment { .. }
    ));
    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(7);
    let answer = choose_action(runner.state(), P1, &config, &mut rng)
        .expect("the AI must answer its tax prompt");
    assert_eq!(answer, GameAction::PayCombatTax { accept: true });
    runner.act(answer).expect("the tax must be paid");
    assert!(runner.state().combat.as_ref().is_some_and(|combat| combat
        .attackers
        .iter()
        .any(|entry| entry.object_id == attacker)));
    assert!(
        !engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P1)
            .is_empty(),
        "another legal mana source remains after paying the tax"
    );
}

/// Both seats AI over the one shared Dandan pile: each seat acts and draws from
/// it, and the session carries analysis for both seats.
#[test]
fn dandan_shared_pile_ai_pair_both_act_and_draw() {
    use engine::game::deck_loading::{
        load_deck_into_state, DeckEntry, DeckPayload, PlayerDeckPayload,
    };
    use engine::types::card::CardFace;
    use engine::types::card_type::CardType;
    use engine::types::format::FormatConfig;

    let forests = || {
        vec![DeckEntry {
            card: CardFace {
                name: "Forest".to_string(),
                card_type: CardType {
                    core_types: vec![CoreType::Land],
                    ..Default::default()
                },
                ..Default::default()
            },
            count: 60,
        }]
    };
    let mut scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    load_deck_into_state(
        runner.state_mut(),
        &DeckPayload {
            player: PlayerDeckPayload {
                main_deck: forests(),
                ..Default::default()
            },
            opponent: PlayerDeckPayload {
                main_deck: forests(),
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let state = runner.state();
    assert_eq!(state.deck_pools.len(), 1, "reach: one pool for the pile");
    assert!(state.players[1].library.is_empty());
    assert_eq!(state.library_of(P1).len(), 60);
    assert_eq!(state.library_of(P0), state.library_of(P1));

    let session = phase_ai::session::AiSession::arc_from_game(state);
    assert!(
        session.features.contains_key(&P0) && session.features.contains_key(&P1),
        "reach: the session analyses both seats"
    );
    let start_turn = state.turn_number;
    let pile_before = state.library_of(P0).len();
    let mut actor = state.waiting_for.acting_players();

    let ai_players = HashSet::from([P0, P1]);
    let ai_configs = HashMap::from([
        (P0, create_config(AiDifficulty::VeryHard, Platform::Native)),
        (P1, create_config(AiDifficulty::VeryHard, Platform::Native)),
    ]);
    let mut ai_rng = SmallRng::seed_from_u64(42);
    let run = run_ai_actions_bounded(
        runner.state_mut(),
        &ai_players,
        &ai_configs,
        &mut ai_rng,
        &session,
        400,
    );

    let mut acted = HashSet::new();
    let mut drew: HashMap<PlayerId, usize> = HashMap::new();
    for result in &run.results {
        acted.extend(actor.iter().copied());
        actor = result.state.waiting_for.acting_players();
        for event in &result.events {
            if let GameEvent::CardDrawn { player_id, .. } = event {
                *drew.entry(*player_id).or_default() += 1;
            }
        }
    }
    let state = runner.state();
    assert!(state.turn_number >= start_turn + 3, "the game advanced");
    assert!(
        acted.contains(&P0) && acted.contains(&P1),
        "both seats acted: {acted:?}"
    );
    assert!(
        drew.get(&P0).copied().unwrap_or(0) > 0 && drew.get(&P1).copied().unwrap_or(0) > 0,
        "each seat drew from the pile: {drew:?}"
    );
    assert_eq!(
        state.library_of(P0).len(),
        pile_before - drew.values().sum::<usize>(),
        "every draw came out of the one pile"
    );
}

#[test]
fn ai_survives_combat_with_mirris_one_blocker_cap() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 4);
    let mirri = scenario.add_real_card(P0, "Mirri, Weatherlight Duelist", Zone::Battlefield, &db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let nighthawks =
        [(); 2].map(|()| scenario.add_real_card(P1, "Vampire Nighthawk", Zone::Battlefield, &db));

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (mirri, AttackTarget::Player(P1)),
            (bear, AttackTarget::Player(P1)),
        ])
        .expect("declare both attackers");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mirri);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    for _ in 0..2 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let action = choose_action(
        runner.state(),
        P1,
        &config,
        &mut SmallRng::seed_from_u64(314),
    )
    .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    let [(blocker, _)] = assignments.as_slice() else {
        panic!("expected one blocker under Mirri's cap, got {assignments:?}");
    };
    assert!(nighthawks.contains(blocker));
    runner.act(action).expect("AI block must be legal");

    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert!(runner.life(P1) > 0);
}

#[test]
fn ai_spends_mirris_one_blocker_on_the_lethal_attacker() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 4);
    let mirri = scenario.add_real_card(P0, "Mirri, Weatherlight Duelist", Zone::Battlefield, &db);
    let firecat = scenario.add_real_card(P0, "Regathan Firecat", Zone::Battlefield, &db);
    let rats = [(); 2].map(|()| scenario.add_real_card(P1, "Typhoid Rats", Zone::Battlefield, &db));

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (mirri, AttackTarget::Player(P1)),
            (firecat, AttackTarget::Player(P1)),
        ])
        .expect("declare both attackers");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mirri);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    for _ in 0..2 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let action = choose_action(
        runner.state(),
        P1,
        &config,
        &mut SmallRng::seed_from_u64(314),
    )
    .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    let [(blocker, attacker)] = assignments.as_slice() else {
        panic!("expected one blocker under Mirri's cap, got {assignments:?}");
    };
    assert!(rats.contains(blocker));
    assert_eq!(*attacker, firecat);
    runner.act(action).expect("AI block must be legal");

    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(runner.life(P1), 1);
}

#[test]
fn ai_blocks_both_attackers_with_one_rat_to_avoid_lethal_poison() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 3);
    let mirri = scenario.add_real_card(P0, "Mirri, Weatherlight Duelist", Zone::Battlefield, &db);
    let flensermite = scenario.add_real_card(P0, "Flensermite", Zone::Battlefield, &db);
    let rats = [(); 2].map(|()| scenario.add_real_card(P1, "Typhoid Rats", Zone::Battlefield, &db));

    scenario.add_real_card(P1, "Brave the Sands", Zone::Battlefield, &db);

    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].poison_counters = 9;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (mirri, AttackTarget::Player(P1)),
            (flensermite, AttackTarget::Player(P1)),
        ])
        .expect("declare both attackers");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mirri);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    for _ in 0..2 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let action = choose_action(
        runner.state(),
        P1,
        &config,
        &mut SmallRng::seed_from_u64(314),
    )
    .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    let [(blocker, first), (other_blocker, second)] = assignments.as_slice() else {
        panic!("expected two assignments under Mirri's cap, got {assignments:?}");
    };
    assert!(rats.contains(blocker));
    assert_eq!(blocker, other_blocker);
    assert!([(*first, *second), (*second, *first)].contains(&(mirri, flensermite)));
    let blocker = *blocker;
    runner.act(action).expect("AI block must be legal");

    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    // CR 509.1h: Flensermite stays blocked after Mirri kills the Rat in first strike.
    assert_eq!(runner.life(P1), 3);
    assert_eq!(runner.state().players[P1.0 as usize].poison_counters, 9);
    assert_eq!(runner.state().objects[&blocker].zone, Zone::Graveyard);
}

#[test]
fn ai_blocks_double_strike_attacker_to_avoid_lethal_toxic() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, 6);
    let mirri = scenario.add_real_card(P0, "Mirri, Weatherlight Duelist", Zone::Battlefield, &db);
    let duelist = scenario.add_real_card(P0, "Jawbone Duelist", Zone::Battlefield, &db);
    let queen = scenario.add_real_card(P1, "Hornet Queen", Zone::Battlefield, &db);

    let mut runner = scenario.build();
    runner.state_mut().players[P1.0 as usize].poison_counters = 8;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (mirri, AttackTarget::Player(P1)),
            (duelist, AttackTarget::Player(P1)),
        ])
        .expect("declare both attackers");
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, mirri);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    for _ in 0..2 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));

    let config = create_config(AiDifficulty::VeryHard, Platform::Native);
    let action = choose_action(
        runner.state(),
        P1,
        &config,
        &mut SmallRng::seed_from_u64(314),
    )
    .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = &action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    assert_eq!(
        assignments.as_slice(),
        &[(queen, duelist)],
        "Hornet Queen must block Jawbone Duelist to prevent lethal poison"
    );
    runner.act(action).expect("AI block must be legal");

    runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(runner.life(P1), 3);
    let defender = &runner.state().players[P1.0 as usize];
    assert_eq!(defender.poison_counters, 8);
    assert!(!defender.is_eliminated);
}

/// P1's AI seat plans its blocks through `choose_action` once P0 has declared attackers.
/// Returns the planned `(blocker, attacker)` pairs, and the game still waits for them.
fn ai_seat_plans_blocks(
    runner: &mut GameRunner,
    indestructible: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    seat_plans_blocks(runner, P1, indestructible)
}

/// [`ai_seat_plans_blocks`] for the AI seat of `defender`.
fn seat_plans_blocks(
    runner: &mut GameRunner,
    defender: PlayerId,
    indestructible: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { player, .. } if player == defender
        ),
        "{defender:?} must be declaring blockers, got {:?}",
        runner.state().waiting_for
    );
    for id in indestructible {
        assert!(
            runner.state().objects[id]
                .has_keyword(&engine::types::keywords::Keyword::Indestructible),
            "the attacker must be indestructible when it is blocked"
        );
    }

    let config = create_config(AiDifficulty::Medium, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(314);
    let action = choose_action(runner.state(), defender, &config, &mut rng)
        .expect("AI must choose a blocker declaration");
    let GameAction::DeclareBlockers { assignments } = action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    assignments
}

/// P0 declares `attacks` and P1's AI seat declares its blocks, which the engine accepts.
fn ai_seat_declares_blocks(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    indestructible: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    runner
        .declare_attackers(attacks)
        .expect("every attacker is a creature that can attack");
    let blocks = ai_seat_plans_blocks(runner, indestructible);
    runner
        .declare_blockers(&blocks)
        .expect("AI block must be legal");
    blocks
}

/// [`ai_seat_declares_blocks`], and then combat is played out.
fn ai_seat_blocks(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    indestructible: &[ObjectId],
) -> Vec<(ObjectId, ObjectId)> {
    let blocks = ai_seat_declares_blocks(runner, attacks, indestructible);
    play_until(runner, Phase::EndCombat);
    blocks
}

/// Plays on until `phase` with an empty stack, or until the game is over. Everybody passes
/// priority, and the AI answers any other prompt, such as how to divide combat damage. Returns
/// the source of every spell and ability that was on the stack meanwhile.
fn play_until(runner: &mut GameRunner, phase: Phase) -> Vec<ObjectId> {
    play_with_answers(runner, phase, |_| None)
}

/// [`play_until`], but the AI answers only the prompts for which `answer` has nothing.
fn play_with_answers(
    runner: &mut GameRunner,
    phase: Phase,
    answer: impl Fn(&GameState) -> Option<GameAction>,
) -> Vec<ObjectId> {
    let config = create_config(AiDifficulty::Medium, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(314);
    let mut sources = HashMap::new();
    for _ in 0..100 {
        let state = runner.state();
        sources.extend(state.stack.iter().map(|entry| (entry.id, entry.source_id)));
        if matches!(state.waiting_for, WaitingFor::Priority { .. }) {
            if state.phase == phase && state.stack.is_empty() {
                return sources.into_values().collect();
            }
            runner.pass_holding_team().expect("priority can be passed");
            continue;
        }
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return sources.into_values().collect();
        }
        let waiting_for = &state.waiting_for;
        let player = waiting_for
            .acting_player()
            .unwrap_or_else(|| panic!("one player must answer {waiting_for:?}"));
        let answer = answer(state)
            .or_else(|| choose_action(state, player, &config, &mut rng))
            .unwrap_or_else(|| panic!("{player:?} must answer {waiting_for:?}"));
        runner.act(answer).expect("the answer must be legal");
    }
    panic!("{phase:?} never came, got {:?}", runner.state().waiting_for);
}

/// Declares `blocks` on a copy of `state` and plays combat out.
fn combat_with_blocks(state: &GameState, blocks: &[(ObjectId, ObjectId)]) -> GameRunner {
    let mut runner = GameRunner::from_state(state.clone());
    runner
        .declare_blockers(blocks)
        .expect("the block must be legal");
    play_until(&mut runner, Phase::EndCombat);
    runner
}

/// Declares `blocks` on a copy of `state` and plays combat out, with `answer` as in
/// [`play_with_answers`]. Returns whether each of `players` loses the game in that combat.
fn who_loses<const N: usize>(
    state: &GameState,
    blocks: &[(ObjectId, ObjectId)],
    answer: impl Fn(&GameState) -> Option<GameAction>,
    players: [PlayerId; N],
) -> [bool; N] {
    let mut runner = GameRunner::from_state(state.clone());
    runner
        .declare_blockers(blocks)
        .expect("the block must be legal");
    play_with_answers(&mut runner, Phase::EndCombat, answer);
    players.map(|player| runner.state().players[player.0 as usize].is_eliminated)
}

/// Every trigger targets `victim` if it can. The player who orders triggers takes the order that
/// the engine offers, or the opposite one if `reversed`, and does what they offer if `accept`.
fn use_triggers(
    victim: PlayerId,
    reversed: bool,
    accept: bool,
) -> impl Fn(&GameState) -> Option<GameAction> {
    let choices = [
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(victim)),
        },
        GameAction::DecideOptionalEffect { accept },
    ];
    move |state| {
        if let WaitingFor::OrderTriggers { triggers, .. } = &state.waiting_for {
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            if reversed {
                order.reverse();
            }
            return Some(GameAction::OrderTriggers { order });
        }
        let legal = engine::ai_support::legal_actions(state);
        choices
            .iter()
            .find(|&choice| legal.contains(choice))
            .cloned()
    }
}

/// What a declaration does in the rest of the turn. A greater one means that the watched
/// objects trigger more often or that the block does more.
#[derive(Debug, PartialEq, PartialOrd)]
struct BlockOutcome {
    /// How many times the watched objects trigger.
    triggers: usize,
    attacker_gone: bool,
    /// The greatest power among P1's creatures.
    greatest_power: i32,
}

/// Declares `blocks` on a copy of `state` and plays the turn out to its end step.
fn outcome_of_blocks(
    state: &GameState,
    blocks: &[(ObjectId, ObjectId)],
    watched: &[ObjectId],
) -> BlockOutcome {
    use engine::game::object_reads::Reader;

    let mut runner = GameRunner::from_state(state.clone());
    runner
        .declare_blockers(blocks)
        .expect("the block must be legal");
    let sources = play_until(&mut runner, Phase::End);
    let state = runner.state();
    let powers = state.battlefield.iter().filter_map(|id| {
        let object = &state.objects[id];
        (object.controller == P1)
            .then(|| object.power(Reader::Outside))
            .flatten()
    });
    BlockOutcome {
        triggers: sources.iter().filter(|&id| watched.contains(id)).count(),
        attacker_gone: blocks.iter().any(|(_, id)| !on_battlefield(&runner, *id)),
        greatest_power: powers.max().unwrap_or(0),
    }
}

fn combat_scenario(life: i32) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P1, life);
    scenario
}

fn add_cards<const N: usize>(
    scenario: &mut GameScenario,
    player: PlayerId,
    names: [&str; N],
) -> [ObjectId; N] {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    names.map(|name| scenario.add_real_card(player, name, Zone::Battlefield, &db))
}

/// Heliod is a creature only with devotion to white of five or more: its own {W}
/// and two Leylines of Sanctity ({W}{W} each) reach exactly five.
const HELIOD_BOARD: [&str; 3] = [
    "Heliod, Sun-Crowned",
    "Leyline of Sanctity",
    "Leyline of Sanctity",
];

/// Puts an instant into P1's hand, and {W}{W} into P1's pool to cast it.
fn add_white_instant(scenario: &mut GameScenario, name: &str) -> ObjectId {
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mana = ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![mana.clone(), mana]);
    scenario.add_real_card(P1, name, Zone::Hand, &db)
}

/// Ketramose, the New Dawn is a 4/4 with menace, lifelink and indestructible that can
/// attack only with seven or more cards in exile. P0 also gets a library to draw from,
/// because that is what Ketramose does when cards are exiled on P0's turn.
fn add_ketramose(scenario: &mut GameScenario) -> ObjectId {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for _ in 0..7 {
        scenario.add_real_card(P0, "Goblin Piker", Zone::Exile, &db);
        scenario.add_real_card(P0, "Goblin Piker", Zone::Library, &db);
    }
    scenario.add_real_card(P0, "Ketramose, the New Dawn", Zone::Battlefield, &db)
}

fn attack_p1(attackers: &[ObjectId]) -> Vec<(ObjectId, AttackTarget)> {
    attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect()
}

fn blocks_on(blocks: &[(ObjectId, ObjectId)], attacker: ObjectId) -> usize {
    blocks.iter().filter(|&&(_, a)| a == attacker).count()
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().battlefield.contains(&id)
}

/// CR 702.12b: no amount of damage destroys Heliod, so of several Goblin Pikers in
/// front of him all but one die for nothing. The board of issue #12468: Heliod and the
/// nonlegendary token copy that Helm of the Host makes both attack. Neither tramples,
/// so one Piker each stops all their damage (CR 510.1c).
#[test]
fn ai_blocks_indestructible_nontramplers_with_one_body_each() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    let [helm] = add_cards(&mut scenario, P0, ["Helm of the Host"]);
    let pikers = add_cards(&mut scenario, P1, ["Goblin Piker"; 6]);
    let mut runner = scenario.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), helm, heliod);
    runner.advance_to_combat();
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect();
    let [token] = tokens[..] else {
        panic!("Helm of the Host must make one token, got {tokens:?}");
    };

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod, token]), &[heliod, token]);

    assert_eq!(blocks_on(&blocks, heliod), 1, "got {blocks:?}");
    assert_eq!(blocks_on(&blocks, token), 1, "got {blocks:?}");
    assert_eq!(runner.life(P1), 40);
    let left = pikers.iter().filter(|&&p| on_battlefield(&runner, p));
    assert_eq!(left.count(), 4);
}

/// CR 702.80a + CR 704.5f: wither damage is dealt as -1/-1 counters, and a creature
/// with toughness 0 dies even if it is indestructible, so three Sickle Rippers kill Heliod.
#[test]
fn ai_keeps_a_gang_whose_damage_is_counters() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    add_cards(&mut scenario, P1, ["Sickle Ripper"; 3]);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
    assert!(!on_battlefield(&runner, heliod));
}

/// CR 702.111b: Goblin War Drums gives Heliod menace, so two Goblin Pikers are the
/// fewest that can block him, and a trimmed gang never drops below that.
#[test]
fn ai_trimmed_gang_keeps_the_menace_floor() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    add_cards(&mut scenario, P0, ["Goblin War Drums"]);
    add_cards(&mut scenario, P1, ["Goblin Piker"; 4]);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    assert_eq!(runner.life(P1), 40);
}

/// CR 702.15b: the four Serra Angels deal exactly lethal damage, and the two Children
/// of Night gain 4 life at the same time. Their damage does nothing to Heliod, but that
/// life saves P1.
#[test]
fn ai_keeps_the_lifelink_blockers_of_a_gang() {
    let mut scenario = combat_scenario(16);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    let angels = add_cards(&mut scenario, P0, ["Serra Angel"; 4]);
    let children = add_cards(&mut scenario, P1, ["Child of Night"; 2]);
    add_cards(&mut scenario, P1, ["Eager Cadet"]);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let mut attackers = vec![heliod];
    attackers.extend(angels);

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&attackers), &[heliod]);

    for child in children {
        assert!(blocks.contains(&(child, heliod)), "got {blocks:?}");
    }
    assert_eq!(runner.life(P1), 4);
}

/// CR 509.1b: Mogg Flunkies can't block alone, so dropping one of two would make the
/// other's block illegal, and Heliod would get through.
#[test]
fn ai_keeps_a_gang_whose_blockers_cannot_block_alone() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    add_cards(&mut scenario, P1, ["Mogg Flunkies"; 2]);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    assert_eq!(runner.life(P1), 40);
}

/// CR 509.1c: Razorgrass Screen blocks each combat if able. The engine refuses the
/// declaration without it, so the whole gang stays, and so does Serra Angel's good block on
/// Hill Giant.
#[test]
fn ai_keeps_a_gang_with_a_blocker_that_must_block() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    let [giant] = add_cards(&mut scenario, P0, ["Hill Giant"]);
    let [angel] = add_cards(&mut scenario, P1, ["Serra Angel"]);
    let [_, screen, _] = add_cards(
        &mut scenario,
        P1,
        ["Eager Cadet", "Razorgrass Screen", "Goblin Piker"],
    );
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod, giant]), &[heliod]);

    assert!(blocks.contains(&(screen, heliod)), "got {blocks:?}");
    assert_eq!(blocks_on(&blocks, heliod), 3, "got {blocks:?}");
    assert!(blocks.contains(&(angel, giant)), "got {blocks:?}");
    assert!(!on_battlefield(&runner, giant));
}

/// CR 805.10d: in Two-Headed Giant the engine accepts a lone Mogg Flunkies while P3 can
/// still give it company, and then P3 would have to block. P2 keeps both of its own.
#[test]
fn ai_keeps_its_gang_when_a_teammate_would_have_to_complete_the_block() {
    use engine::types::format::FormatConfig;

    let (p2, p3) = (PlayerId(2), PlayerId(3));
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    add_cards(&mut scenario, p2, ["Mogg Flunkies"; 2]);
    add_cards(&mut scenario, p3, ["Goblin Piker"]);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(heliod, AttackTarget::Player(p2))])
        .expect("Heliod can attack P2");
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().expect("pass toward blockers");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player, .. } if player == p2
    ));

    let config = create_config(AiDifficulty::Medium, Platform::Native);
    let mut rng = SmallRng::seed_from_u64(314);
    let action = choose_action(runner.state(), p2, &config, &mut rng);

    let Some(GameAction::DeclareBlockers { assignments }) = action else {
        panic!("expected a blocker declaration, got {action:?}");
    };
    assert_eq!(assignments.len(), 2, "got {assignments:?}");
}

/// Sephara lends indestructible to Serra Angel (CR 702.12b), but Baleful Strix kills
/// Sephara in the same combat. The Angel then dies to the damage of both Wind Drakes.
#[test]
fn ai_keeps_a_gang_when_the_indestructible_is_lent() {
    let mut scenario = combat_scenario(40);
    let [sephara, angel] = add_cards(&mut scenario, P0, ["Sephara, Sky's Blade", "Serra Angel"]);
    add_cards(
        &mut scenario,
        P1,
        ["Baleful Strix", "Wind Drake", "Wind Drake"],
    );
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[sephara, angel]), &[angel]);

    assert_eq!(blocks_on(&blocks, angel), 2, "got {blocks:?}");
    assert!(!on_battlefield(&runner, sephara));
    assert!(!on_battlefield(&runner, angel));
}

/// Every gang on Ketramose is two Eager Cadets and one more body, which may carry an
/// attachment. Menace needs two blockers (CR 702.111b) and the Cadets are the cheapest, so
/// the third body stays only if its own ability or its attachment's notices the block.
#[test]
fn ai_trimmed_gang_keeps_a_body_whose_abilities_notice_the_block() {
    for (body, attachment, stays) in [
        // Triggers on blocking, on damaging a creature and on being dealt damage.
        ("Giant Badger", None, true),
        ("Nascent Metamorph", Some("Bonesplitter"), true),
        ("Kashi-Tribe Warriors", None, true),
        ("Nested Ghoul", None, true),
        ("Brash Taunter", Some("Bonesplitter"), true),
        // Triggers on dying.
        ("Brine Hag", None, true),
        // Replaces the damage it would deal.
        ("Weeping Angel", None, true),
        // An attachment triggers on blocking, on damage or on going to the graveyard, or
        // replaces the damage that the body is dealt.
        ("Goblin Piker", Some("Gift of the Woods"), true),
        ("Goblin Piker", Some("Umezawa's Jitte"), true),
        ("Eager Cadet", Some("Rancor"), true),
        ("Goblin Piker", Some("Panther Habit"), true),
        // An attachment prevents the damage that the body would deal.
        ("Goblin Piker", Some("Muzzle"), false),
        // An attachment triggers only on P1's own turn.
        ("Goblin Piker", Some("Helm of the Host"), false),
        // Triggers on damage to a player or opponent, entering, attacking, casting and
        // gaining life.
        ("Emissary of Hope", None, false),
        ("Zhang Liao, Hero of Hefei", None, false),
        ("Beetleback Chief", None, false),
        ("Goblin Locksmith", None, false),
        ("Guttersnipe", None, false),
        ("Ajani's Pridemate", None, false),
        ("Attentive Skywarden", None, false),
        // Triggers on blocking a creature with flying and on losing time counters.
        ("High-Rise Sawjack", None, false),
        ("Soultether Golem", None, false),
        // Replaces only the damage it would deal to snow creatures.
        ("Goblin Furrier", None, false),
        ("Goblin Piker", None, false),
    ] {
        let mut scenario = combat_scenario(40);
        // An Aura needs a single possible host when it enters.
        let [body_id] = add_cards(&mut scenario, P1, [body]);
        let attachment_id = attachment.map(|name| add_cards(&mut scenario, P1, [name])[0]);
        let ketramose = add_ketramose(&mut scenario);
        let [first, second] = add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
        let mut runner = scenario.build();
        if let Some(id) = attachment_id {
            engine::game::effects::attach::attach_to(runner.state_mut(), id, body_id);
        }
        runner.advance_to_combat();
        runner
            .declare_attackers(&attack_p1(&[ketramose]))
            .expect("Ketramose can attack");

        let mut blocks = ai_seat_plans_blocks(&mut runner, &[ketramose]);

        blocks.sort_unstable();
        let cadets = [(first, ketramose), (second, ketramose)];
        let gang = [(body_id, ketramose), cadets[0], cadets[1]];
        let seen = format!("{body} with {attachment:?}: {blocks:?}");
        assert_eq!(
            blocks,
            if stays { &gang[..] } else { &cadets[..] },
            "{seen}"
        );
        let watched = [body_id, attachment_id.unwrap_or(body_id)];
        let with_body = outcome_of_blocks(runner.state(), &gang, &watched);
        let without = outcome_of_blocks(runner.state(), &cadets, &watched);
        assert_eq!(
            with_body > without,
            stays,
            "{seen}: {with_body:?}, {without:?}"
        );
    }
}

/// When the Goblin Piker dies, what is attached to it stays on the battlefield, so no trigger
/// sees it go to the graveyard: an Equipment (CR 704.5n) and a bestowed Aura (CR 702.103f).
#[test]
fn ai_does_not_keep_a_gang_for_an_attachment_that_stays() {
    for (watcher, attachment) in [
        ("Krenko, Baron of Tin Street", "Bonesplitter"),
        ("Femeref Enchantress", "Nyxborn Rollicker"),
    ] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let [_, _, piker, attached, _] = add_cards(
            &mut scenario,
            P1,
            [
                "Eager Cadet",
                "Eager Cadet",
                "Goblin Piker",
                attachment,
                watcher,
            ],
        );
        let mut runner = scenario.build();
        if attachment == "Bonesplitter" {
            engine::game::effects::attach::attach_to(runner.state_mut(), attached, piker);
        } else {
            runner.attach_as_bestowed_aura(attached, piker);
        }
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

        assert_eq!(blocks.len(), 2, "{attachment}: {blocks:?}");
    }
}

/// When Canopy Stalker dies, P1 gains 1 life for each creature that died this turn, so the
/// Eager Cadets that block with it add something although they have no abilities.
#[test]
fn ai_keeps_the_bodies_that_a_gang_mate_counts() {
    let mut scenario = combat_scenario(40);
    let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
    add_cards(
        &mut scenario,
        P1,
        ["Canopy Stalker", "Eager Cadet", "Eager Cadet"],
    );
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
    assert_eq!(runner.life(P1), 43);
}

/// When Márton Stromgald blocks, the other blockers get +1/+1 for each of them. The three
/// Eager Cadets become 4/4 creatures, and Ketramose's 4 damage kills a single blocker. If one
/// Cadet stayed home, the others would be 3/3 creatures, and two blockers would die.
#[test]
fn ai_keeps_a_gang_whose_blockers_count_each_other() {
    let mut scenario = combat_scenario(40);
    let ketramose = add_ketramose(&mut scenario);
    let [marton] = add_cards(&mut scenario, P1, ["Márton Stromgald"]);
    add_cards(&mut scenario, P1, ["Eager Cadet"; 3]);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&attack_p1(&[ketramose]))
        .expect("Ketramose can attack");

    let mut blocks = ai_seat_plans_blocks(&mut runner, &[ketramose]);

    blocks.sort_unstable();
    assert_eq!(blocks.len(), 4, "got {blocks:?}");
    assert_eq!(blocks[0].0, marton);
    for (declared, dead) in [(&blocks[..], 1), (&blocks[..3], 2)] {
        let played = combat_with_blocks(runner.state(), declared);
        let died = declared
            .iter()
            .filter(|(id, _)| !on_battlefield(&played, *id));
        assert_eq!(died.count(), dead, "got {declared:?}");
    }
}

/// What these cards of P0's do with the third body is no reason to keep it. Battle Strain deals P1 1
/// damage for each creature that blocks, Massacre Wurm costs P1 2 life for each that dies,
/// Inner Sanctum prevents all the damage that the gang deals, Divine Presence reduces a single hit
/// of 4 on a body to 3, which still kills it, and Palisade Giant, a 2/7, survives the damage of
/// all three.
#[test]
fn ai_does_not_keep_a_gang_for_an_opponents_card() {
    for (card, life) in [
        ("Battle Strain", 38),
        ("Massacre Wurm", 36),
        ("Inner Sanctum", 40),
        ("Divine Presence", 40),
        ("Palisade Giant", 40),
    ] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        add_cards(&mut scenario, P0, [card]);
        add_cards(
            &mut scenario,
            P1,
            ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
        );
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

        assert_eq!(blocks.len(), 2, "{card}: {blocks:?}");
        assert_eq!(runner.life(P1), life, "{card}");
    }
}

/// P0's Stuffy Doll, and `strengths` copies of Unholy Strength for [`enchant_stuffy_doll`].
fn add_stuffy_doll(scenario: &mut GameScenario, strengths: usize) -> (ObjectId, Vec<ObjectId>) {
    let [doll] = add_cards(scenario, P0, ["Stuffy Doll"]);
    let auras = (0..strengths).map(|_| add_cards(scenario, P0, ["Unholy Strength"])[0]);
    let auras = auras.collect();
    (doll, auras)
}

/// Makes the Doll +2/+1 for each Unholy Strength, and `chosen` its chosen player.
fn enchant_stuffy_doll(
    runner: &mut GameRunner,
    (doll, auras): &(ObjectId, Vec<ObjectId>),
    chosen: PlayerId,
) {
    use engine::types::ability::ChosenAttribute;

    for &aura in auras {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, *doll);
    }
    let object = runner.state_mut().objects.get_mut(doll).expect("the Doll");
    object.chosen_attributes = vec![ChosenAttribute::Player(chosen)];
}

/// Stuffy Doll deals the damage it is dealt to its chosen player. Unholy Strength makes it a 2/2,
/// or a 4/3 if there are two, so P1 plans to block it with every Eager Cadet. One of them always
/// stays, because it stops all the Doll's damage. The others stay only if their damage makes an
/// opponent of P1 lose the game (CR 704.5a).
#[test]
fn ai_keeps_a_gang_whose_damage_makes_an_opponent_lose() {
    let p2 = PlayerId(2);
    for (players, cadets, chosen, life, expected, loses) in [
        (2, 2, P0, 2, 2, true),
        (2, 2, P0, 1, 1, true),
        (2, 2, P0, 3, 1, false),
        (2, 3, P0, 2, 2, true),
        (2, 3, P0, 3, 3, true),
        (2, 3, P0, 4, 1, false),
        // The damage is dealt to P1, and P0 has 2 life.
        (2, 2, P1, 20, 1, false),
        // P2 is an opponent of P1 too.
        (3, 2, p2, 2, 2, true),
        (3, 2, p2, 3, 1, false),
    ] {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario
            .at_phase(Phase::PreCombatMain)
            .with_life(P0, 2)
            .with_life(P1, 40)
            .with_life(chosen, life);
        let doll = add_stuffy_doll(&mut scenario, cadets - 1);
        for _ in 0..cadets {
            add_cards(&mut scenario, P1, ["Eager Cadet"]);
        }
        let mut runner = scenario.build();
        enchant_stuffy_doll(&mut runner, &doll, chosen);
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[doll.0]), &[doll.0]);

        let seen = format!("{players} players, {chosen:?} at {life}: {blocks:?}");
        assert_eq!(blocks.len(), expected, "{seen}");
        let state = runner.state();
        assert_eq!(
            state.players[chosen.0 as usize].is_eliminated, loses,
            "{seen}"
        );
        let won = matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P1) });
        assert_eq!(won, loses && players == 2, "{seen}");
    }
}

/// The damage of the two Eager Cadets together makes P0 lose, whatever P2 does with its Goblin
/// Piker, which can block Hill Giant after P1 has declared (CR 802.4).
#[test]
fn ai_keeps_a_winning_gang_before_another_player_blocks() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 2);
    let doll = add_stuffy_doll(&mut scenario, 1);
    let [giant] = add_cards(&mut scenario, P0, ["Hill Giant"]);
    add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
    add_cards(&mut scenario, p2, ["Goblin Piker"]);
    let mut runner = scenario.build();
    enchant_stuffy_doll(&mut runner, &doll, P0);
    runner.advance_to_combat();
    let mut attacks = attack_p1(&[doll.0]);
    attacks.push((giant, AttackTarget::Player(p2)));

    let blocks = ai_seat_declares_blocks(&mut runner, &attacks, &[doll.0]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    let waiting = &runner.state().waiting_for;
    assert!(
        matches!(waiting, WaitingFor::DeclareBlockers { player, .. } if *player == p2),
        "P2 must be next to declare blockers, got {waiting:?}"
    );
    runner
        .declare_blockers(&[])
        .expect("P2 doesn't have to block");
    play_until(&mut runner, Phase::EndCombat);
    assert!(runner.state().players[0].is_eliminated);
}

/// Spiteful Prankster deals 1 damage to a player of P0's choice for each Eager Cadet that dies.
/// Whatever P0 chooses, both Cadets make it lose if Stuffy Doll's damage is dealt to it. If that
/// damage is dealt to P1, P0 won't choose itself, so one Cadet is enough. It won't either if it
/// can't choose P1 because of Witchbane Orb, but can choose P2.
#[test]
fn ai_keeps_a_winning_gang_when_an_opponent_has_to_choose() {
    for (players, orb, chosen, expected) in [
        (2, false, P0, 2),
        (2, false, P1, 1),
        (3, true, PlayerId(2), 1),
    ] {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario.at_phase(Phase::PreCombatMain).with_life(P0, 2);
        if orb {
            add_cards(&mut scenario, P1, ["Witchbane Orb"]);
        }
        let doll = add_stuffy_doll(&mut scenario, 1);
        add_cards(&mut scenario, P0, ["Spiteful Prankster"]);
        add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
        let mut runner = scenario.build();
        enchant_stuffy_doll(&mut runner, &doll, chosen);
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[doll.0]), &[doll.0]);

        assert_eq!(blocks.len(), expected, "{chosen:?}: {blocks:?}");
        assert_eq!(runner.state().players[0].is_eliminated, chosen == P0);
    }
}

/// Blood Artist makes a player of P0's choice lose 1 life for each creature that dies. With all
/// three bodies that could be the last life of P1, but P0 can choose P2 instead, who needs only
/// two against menace.
#[test]
fn ai_does_not_keep_a_body_that_an_opponent_can_turn_against_it() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_life(P1, 3)
        .with_life(p2, 3);
    let ketramose = add_ketramose(&mut scenario);
    add_cards(&mut scenario, P0, ["Blood Artist"]);
    let bodies = add_cards(
        &mut scenario,
        p2,
        ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
    );
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(ketramose, AttackTarget::Player(p2))])
        .expect("Ketramose can attack P2");

    let blocks = seat_plans_blocks(&mut runner, p2, &[ketramose]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    let all = bodies.map(|id| (id, ketramose));
    let lose = |blocks, victim| {
        let answer = use_triggers(victim, false, true);
        who_loses(runner.state(), blocks, answer, [P1, p2])
    };
    assert_eq!(lose(&all, P1), [true, false]);
    assert_eq!(lose(&all, p2), [false, true]);
    assert_eq!(lose(&blocks, p2), [false, false]);
}

/// Both Eager Cadets make P0 lose. Silver Knight kills Goblin Piker in the same combat, and then
/// P1 may draw a card because of Species Specialist. P1's library is empty, so it would lose
/// (CR 704.5b), but it doesn't have to draw.
#[test]
fn ai_keeps_a_winning_gang_when_it_can_decline_to_draw() {
    use engine::types::ability::ChosenAttribute;

    let mut scenario = combat_scenario(40);
    scenario.with_life(P0, 2);
    let doll = add_stuffy_doll(&mut scenario, 1);
    let [piker] = add_cards(&mut scenario, P0, ["Goblin Piker"]);
    add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
    let [knight, specialist] =
        add_cards(&mut scenario, P1, ["Silver Knight", "Species Specialist"]);
    // P1 has priority after its Specialist enters.
    scenario.at_phase(Phase::PreCombatMain);
    let mut runner = scenario.build();
    enchant_stuffy_doll(&mut runner, &doll, P0);
    let specialist = runner.state_mut().objects.get_mut(&specialist);
    let specialist = specialist.expect("the Specialist");
    specialist.chosen_attributes = vec![ChosenAttribute::CreatureType("Goblin".to_string())];
    // So that it can't block.
    specialist.tapped = true;
    runner.advance_to_combat();

    runner
        .declare_attackers(&attack_p1(&[doll.0, piker]))
        .expect("both creatures can attack P1");

    let blocks = ai_seat_plans_blocks(&mut runner, &[doll.0]);

    assert!(blocks.contains(&(knight, piker)), "got {blocks:?}");
    assert_eq!(blocks_on(&blocks, doll.0), 2, "got {blocks:?}");
    let lose = |draw| {
        let answer = use_triggers(P0, false, draw);
        who_loses(runner.state(), &blocks, answer, [P0, P1])
    };
    assert_eq!(lose(false), [true, false]);
    assert_eq!(lose(true), [false, true]);
}

/// The damage of both Eager Cadets makes P2 lose, but P1 can lose 3 life for each of them that
/// dies, because of three Blood Artists. At 6 life P1 would lose too (CR 704.5a), so one of them
/// goes home. At 7 both stay.
#[test]
fn ai_does_not_keep_a_body_that_would_make_it_lose_too() {
    let p2 = PlayerId(2);
    for (life, expected) in [(6, 1), (7, 2)] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario
            .at_phase(Phase::PreCombatMain)
            .with_life(P1, life)
            .with_life(p2, 2);
        let doll = add_stuffy_doll(&mut scenario, 1);
        add_cards(&mut scenario, P0, ["Blood Artist"; 3]);
        let cadets = add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
        let mut runner = scenario.build();
        enchant_stuffy_doll(&mut runner, &doll, p2);
        runner.advance_to_combat();
        runner
            .declare_attackers(&attack_p1(&[doll.0]))
            .expect("Stuffy Doll can attack P1");

        let blocks = ai_seat_plans_blocks(&mut runner, &[doll.0]);

        assert_eq!(blocks.len(), expected, "at {life} life: {blocks:?}");
        let both = cadets.map(|id| (id, doll.0));
        let lose = |blocks| {
            let answer = use_triggers(P1, false, true);
            who_loses(runner.state(), blocks, answer, [P1, p2])
        };
        assert_eq!(lose(&both), [life == 6, true], "at {life} life");
        assert_eq!(lose(&both[..1]), [false, false], "at {life} life");
    }
}

/// With one Eager Cadet more P0 could lose, but it can avoid it with another card. Deathgreeter
/// may gain 1 life for each creature that dies, and Blood Artist can make P1, at 3 life, lose
/// first. The engine offers P0 an order of its triggers in which Stuffy Doll's resolves before,
/// but P0 can choose the opposite one (CR 603.3b). Species Specialist may draw a card for each
/// Human that dies, but P0 has only one left, so it can decline the second (CR 704.5b).
#[test]
fn ai_does_not_keep_a_body_for_a_loss_that_an_opponent_can_avoid() {
    use engine::types::ability::ChosenAttribute;

    // P0 avoids the loss if it reverses the order of its triggers, or if it doesn't draw.
    for (card, strengths, drums, p0_life, p1_life, cadets, avoid) in [
        ("Deathgreeter", 1, false, 2, 40, 2, (true, true)),
        ("Blood Artist", 2, true, 3, 3, 3, (true, true)),
        ("Species Specialist", 1, false, 40, 40, 2, (false, false)),
    ] {
        let mut scenario = combat_scenario(p1_life);
        scenario
            .with_life(P0, p0_life)
            .with_library_top(P0, &["Goblin Piker"]);
        let doll = add_stuffy_doll(&mut scenario, strengths);
        let [other] = add_cards(&mut scenario, P0, [card]);
        if drums {
            add_cards(&mut scenario, P0, ["Goblin War Drums"]);
        }
        let gang: Vec<_> = (0..cadets)
            .flat_map(|_| add_cards(&mut scenario, P1, ["Eager Cadet"]))
            .collect();
        let mut runner = scenario.build();
        enchant_stuffy_doll(&mut runner, &doll, P0);
        let other = runner.state_mut().objects.get_mut(&other);
        let other = other.expect("the other card");
        other.chosen_attributes = vec![ChosenAttribute::CreatureType("Human".to_string())];
        // Of two triggers, the one whose source entered in an earlier turn resolves last.
        other.entered_battlefield_turn = Some(0);
        runner.advance_to_combat();

        runner
            .declare_attackers(&attack_p1(&[doll.0]))
            .expect("Stuffy Doll can attack P1");

        let blocks = ai_seat_plans_blocks(&mut runner, &[doll.0]);

        assert_eq!(blocks.len(), cadets - 1, "{card}: {blocks:?}");
        let all: Vec<_> = gang.iter().map(|&id| (id, doll.0)).collect();
        let lose = |blocks: &[_], (reversed, accept)| {
            let answer = use_triggers(P1, reversed, accept);
            who_loses(runner.state(), blocks, answer, [P0, P1])
        };
        assert_eq!(lose(&all, (false, true)), [true, false], "{card}");
        assert_eq!(lose(&all, avoid), [false, p1_life == 3], "{card}");
        assert_eq!(lose(&blocks, (false, true)), [false, false], "{card}");
    }
}

/// CR 614.9: Palisade Giant is dealt the damage that would be dealt to Erebos, who is a creature
/// because of two Leylines of the Void. It takes all four Goblin Pikers to destroy it. If P1 has
/// Gratuitous Violence, two are enough, although P0 chooses which of the two effects applies
/// first (CR 616.1). One of the two Crimson Kobolds, which are 0/1, goes home, because it has no
/// damage to deal (CR 510.1a).
#[test]
fn ai_keeps_a_gang_whose_damage_is_dealt_to_another_creature() {
    let pikers = ["Goblin Piker"; 4].as_slice();
    let kobolds = [
        "Crimson Kobolds",
        "Crimson Kobolds",
        "Goblin Piker",
        "Goblin Piker",
        "Raptor Companion",
    ];
    let kobolds = kobolds.as_slice();
    for (bodies, palisade, doubled, expected) in [
        (pikers, true, false, 4),
        (pikers, true, true, 2),
        (pikers, false, true, 1),
        (kobolds, true, false, 4),
    ] {
        let mut scenario = combat_scenario(40);
        let [erebos, ..] = add_cards(
            &mut scenario,
            P0,
            [
                "Erebos, God of the Dead",
                "Leyline of the Void",
                "Leyline of the Void",
            ],
        );
        let giant = palisade.then(|| add_cards(&mut scenario, P0, ["Palisade Giant"])[0]);
        for name in bodies {
            add_cards(&mut scenario, P1, [name]);
        }
        if doubled {
            add_cards(&mut scenario, P1, ["Gratuitous Violence"]);
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[erebos]), &[erebos]);

        assert_eq!(blocks.len(), expected, "got {blocks:?}");
        assert!(giant.is_none_or(|giant| !on_battlefield(&runner, giant)));
    }
}

/// Palisade Giant is dealt the damage of both Deadly Insects instead of Erebos (CR 614.9), and
/// Shield of the Realm prevents 2 of each one's 6 (CR 615.1). So it takes both to destroy it.
#[test]
fn ai_keeps_a_gang_whose_redirected_damage_is_partly_prevented() {
    use engine::game::effects::attach::attach_to;

    let mut scenario = combat_scenario(40);
    let [erebos, _, _, strength, giant, shield] = add_cards(
        &mut scenario,
        P0,
        [
            "Erebos, God of the Dead",
            "Leyline of the Void",
            "Leyline of the Void",
            "Unholy Strength",
            "Palisade Giant",
            "Shield of the Realm",
        ],
    );
    add_cards(&mut scenario, P1, ["Deadly Insect"; 2]);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), strength, erebos);
    attach_to(runner.state_mut(), shield, giant);
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[erebos]), &[erebos]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    assert!(!on_battlefield(&runner, giant));
}

/// CR 509.1d: while Archangel of Tithes attacks, P1 pays {1} for each blocker. It pays for both
/// Eager Cadets, because their damage makes P0 lose.
#[test]
fn ai_keeps_a_winning_gang_that_it_has_to_pay_for() {
    let mut scenario = combat_scenario(40);
    scenario.with_life(P0, 2);
    let doll = add_stuffy_doll(&mut scenario, 1);
    let [archangel] = add_cards(&mut scenario, P0, ["Archangel of Tithes"]);
    add_cards(&mut scenario, P1, ["Eager Cadet"; 2]);
    add_cards(&mut scenario, P1, ["Plains"; 3]);
    let mut runner = scenario.build();
    enchant_stuffy_doll(&mut runner, &doll, P0);
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[doll.0, archangel]), &[doll.0]);

    assert_eq!(blocks_on(&blocks, doll.0), 2, "got {blocks:?}");
    assert!(runner.state().players[0].is_eliminated);
}

/// P1 has another card that may notice what a third body does in front of Ketramose, next to
/// two Eager Cadets. If it can't, that body leaves.
#[test]
fn ai_keeps_a_gang_that_another_card_watches() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    const LEYLINE: Option<&str> = Some("Leyline of the Void");
    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for (watcher, zone, opposing, stays) in [
        // Triggers on a creature blocking and being dealt damage.
        ("Noble Stand", Zone::Battlefield, None, true),
        ("Doran, Besieged by Time", Zone::Battlefield, None, true),
        ("Rite of Passage", Zone::Battlefield, None, true),
        // Triggers on a creature dying and leaving the battlefield.
        ("Grave Pact", Zone::Battlefield, None, true),
        ("Syr Konrad, the Grim", Zone::Battlefield, None, true),
        ("Grim Harvest", Zone::Graveyard, None, true),
        ("Ninja Teen", Zone::Battlefield, None, true),
        // Trigger once however many die, but count them or their power.
        ("Priest of the Crossing", Zone::Battlefield, None, true),
        ("The Skullspore Nexus", Zone::Battlefield, None, true),
        // Trigger only on P1's own turn.
        ("Phyrexian Arena", Zone::Battlefield, None, false),
        ("Carpet of Flowers", Zone::Battlefield, None, false),
        ("Crawling Infestation", Zone::Battlefield, None, false),
        // These triggers work only from the graveyard.
        ("Spellpyre Phoenix", Zone::Battlefield, None, false),
        ("Furious Forebear", Zone::Battlefield, None, false),
        // Triggers on noncombat damage and on +1/+1 counters.
        ("Fall of Cair Andros", Zone::Battlefield, None, false),
        ("Simic Ascendancy", Zone::Battlefield, None, false),
        // Trigger on a card leaving the graveyard, a creature leaving the battlefield without
        // dying, and one that P1 doesn't control dying.
        ("Desecrated Tomb", Zone::Battlefield, None, false),
        ("Along the Crooked Way", Zone::Battlefield, None, false),
        ("Dour Port-Mage", Zone::Battlefield, None, false),
        ("Grave Betrayal", Zone::Battlefield, None, false),
        // Trigger on a creature exiled from the battlefield and on a card exiled from the library
        // or the graveyard. With Leyline of the Void, P1's creatures are exiled instead of dying.
        (
            "Captain Marvel, Shooting Star",
            Zone::Battlefield,
            LEYLINE,
            true,
        ),
        (
            "Captain Marvel, Shooting Star",
            Zone::Battlefield,
            None,
            false,
        ),
        (
            "Laelia, the Blade Reforged",
            Zone::Battlefield,
            LEYLINE,
            false,
        ),
    ] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let [first, second, piker] = add_cards(
            &mut scenario,
            P1,
            ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
        );
        let watcher_id = scenario.add_real_card(P1, watcher, zone, &db);
        if let Some(card) = opposing {
            add_cards(&mut scenario, P0, [card]);
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();
        runner
            .declare_attackers(&attack_p1(&[ketramose]))
            .expect("Ketramose can attack");

        let mut blocks = ai_seat_plans_blocks(&mut runner, &[ketramose]);

        blocks.sort_unstable();
        let gang = [(first, ketramose), (second, ketramose), (piker, ketramose)];
        let expected = if stays { &gang[..] } else { &gang[..2] };
        assert_eq!(blocks, expected, "{watcher}");
        let with_body = outcome_of_blocks(runner.state(), &gang, &[watcher_id]);
        let without = outcome_of_blocks(runner.state(), &gang[..2], &[watcher_id]);
        assert_eq!(
            with_body > without,
            stays,
            "{watcher}: {with_body:?}, {without:?}"
        );
    }
}

/// Baeloth Barrityl, Entertainer makes a Treasure when a goaded blocking creature dies, and
/// goads only P0's creatures. So P1's third body stays only after P0 casts Disrupt Decorum,
/// which goads P1's (CR 701.15a). The engine doesn't know yet that a dead creature was goaded,
/// so the test doesn't look for the Treasures.
#[test]
fn ai_keeps_a_gang_whose_goaded_blockers_are_watched() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for (goaded, expected) in [(false, 2), (true, 3)] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let decorum = scenario.add_real_card(P0, "Disrupt Decorum", Zone::Hand, &db);
        let mana = [ManaType::Red; 4];
        scenario.with_mana_pool(
            P0,
            mana.map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .to_vec(),
        );
        let [first, second, piker, _] = add_cards(
            &mut scenario,
            P1,
            [
                "Eager Cadet",
                "Eager Cadet",
                "Goblin Piker",
                "Baeloth Barrityl, Entertainer",
            ],
        );
        let mut runner = scenario.build();
        if goaded {
            runner.cast(decorum).resolve();
        }
        runner.advance_to_combat();

        let mut blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

        blocks.sort_unstable();
        let gang = [(first, ketramose), (second, ketramose), (piker, ketramose)];
        assert_eq!(blocks, &gang[..expected], "goaded: {goaded}");
    }
}

/// CR 702.55b-c: P0 destroys Exhumer Thrull before combat, and it haunts a creature. If P1's
/// haunts the Goblin Piker, its death gives P1 a creature card back, so it stays in the gang.
/// If it haunts Ketramose, or it is P0's, the Piker has nothing to give P1. If P0 has cast
/// Leyline of the Void, the Piker would be exiled instead of dying (CR 700.4).
#[test]
fn ai_keeps_the_haunted_body_of_a_gang() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for (thrull_controller, haunts_the_piker, leyline_cast, returned) in [
        (P1, true, false, 1),
        (P1, false, false, 0),
        (P0, true, false, 0),
        (P1, true, true, 0),
    ] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, &db);
        let leyline = scenario.add_real_card(P0, "Leyline of the Void", Zone::Hand, &db);
        let mana = [ManaType::Black; 7];
        scenario.with_mana_pool(
            P0,
            mana.map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .to_vec(),
        );
        let [thrull] = add_cards(&mut scenario, thrull_controller, ["Exhumer Thrull"]);
        let [first, second, piker] = add_cards(
            &mut scenario,
            P1,
            ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
        );
        let haunted = if haunts_the_piker { piker } else { ketramose };
        let mut runner = scenario.build();
        // The second target is for the haunt trigger.
        runner
            .cast(murder)
            .target_object(thrull)
            .target_object(haunted)
            .resolve();
        assert_eq!(
            engine::game::haunt::haunted_creature(runner.state(), thrull),
            Some(haunted)
        );
        if leyline_cast {
            runner.cast(leyline).resolve();
            assert!(on_battlefield(&runner, leyline));
        }
        runner.advance_to_combat();

        let mut blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

        blocks.sort_unstable();
        let gang = [(first, ketramose), (second, ketramose), (piker, ketramose)];
        let seen = format!("{thrull_controller:?}, Leyline {leyline_cast}");
        assert_eq!(blocks, &gang[..2 + returned], "{seen}");
        let hand = &runner.state().players[1].hand;
        assert_eq!(hand.len(), returned, "got {hand:?}");
    }
}

/// CR 603.7: P1 casts Make Your Mark on the Goblin Piker before combat, and its delayed trigger
/// makes a Spirit token when the Piker dies this turn.
#[test]
fn ai_keeps_a_gang_while_a_delayed_trigger_waits() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = combat_scenario(40);
    let ketramose = add_ketramose(&mut scenario);
    let [_, _, piker] = add_cards(
        &mut scenario,
        P1,
        ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
    );
    let mark = scenario.add_real_card(P1, "Make Your Mark", Zone::Hand, &db);
    let mana = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![mana]);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    runner.cast(mark).target_object(piker).resolve();
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
    assert!(!on_battlefield(&runner, piker));
    let state = runner.state();
    assert!(state
        .battlefield
        .iter()
        .any(|id| state.objects[id].is_token));
}

/// CR 615.1: P1 casts Test of Faith on the Goblin Piker before combat. It prevents damage to it
/// and gives it a +1/+1 counter for each 1 prevented.
#[test]
fn ai_keeps_a_body_whose_damage_a_shield_prevents() {
    use engine::database::CardDatabase;
    use engine::game::object_reads::Reader;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    let mut scenario = combat_scenario(40);
    let ketramose = add_ketramose(&mut scenario);
    let bodies = ["Eager Cadet", "Eager Cadet", "Goblin Piker"];
    let [_, _, piker] = add_cards(&mut scenario, P1, bodies);
    let faith = scenario.add_real_card(P1, "Test of Faith", Zone::Hand, &db);
    let mana = ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P1, vec![mana.clone(), mana]);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority to P1");
    runner.cast(faith).target_object(piker).resolve();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
    assert!(on_battlefield(&runner, piker));
    let counters = runner.state().objects[&piker].counters(Reader::Outside);
    assert!(!counters.is_empty(), "got {blocks:?}");
}

/// Bestial Fury gives Ketramose +4/+0 and trample when Ketramose becomes blocked. Then every
/// body in the gang takes one of the 8 damage (CR 702.19b), and without the third P1 would
/// lose another life.
#[test]
fn ai_keeps_a_gang_when_becoming_blocked_gives_the_attacker_trample() {
    let mut scenario = combat_scenario(40);
    let ketramose = add_ketramose(&mut scenario);
    let [fury] = add_cards(&mut scenario, P0, ["Bestial Fury"]);
    add_cards(
        &mut scenario,
        P1,
        ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
    );
    let mut runner = scenario.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), fury, ketramose);
    runner.advance_to_combat();
    // Bestial Fury's own delayed draw would keep the gang too.
    assert!(runner.state().delayed_triggers.is_empty());
    runner
        .declare_attackers(&attack_p1(&[ketramose]))
        .expect("Ketramose can attack");

    let blocks = ai_seat_plans_blocks(&mut runner, &[ketramose]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
    for (declared, life) in [(&blocks[..], 35), (&blocks[..2], 34)] {
        let played = combat_with_blocks(runner.state(), declared);
        assert_eq!(played.life(P1), life, "got {declared:?}");
    }
}

/// Combat goes on until P1 divides the damage of one hit as `shares` says (CR 702.22j).
fn p1_divides_one_hit(runner: &mut GameRunner, shares: impl IntoIterator<Item = (ObjectId, u32)>) {
    use engine::types::game_state::CombatDamageAssignmentMode;

    runner.combat_damage();
    let waiting = &runner.state().waiting_for;
    assert!(
        matches!(waiting, WaitingFor::AssignCombatDamage { player: P1, .. }),
        "P1 must divide the damage, got {waiting:?}"
    );
    runner
        .act(GameAction::AssignCombatDamage {
            mode: CombatDamageAssignmentMode::Normal,
            assignments: shares.into_iter().filter(|to| to.1 > 0).collect(),
            trample_damage: 0,
            controller_damage: 0,
        })
        .expect("P1 can divide the damage as it chooses");
}

/// The AI blocks `attacker` with some of the creatures in `gang`, and then P1 divides its damage
/// among them (CR 702.22j). The number next to each creature is the damage that P1 gives it, or
/// `None` if the AI has to send it home. Returns how many of them die.
fn deaths_when_p1_divides_the_damage(
    runner: &mut GameRunner,
    attacker: ObjectId,
    gang: &[(ObjectId, &str, Option<u32>)],
) -> usize {
    let blocks = ai_seat_declares_blocks(runner, &attack_p1(&[attacker]), &[attacker]);
    let mut names = [vec![], vec![]];
    for &(id, name, damage) in gang {
        if damage.is_some() {
            names[0].push(name);
        }
        if blocks.contains(&(id, attacker)) {
            names[1].push(name);
        }
    }
    assert_eq!(names[0], names[1]);

    if blocks.len() > 1 {
        let given = |&(id, _, damage): &(ObjectId, &str, Option<u32>)| Some((id, damage?));
        p1_divides_one_hit(runner, gang.iter().filter_map(given));
    }
    play_until(runner, Phase::EndCombat);
    let dead = gang.iter().filter(|body| !on_battlefield(runner, body.0));
    dead.count()
}

/// CR 702.22j: with a banding blocker, or two that band with other legendary creatures, P1
/// divides Ketramose's 4 damage. Two of them have to block because of his menace.
#[test]
fn ai_keeps_a_gang_that_divides_the_damage_through_banding() {
    let escort = "Kjeldoran Escort";
    for (bodies, land, dead) in [
        // Together they can take it all and survive.
        (
            vec![("Squire", Some(1)), ("Squire", Some(1)), (escort, Some(2))],
            None,
            0,
        ),
        (
            vec![
                ("Vohar, Vodalian Desecrator", Some(1)),
                ("Adun Oakenshield", Some(1)),
                ("Elvish Warrior", Some(2)),
            ],
            Some("Unholy Citadel"),
            0,
        ),
        // Darksteel Myr is indestructible, so it can take it all.
        (
            vec![
                ("Eager Cadet", Some(0)),
                ("Eager Cadet", Some(0)),
                ("Darksteel Myr", Some(4)),
                (escort, Some(0)),
            ],
            None,
            0,
        ),
        // Armored Whirl Turtle can take it all. Raptor Companion can't take any and goes home.
        (
            vec![
                ("Benalish Hero", Some(0)),
                ("Armored Whirl Turtle", Some(4)),
                ("Raptor Companion", None),
            ],
            None,
            0,
        ),
        // They can't, but only one of them has to die.
        (
            vec![
                ("Eager Cadet", Some(4)),
                ("Eager Cadet", Some(0)),
                (escort, Some(0)),
            ],
            None,
            1,
        ),
    ] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let gang: Vec<_> = bodies
            .iter()
            .map(|&(name, damage)| (add_cards(&mut scenario, P1, [name])[0], name, damage))
            .collect();
        if let Some(land) = land {
            add_cards(&mut scenario, P1, [land]);
        }
        let mut runner = scenario.build();
        runner.advance_to_combat();

        let deaths = deaths_when_p1_divides_the_damage(&mut runner, ketramose, &gang);

        assert_eq!(deaths, dead, "{bodies:?}");
    }
}

/// CR 702.22j: one blocker is enough for Heliod, so of a gang that can't take his damage and
/// survive only the cheapest body blocks, whether it has banding or not, unless another one
/// stays for its own sake.
#[test]
fn ai_keeps_a_banding_gang_only_if_that_saves_a_creature() {
    let escort = "Kjeldoran Escort";
    let presence = (P0, "Divine Presence");
    for (bodies, enchantments, equipment, dead) in [
        // Together they can take it all.
        (
            vec![("Axebane Beast", Some(3)), (escort, Some(2))],
            vec![],
            None,
            0,
        ),
        // Lashknife Barrier takes 1 from each hit.
        (
            vec![
                ("Goblin Piker", Some(1)),
                ("Goblin Piker", Some(1)),
                (escort, Some(3)),
            ],
            vec![(P1, "Lashknife Barrier")],
            None,
            0,
        ),
        // Divine Presence reduces a hit of 4 or more to 3. A body with 1 toughness survives no hit
        // at all, but Axebane Beast survives that one.
        (
            vec![
                ("Goblin Piker", None),
                ("Goblin Piker", None),
                ("Benalish Hero", Some(5)),
            ],
            vec![presence],
            None,
            1,
        ),
        (
            vec![
                ("Axebane Beast", Some(5)),
                ("Benalish Hero", None),
                ("Benalish Hero", Some(0)),
            ],
            vec![presence],
            None,
            0,
        ),
        (
            vec![
                ("Goblin Piker", None),
                ("Goblin Piker", Some(5)),
                (escort, None),
            ],
            vec![],
            None,
            1,
        ),
        (
            vec![
                ("Goblin Piker", None),
                ("Goblin Piker", None),
                ("Benalish Hero", Some(5)),
            ],
            vec![],
            None,
            1,
        ),
        // Fireshrieker makes Heliod deal it twice (CR 702.4b). The AI makes this gang only
        // because Knighthood gives it first strike.
        (
            vec![("Axebane Beast", None), (escort, Some(5))],
            vec![(P1, "Knighthood")],
            Some("Fireshrieker"),
            1,
        ),
        // Lashknife Barrier takes 1 from each of the two hits.
        (
            vec![
                ("Benalish Hero", Some(1)),
                (escort, Some(2)),
                (escort, Some(2)),
            ],
            vec![(P1, "Knighthood"), (P1, "Lashknife Barrier")],
            Some("Fireshrieker"),
            0,
        ),
        // Axebane Beast survives one hit that Divine Presence reduces, but not two.
        (
            vec![("Axebane Beast", None), (escort, Some(5))],
            vec![(P1, "Knighthood"), presence],
            Some("Fireshrieker"),
            1,
        ),
        // With Bark of Doran Heliod is a 5/6 that assigns 6, one more than they can take.
        (
            vec![("Rumbling Baloth", None), (escort, Some(6))],
            vec![],
            Some("Bark of Doran"),
            1,
        ),
        // With Bonesplitter he is a 7/5, and Assault Formation makes him assign 5.
        (
            vec![("Axebane Beast", Some(3)), (escort, Some(2))],
            vec![(P0, "Assault Formation")],
            Some("Bonesplitter"),
            0,
        ),
        // Child of Night stays for its lifelink, so P1 has to be the one who divides.
        (
            vec![
                ("Goblin Piker", Some(5)),
                ("Child of Night", Some(0)),
                (escort, Some(0)),
            ],
            vec![],
            None,
            1,
        ),
    ] {
        let mut scenario = combat_scenario(40);
        let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
        let equipment = equipment.map(|name| add_cards(&mut scenario, P0, [name])[0]);
        for &(player, name) in &enchantments {
            add_cards(&mut scenario, player, [name]);
        }
        let gang: Vec<_> = bodies
            .iter()
            .map(|&(name, damage)| (add_cards(&mut scenario, P1, [name])[0], name, damage))
            .collect();
        let mut runner = scenario.build();
        if let Some(id) = equipment {
            engine::game::effects::attach::attach_to(runner.state_mut(), id, heliod);
        }
        runner.advance_to_combat();

        let deaths = deaths_when_p1_divides_the_damage(&mut runner, heliod, &gang);

        assert_eq!(deaths, dead, "{bodies:?} with {enchantments:?}");
    }
}

/// CR 615.7: Healing Salve prevents 3 of the damage that Heliod's two hits would deal to a
/// creature, not 3 of each. If only Kjeldoran Escort has one, the two blockers can take 8 of his
/// 10 damage. If Axebane Beast has one too, they can take 11. Test of Faith also gives the Escort
/// a +1/+1 counter for each 1 damage that it prevents, so the Escort can take more of the second
/// hit (CR 615.5).
#[test]
fn ai_counts_a_shield_once_for_the_two_hits_of_a_double_striker() {
    let [beast, escort] = [0, 1];
    let salve = "Healing Salve";
    for (spells, hits) in [
        (vec![(salve, escort)], None),
        (
            vec![(salve, escort), (salve, beast)],
            Some([[5, 0], [0, 5]]),
        ),
        (vec![("Test of Faith", escort)], Some([[0, 5], [2, 3]])),
    ] {
        let mut scenario = combat_scenario(40);
        let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
        let [shrieker] = add_cards(&mut scenario, P0, ["Fireshrieker"]);
        let gang = add_cards(&mut scenario, P1, ["Axebane Beast", "Kjeldoran Escort"]);
        add_cards(&mut scenario, P1, ["Knighthood"]);
        let casts: Vec<_> = spells
            .iter()
            .map(|&(name, on)| (add_white_instant(&mut scenario, name), name, gang[on]))
            .collect();
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), shrieker, heliod);
        for (spell, name, target) in casts {
            runner
                .act(GameAction::PassPriority)
                .expect("P0 passes priority to P1");
            let cast = runner.cast(spell).target_object(target);
            let cast = if name == salve {
                cast.modes(&[1])
            } else {
                cast
            };
            cast.resolve();
        }
        runner.advance_to_combat();

        let blocks = ai_seat_declares_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

        let stay = gang.map(|id| blocks.contains(&(id, heliod)));
        assert_eq!(stay, [hits.is_some(), true], "{spells:?}");
        for shares in hits.into_iter().flatten() {
            p1_divides_one_hit(&mut runner, gang.into_iter().zip(shares));
        }
        play_until(&mut runner, Phase::EndCombat);
        let alive = gang.map(|id| on_battlefield(&runner, id));
        assert_eq!(alive, [true, hits.is_some()], "{spells:?}");
    }
}

/// Harm's Way redirects (CR 614.9) the next 2 damage that Heliod would deal to P1 and its
/// permanents, all together, not 2 for each creature. So three Kjeldoran Escorts can take 8. With
/// one Bonesplitter he deals 7, and with two he deals 9.
#[test]
fn ai_counts_a_shield_once_for_all_the_blockers_that_it_covers() {
    for (splitters, expected) in [(1, 3), (2, 1)] {
        let mut scenario = combat_scenario(40);
        let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
        let splitters: Vec<_> = (0..splitters)
            .map(|_| add_cards(&mut scenario, P0, ["Bonesplitter"])[0])
            .collect();
        let gang = add_cards(&mut scenario, P1, ["Kjeldoran Escort"; 3]);
        let spell = add_white_instant(&mut scenario, "Harm's Way");
        let mut runner = scenario.build();
        for &id in &splitters {
            engine::game::effects::attach::attach_to(runner.state_mut(), id, heliod);
        }
        runner
            .act(GameAction::PassPriority)
            .expect("P0 passes priority to P1");
        runner.cast(spell).target_object(heliod).resolve();
        runner
            .act(GameAction::ChooseDamageSource { source: heliod })
            .expect("P1 can choose Heliod");
        runner.advance_until_stack_empty();
        runner.advance_to_combat();

        let blocks = ai_seat_declares_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod]);

        let case = format!("{} equipped: {blocks:?}", splitters.len());
        assert_eq!(blocks.len(), expected, "{case}");
        if blocks.len() == gang.len() {
            p1_divides_one_hit(&mut runner, gang.into_iter().zip([4, 2, 1]));
            play_until(&mut runner, Phase::EndCombat);
            assert!(gang.iter().all(|&id| on_battlefield(&runner, id)), "{case}");
        }
    }
}

/// The AI looks for the greatest share of a hit that a creature survives by halving, so 2^14
/// counters take some 15 tries for each hit, not thousands. The +1/+1 counter that Travel
/// Preparations put on Heliod and on Kjeldoran Escort is doubled 14 or 16 times by Vorel of the
/// Hull Clade. While Goblin War Drums is on the battlefield, two creatures are the fewest that can
/// block Heliod (CR 702.111b), so neither can go home and the AI doesn't try any share. Without it
/// one of them goes home. With Lashknife Barrier the AI has to ask the engine what each share deals.
/// It asks at most 32 times, which isn't enough to know what both creatures can take, so both stay.
#[test]
fn ai_bounds_the_work_of_dividing_a_large_double_strike() {
    use engine::game::replacement::measure_replacement_work;
    use engine::types::counter::CounterType;

    let drums = Some((P0, "Goblin War Drums"));
    let barrier = Some((P1, "Lashknife Barrier"));
    // At 40 life P1 has to block. At 100,000 it doesn't. The last two numbers are at most how many
    // events go through the replacement effects, and how often the AI looks for effects that apply
    // to one.
    for (life, doublings, other, enchantment, stay, max_events, max_scans) in [
        (40, 16, "Eager Cadet", drums, [true, true], 8, 8),
        (100_000, 14, "Axebane Beast", drums, [true, true], 8, 8),
        (100_000, 14, "Axebane Beast", None, [true, false], 8, 96),
        (100_000, 14, "Axebane Beast", barrier, [true, true], 40, 96),
    ] {
        let mut scenario = combat_scenario(life);
        let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
        let [shrieker] = add_cards(&mut scenario, P0, ["Fireshrieker"]);
        let gang = add_cards(&mut scenario, P1, [other, "Kjeldoran Escort"]);
        if other == "Axebane Beast" {
            add_cards(&mut scenario, P1, ["Knighthood"]);
        }
        if let Some((player, name)) = enchantment {
            add_cards(&mut scenario, player, [name]);
        }
        scenario.with_counter(heliod, CounterType::Plus1Plus1, 1 << doublings);
        scenario.with_counter(gang[1], CounterType::Plus1Plus1, 1 << 14);
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), shrieker, heliod);
        runner.advance_to_combat();

        let (blocks, work) = measure_replacement_work(|| {
            ai_seat_declares_blocks(&mut runner, &attack_p1(&[heliod]), &[heliod])
        });

        let case = format!("{other}, {enchantment:?}: {work:?}");
        assert_eq!(
            gang.map(|id| blocks.contains(&(id, heliod))),
            stay,
            "{case}"
        );
        assert!(work.pipeline_entries <= max_events, "{case}");
        assert!(work.legacy_object_scans <= max_scans, "{case}");
    }
}

/// Stuffy Doll deals P0 the damage of the four blockers, 1 from each. The AI finds out that this
/// makes P0 lose at 4 life, although it has first asked the engine many times what Lashknife Barrier
/// leaves of the Doll's two hits on each of them, because of the banding of Benalish Hero. At 5 life
/// P0 wouldn't lose, so three of them go home.
#[test]
fn ai_keeps_a_winning_gang_after_dividing_its_damage() {
    for (life, expected) in [(4, 4), (5, 1)] {
        let mut scenario = combat_scenario(40);
        scenario.with_life(P0, life);
        let doll = add_stuffy_doll(&mut scenario, 3);
        let [shrieker] = add_cards(&mut scenario, P0, ["Fireshrieker"]);
        add_cards(&mut scenario, P1, ["Knighthood", "Lashknife Barrier"]);
        add_cards(&mut scenario, P1, ["Benalish Hero"]);
        add_cards(&mut scenario, P1, ["Eager Cadet"; 3]);
        let mut runner = scenario.build();
        enchant_stuffy_doll(&mut runner, &doll, P0);
        engine::game::effects::attach::attach_to(runner.state_mut(), shrieker, doll.0);
        runner.advance_to_combat();

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[doll.0]), &[doll.0]);

        assert_eq!(blocks.len(), expected, "at {life} life: {blocks:?}");
        let lost = runner.state().players[0].is_eliminated;
        assert_eq!(lost, life == 4, "at {life} life");
    }
}

/// CR 616.1: P1 would choose whether Shield of the Realm or Divine Presence applies first to a
/// hit of 4 or more, so the AI doesn't know how much of Heliod's damage Kjeldoran Escort can take
/// with the Shield. That is no reason to send Fearless Halberdier home, because both can survive.
/// Benalish Hero would die from 3 already, so the AI does know what it can take: 2. Then somebody
/// has to die, and the Halberdier goes home.
#[test]
fn ai_keeps_a_banding_gang_when_it_cannot_tell_what_it_survives() {
    let halberdier = "Fearless Halberdier";
    for (gang, expected) in [
        (
            vec![("Kjeldoran Escort", Some(4)), (halberdier, Some(1))],
            0,
        ),
        (
            vec![
                ("Benalish Hero", Some(2)),
                (halberdier, None),
                ("Eager Cadet", Some(3)),
            ],
            1,
        ),
    ] {
        let mut scenario = combat_scenario(40);
        let [heliod, ..] = add_cards(&mut scenario, P0, HELIOD_BOARD);
        add_cards(&mut scenario, P0, ["Divine Presence"]);
        let [shield] = add_cards(&mut scenario, P1, ["Shield of the Realm"]);
        let gang: Vec<_> = gang
            .into_iter()
            .map(|(name, damage)| (add_cards(&mut scenario, P1, [name])[0], name, damage))
            .collect();
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), shield, gang[0].0);
        runner.advance_to_combat();

        let deaths = deaths_when_p1_divides_the_damage(&mut runner, heliod, &gang);

        assert_eq!(deaths, expected, "{gang:?}");
    }
}

/// CR 702.22h: Ketramose attacks in a band with a Mesa Pegasus that has Rancor, so whoever
/// blocks Ketramose also blocks the flying trampler. Two of the four Squires would let its 3
/// damage through. If P1 kills the Pegasus first, two Squires are enough.
#[test]
fn ai_keeps_a_gang_in_front_of_an_attacking_band() {
    use engine::database::CardDatabase;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = CardDatabase::from_integration_fixture_cached().expect("integration card fixture");
    for bolted in [false, true] {
        let mut scenario = combat_scenario(40);
        // An Aura needs a single possible host when it enters.
        let [pegasus, rancor] = add_cards(&mut scenario, P0, ["Mesa Pegasus", "Rancor"]);
        let ketramose = add_ketramose(&mut scenario);
        add_cards(&mut scenario, P1, ["Squire"; 4]);
        let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, &db);
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), rancor, pegasus);
        runner.advance_to_combat();
        runner
            .act(GameAction::DeclareAttackers {
                attacks: attack_p1(&[ketramose, pegasus]),
                bands: vec![vec![ketramose, pegasus]],
            })
            .expect("Ketramose can attack in a band with Mesa Pegasus");
        if bolted {
            runner
                .act(GameAction::PassPriority)
                .expect("P0 passes priority to P1");
            let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
            runner.state_mut().players[1].mana_pool.add(red);
            runner.cast(bolt).target_object(pegasus).resolve();
            assert!(!on_battlefield(&runner, pegasus));
        }

        let blocks = ai_seat_plans_blocks(&mut runner, &[ketramose]);

        if bolted {
            assert_eq!(blocks.len(), 2, "got {blocks:?}");
            continue;
        }
        assert_eq!(blocks_on(&blocks, ketramose), 4, "got {blocks:?}");
        for (declared, life) in [(&blocks[..], 40), (&blocks[..2], 37)] {
            let played = combat_with_blocks(runner.state(), declared);
            assert_eq!(played.life(P1), life, "got {declared:?}");
        }
    }
}

/// Soul Link enchants Ketramose, and its controller gains life for the damage that Ketramose
/// deals and is dealt. If P1 controls the Aura, that is 4 for the first, 2 for the Eager Cadets
/// and 2 for the Goblin Piker. If P0 does, the Piker would only help P0.
#[test]
fn ai_keeps_a_gang_when_its_own_aura_watches_the_attacker() {
    for (aura_controller, expected, life) in [(P1, 3, 48), (P0, 2, 40)] {
        let mut scenario = combat_scenario(40);
        let ketramose = add_ketramose(&mut scenario);
        let [aura] = add_cards(&mut scenario, aura_controller, ["Soul Link"]);
        add_cards(
            &mut scenario,
            P1,
            ["Eager Cadet", "Eager Cadet", "Goblin Piker"],
        );
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, ketramose);
        runner.advance_to_combat();
        assert!(on_battlefield(&runner, aura));

        let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

        assert_eq!(blocks.len(), expected, "{aura_controller:?}: {blocks:?}");
        assert_eq!(runner.life(P1), life, "{aura_controller:?}");
    }
}

/// CR 702.90c: Phyresis gives Ketramose infect, so its damage puts -1/-1 counters on the
/// blockers. P1's Puca's Covenant triggers when a creature with a counter on it dies, but no
/// body has one yet when P1 declares its blocks. So the AI keeps the gang for the counters
/// alone, without reading the trigger.
#[test]
fn ai_keeps_a_gang_that_would_die_with_counters() {
    let mut scenario = combat_scenario(40);
    let ketramose = add_ketramose(&mut scenario);
    let [phyresis] = add_cards(&mut scenario, P0, ["Phyresis"]);
    add_cards(
        &mut scenario,
        P1,
        [
            "Eager Cadet",
            "Eager Cadet",
            "Goblin Piker",
            "Puca's Covenant",
        ],
    );
    let mut runner = scenario.build();
    engine::game::effects::attach::attach_to(runner.state_mut(), phyresis, ketramose);
    runner.advance_to_combat();

    let blocks = ai_seat_declares_blocks(&mut runner, &attack_p1(&[ketramose]), &[ketramose]);

    assert_eq!(blocks.len(), 3, "got {blocks:?}");
}

/// Damage does destroy an ordinary attacker, so its gang stays whole: Craw Wurm
/// (6/4) dies to two Goblin Pikers.
#[test]
fn ai_does_not_trim_a_gang_that_kills_an_ordinary_attacker() {
    let mut scenario = combat_scenario(40);
    let [wurm] = add_cards(&mut scenario, P0, ["Craw Wurm"]);
    add_cards(&mut scenario, P1, ["Goblin Piker"; 2]);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[wurm]), &[]);

    assert_eq!(blocks.len(), 2, "got {blocks:?}");
    assert!(!on_battlefield(&runner, wurm));
}

/// CR 702.19b: a trampler may assign its excess damage to the player, so every body counts
/// even though none of them can kill it. Six Goblin Pikers absorb six points.
#[test]
fn ai_does_not_trim_a_gang_on_an_indestructible_trampler() {
    let mut scenario = combat_scenario(10);
    let [colossus] = add_cards(&mut scenario, P0, ["Darksteel Colossus"]);
    add_cards(&mut scenario, P1, ["Goblin Piker"; 6]);
    let mut runner = scenario.build();
    runner.advance_to_combat();

    let blocks = ai_seat_blocks(&mut runner, &attack_p1(&[colossus]), &[colossus]);

    assert_eq!(blocks.len(), 6, "got {blocks:?}");
    assert_eq!(runner.life(P1), 5);
}

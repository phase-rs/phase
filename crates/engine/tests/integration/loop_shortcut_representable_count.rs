//! A loop-shortcut offer states only the repetitions whose life gains land in full (#10543).
//!
//! The engine stores life as `i32`. CR 119.3 sets no maximum, so the `i32` limit is an engine
//! limit, and settlement saturates at it rather than failing. Offer sizing is a separate bound:
//! a fresh offer states only the repetitions whose gains land in full at or below the limit, so
//! the count it names is the life it delivers. A take past that count, such as a restored
//! budget-only offer, still performs, and its life stops at the limit. (Energy and player counters
//! are `u32` and checked, and the take refuses their overflow; `analysis::headroom` bounds those.)
//!
//! The board is the one the issue measured, built from the real cards and driven through
//! `apply()` under `LoopDetectionMode::Interactive`:
//!
//! - Spike Feeder: "This creature enters with two +1/+1 counters on it. ... Remove a +1/+1
//!   counter from this creature: You gain 2 life."
//! - Archangel of Thune: "Lifelink ... Whenever you gain life, put a +1/+1 counter on each
//!   creature you control."
//!
//! Each repetition removes a counter for 2 life, and Archangel's trigger puts it back.

use super::support::shared_card_db;
use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::database::card_db::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, Effect};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// What one repetition gains: Spike Feeder's "You gain 2 life."
const GAIN_PER_REPETITION: i32 = 2;

/// The engine's own repetition budget (`MAX_SHORTCUT_CYCLES`), which an offer with room to spare
/// states.
const BUDGET: u32 = 1_000;

/// Activations driven before the loop must have been offered.
const ACTIVATION_CAP: usize = 6;

struct Board {
    runner: GameRunner,
    feeder: ObjectId,
    ability_index: usize,
}

fn board(life: i32, db: &CardDatabase, additional_cards: &[(PlayerId, &str, Zone)]) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, life);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Archangel of Thune", Zone::Battlefield, db);
    for &(player, name, zone) in additional_cards {
        scenario.add_real_card(player, name, zone, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    assert_eq!(
        runner.state().objects[&feeder]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(2),
        "reach guard: Spike Feeder entered with its two +1/+1 counters"
    );
    // "Remove a +1/+1 counter from this creature: You gain 2 life." — read off the real card.
    let ability_index = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|ability| {
            matches!(&*ability.effect, Effect::GainLife { .. })
                && matches!(ability.cost, Some(AbilityCost::RemoveCounter { .. }))
        })
        .expect("Spike Feeder's life-gain ability is on the real card");
    Board {
        runner,
        feeder,
        ability_index,
    }
}

/// Activates the life-gain ability and passes priority until the stack is empty again or an
/// offer stands.
fn activate_and_settle(board: &mut Board) {
    board
        .runner
        .act(GameAction::ActivateAbility {
            source_id: board.feeder,
            ability_index: board.ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Spike Feeder's life-gain ability is activatable");
    for _ in 0..20 {
        match &board.runner.state().waiting_for {
            WaitingFor::LoopShortcut { .. } => return,
            WaitingFor::Priority { .. } if board.runner.state().stack.is_empty() => return,
            _ => {}
        }
        board
            .runner
            .act(GameAction::PassPriority)
            .expect("each player may pass priority");
    }
}

/// Drives the loop by hand until it is offered, returning the offer's stated count and ceiling.
fn drive_to_offer(board: &mut Board) -> (IterationCount, u32) {
    for _ in 0..ACTIVATION_CAP {
        activate_and_settle(board);
        if let WaitingFor::LoopShortcut {
            proposer, schema, ..
        } = &board.runner.state().waiting_for
        {
            assert_eq!(*proposer, P0, "the loop's controller proposes it");
            return (schema.iteration_count.clone(), schema.deliverable_capacity);
        }
    }
    panic!(
        "the Spike Feeder + Archangel of Thune loop was never offered: {:?}",
        board.runner.state().waiting_for
    );
}

/// The repetitions that fit between `life` and `i32::MAX`.
fn representable_repetitions(life: i32) -> u32 {
    ((i32::MAX - life) / GAIN_PER_REPETITION) as u32
}

fn life(state: &GameState) -> i32 {
    state.players[0].life
}

/// Declares `count` for P0 and has P1 accept.
fn take(board: &mut Board, count: u32) {
    board
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        })
        .expect("P0 may declare the offered shortcut");
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "reach guard: the declaration opened the response window, got {:?}",
        board.runner.state().waiting_for
    );
    board
        .runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("P1's accept takes the shortcut");
}

#[test]
fn accepted_three_feeder_cycles_publish_only_archangels_outer_growth() {
    // Spike Feeder: "This creature enters with two +1/+1 counters on it.\n{2}, Remove a +1/+1 counter from this creature: Put a +1/+1 counter on target creature.\nRemove a +1/+1 counter from this creature: You gain 2 life."
    // Archangel of Thune: "Flying\nLifelink (Damage dealt by this creature also causes you to gain that much life.)\nWhenever you gain life, put a +1/+1 counter on each creature you control."
    let db = shared_card_db().expect("required Feeder/Archangel fixtures");
    let mut board = board(20, db, &[]);
    drive_to_offer(&mut board);
    board
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        })
        .unwrap();
    assert!(matches!(
        board.runner.state().waiting_for,
        WaitingFor::RespondToShortcut { .. }
    ));
    let before = board.runner.state().clone();
    let angel = *before
        .battlefield
        .iter()
        .find(|id| before.objects[id].name == "Archangel of Thune")
        .unwrap();
    let result = board
        .runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .unwrap();
    let after = board.runner.state();
    assert_eq!(life(after), life(&before) + 6);
    assert_eq!(
        after.objects[&board.feeder].counters(Reader::Outside),
        before.objects[&board.feeder].counters(Reader::Outside)
    );
    assert_eq!(
        after.objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        before.objects[&angel]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
            + 3
    );
    let p = before.objects[&angel].power(Reader::Outside).unwrap() + 3;
    let t = before.objects[&angel].toughness(Reader::Outside).unwrap() + 3;
    let glows: Vec<_> = result
        .events
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .filter(|e| e["data"]["kind"] == "BoundaryPresentation")
        .collect();
    assert_eq!(
        glows,
        vec![serde_json::json!({"type":"PowerToughnessChanged","data":{
            "object_id":angel,"incarnation":after.objects[&angel].incarnation,
            "kind":"BoundaryPresentation","power":p,"toughness":t,"power_delta":3,"toughness_delta":3
        }})]
    );
    assert!(after.stack.is_empty());
    assert!(matches!(after.waiting_for, WaitingFor::Priority { .. }));
}

#[test]
fn shortened_priority_state_skips_cosmetic_publication() {
    // Spike Feeder: "This creature enters with two +1/+1 counters on it.\n{2}, Remove a +1/+1 counter from this creature: Put a +1/+1 counter on target creature.\nRemove a +1/+1 counter from this creature: You gain 2 life."
    // Archangel of Thune: "Flying\nLifelink (Damage dealt by this creature also causes you to gain that much life.)\nWhenever you gain life, put a +1/+1 counter on each creature you control."
    // Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
    // Mountain: "{T}: Add {R}." supplies P1 a meaningful answer at the shortened place.
    use engine::game::engine::{apply, apply_as_current_for_simulation};
    use engine::game::perf_counters::{pt_publication_scans, reset_pt_publication_scans};

    let db = shared_card_db().expect("required Feeder/Archangel/Bolt/Mountain fixtures");
    let mut board = board(
        20,
        db,
        &[
            (P1, "Lightning Bolt", Zone::Hand),
            (P1, "Mountain", Zone::Battlefield),
        ],
    );
    let mountain = *board
        .runner
        .state()
        .battlefield
        .iter()
        .find(|id| {
            let object = &board.runner.state().objects[id];
            object.controller == P1 && object.name == "Mountain"
        })
        .unwrap();
    assert!(!board.runner.state().objects[&mountain].tapped);
    drive_to_offer(&mut board);
    board
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(3),
            template: None,
        })
        .unwrap();
    let before = board.runner.state().clone();
    assert!(matches!(&before.waiting_for,
        WaitingFor::RespondToShortcut { player, remaining_players, .. }
        if *player == P1 && remaining_players.is_empty()));
    let shorten = GameAction::RespondToShortcut {
        response: ShortcutResponse::Shorten { at_iteration: 1 },
    };
    assert!(
        engine::ai_support::legal_actions(&before).contains(&shorten),
        "the real response window issued this shortening"
    );
    let angel = *before
        .battlefield
        .iter()
        .find(|id| before.objects[id].name == "Archangel of Thune")
        .unwrap();
    let counters = |state: &GameState, id: ObjectId| {
        state.objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    };
    let feeder_counters = counters(&before, board.feeder);
    let angel_counters = counters(&before, angel);
    let f = i32::try_from(feeder_counters).unwrap();
    let a = i32::try_from(angel_counters).unwrap();
    // CR 122.1a + CR 613.4c: printed 0/0 and 3/4 plus actual counters are independent endpoints.
    assert_eq!(
        (
            before.objects[&board.feeder].power(Reader::Outside),
            before.objects[&board.feeder].toughness(Reader::Outside)
        ),
        (Some(f), Some(f))
    );
    assert_eq!(
        (
            before.objects[&angel].power(Reader::Outside),
            before.objects[&angel].toughness(Reader::Outside)
        ),
        (Some(3 + a), Some(4 + a))
    );
    let input = serde_json::to_value(&before).unwrap();
    let assert_cycle = |state: &GameState| {
        // CR 732.2c: one complete cycle ends at the shortening responder's priority.
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
        assert!(state.stack.is_empty());
        assert_eq!(life(state), life(&before) + 2);
        assert_eq!(counters(state, board.feeder), feeder_counters);
        assert_eq!(counters(state, angel), angel_counters + 1);
        assert_eq!(
            (
                state.objects[&board.feeder].power(Reader::Outside),
                state.objects[&board.feeder].toughness(Reader::Outside)
            ),
            (Some(f), Some(f))
        );
        assert_eq!(
            (
                state.objects[&angel].power(Reader::Outside),
                state.objects[&angel].toughness(Reader::Outside)
            ),
            (Some(4 + a), Some(5 + a))
        );
        for id in [board.feeder, angel] {
            assert_eq!(
                state.objects[&id].incarnation,
                before.objects[&id].incarnation
            );
        }
    };
    let glows = |events: &[engine::types::events::GameEvent]| -> Vec<serde_json::Value> {
        events
            .iter()
            .map(|event| serde_json::to_value(event).unwrap())
            .filter(|event| event["data"]["kind"] == "BoundaryPresentation")
            .collect()
    };

    reset_pt_publication_scans();
    let place = engine::ai_support::shortened_priority_state(&before, P1, &shorten)
        .expect("the actual AI helper reaches P1's shortened place");
    assert_eq!(
        pt_publication_scans(),
        0,
        "the actual helper must not publish"
    );
    assert_cycle(&place);
    let actions = engine::ai_support::legal_actions(&place);
    assert!(
        actions.contains(&GameAction::PassPriority),
        "the helper cleared the divergence latch"
    );
    assert!(
        engine::ai_support::has_meaningful_priority_action(&place, &actions),
        "P1 still has the real Bolt/Mountain answer"
    );
    assert_eq!(serde_json::to_value(&before).unwrap(), input);

    let mut simulated = before.clone();
    reset_pt_publication_scans();
    let scratch_result = apply_as_current_for_simulation(&mut simulated, shorten.clone()).unwrap();
    assert_cycle(&simulated);
    assert!(glows(&scratch_result.events).is_empty());
    assert_eq!(pt_publication_scans(), 0);

    let mut committed = before.clone();
    reset_pt_publication_scans();
    let result = apply(&mut committed, P1, shorten).unwrap();
    assert_cycle(&committed);
    assert!(
        pt_publication_scans() > 0,
        "the same board reaches the public publisher"
    );
    assert_eq!(
        glows(&result.events),
        vec![serde_json::json!({
            "type":"PowerToughnessChanged","data":{
                "object_id":angel,"incarnation":before.objects[&angel].incarnation,
                "kind":"BoundaryPresentation","power":4+a,"toughness":5+a,
                "power_delta":1,"toughness_delta":1
            }
        })]
    );
    assert_eq!(serde_json::to_value(&before).unwrap(), input);
}

/// Control: far from the limit, the offer states the engine's whole budget.
#[test]
fn a_loop_with_room_to_spare_is_offered_at_the_budget() {
    let Some(db) = shared_card_db() else { return };
    let mut board = board(20, db, &[]);
    let (count, capacity) = drive_to_offer(&mut board);
    assert_eq!(count, IterationCount::Fixed(BUDGET));
    assert_eq!(capacity, BUDGET);
}

/// The issue's first row: at `i32::MAX - 1498`, the loop used to be offered at the full budget,
/// +2000 life, and the accept was rejected with the response window left open. The offer now
/// states the representable repetitions, and taking it lands exactly on the limit.
#[test]
fn a_loop_near_the_life_limit_is_offered_at_its_representable_count() {
    let Some(db) = shared_card_db() else { return };
    let mut board = board(i32::MAX - 1498, db, &[]);
    let (count, capacity) = drive_to_offer(&mut board);
    let at_offer = life(board.runner.state());
    let representable = representable_repetitions(at_offer);
    assert!(
        representable < BUDGET,
        "reach guard: the budget does not fit ({representable} repetitions fit)"
    );
    assert_eq!(count, IterationCount::Fixed(representable));
    assert_eq!(capacity, representable);

    take(&mut board, representable);
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the take completed and handed priority back, got {:?}",
        state.waiting_for
    );
    assert_eq!(
        life(state),
        at_offer + GAIN_PER_REPETITION * representable as i32,
        "every offered repetition was performed"
    );
    assert!(
        life(state) > i32::MAX - GAIN_PER_REPETITION,
        "no further repetition would fit"
    );
}

/// A declaration one repetition past the representable count is refused at the declaration, not
/// accepted and then rejected at the take; the game returns to priority with life unchanged.
#[test]
fn a_declaration_past_the_representable_count_is_refused() {
    let Some(db) = shared_card_db() else { return };
    let mut board = board(i32::MAX - 1498, db, &[]);
    drive_to_offer(&mut board);
    let at_offer = life(board.runner.state());
    let over = representable_repetitions(at_offer) + 1;
    board
        .runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(over),
            template: None,
        })
        .expect("a refused declaration is handed back, not an error");
    let state = board.runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "the over-count declaration opened no response window, got {:?}",
        state.waiting_for
    );
    assert_eq!(life(state), at_offer, "nothing was performed");
}

/// The issue's second row: a few repetitions from the limit, the offer states exactly those.
#[test]
fn a_loop_a_few_repetitions_from_the_limit_states_those_repetitions() {
    let Some(db) = shared_card_db() else { return };
    for start in [i32::MAX - 18, i32::MAX - 10] {
        let mut board = board(start, db, &[]);
        let (count, capacity) = drive_to_offer(&mut board);
        let at_offer = life(board.runner.state());
        let representable = representable_repetitions(at_offer);
        assert!(representable >= 1, "reach guard: a repetition still fits");
        assert_eq!(count, IterationCount::Fixed(representable), "start {start}");
        assert_eq!(capacity, representable, "start {start}");
        take(&mut board, representable);
        assert_eq!(
            life(board.runner.state()),
            at_offer + GAIN_PER_REPETITION * representable as i32,
            "start {start}: the stated count was performed"
        );
    }
}

/// CR 732.2a + CR 119.3: an offer restored from a save written before the representable bound
/// existed decodes the engine budget in place of its capacity. Life stops at `i32::MAX` rather
/// than refusing the change, so no count is unrepresentable: the restored budget is a count the
/// take can perform, one repetition past the last that fits lands life on the limit, and the
/// representable count is still taken exactly.
#[test]
fn a_restored_budget_only_offer_saturates_life_past_the_limit() {
    let Some(db) = shared_card_db() else { return };
    let mut board = board(i32::MAX - 18, db, &[]);
    drive_to_offer(&mut board);
    let at_offer = life(board.runner.state());
    let representable = representable_repetitions(at_offer);
    assert!(
        (1..BUDGET).contains(&representable),
        "reach guard: some but not all of the budget fits ({representable})"
    );

    let mut legacy =
        serde_json::to_value(board.runner.state()).expect("the offer board serializes");
    let schema = legacy["waiting_for"]["data"]["schema"]
        .as_object_mut()
        .expect("the schema is an object");
    schema
        .remove("deliverable_capacity")
        .expect("the capacity was serialized before removal");
    schema.insert(
        "iteration_count".to_string(),
        serde_json::to_value(IterationCount::Fixed(BUDGET)).expect("a count serializes"),
    );
    let restored = serde_json::from_value::<engine::types::game_state::PersistedGameState>(legacy)
        .expect("a pre-field offer still decodes")
        .into_game_state()
        .expect("a pre-field offer satisfies the checked restore contract");
    let WaitingFor::LoopShortcut { schema, period, .. } = &restored.waiting_for else {
        panic!(
            "the restored offer survives, got {:?}",
            restored.waiting_for
        );
    };
    assert!(
        !period.is_empty(),
        "reach guard: the recorded road carries its period"
    );
    assert_eq!(
        schema.deliverable_capacity, BUDGET,
        "reach guard: the stripped capacity decodes the budget, which proves nothing"
    );

    let mut over = GameRunner::from_state(restored.clone());
    over.act(GameAction::DeclareShortcut {
        count: IterationCount::Fixed(representable + 1),
        template: None,
    })
    .expect("the over-count is a legal declaration");
    assert!(
        matches!(
            over.state().waiting_for,
            WaitingFor::RespondToShortcut { .. }
        ),
        "life saturates, so the over-count opens the response window, got {:?}",
        over.state().waiting_for
    );
    over.act(GameAction::RespondToShortcut {
        response: ShortcutResponse::Accept,
    })
    .expect("P1's accept takes the shortcut");
    assert_eq!(life(over.state()), i32::MAX, "life stops at the limit");

    let mut taken = Board {
        runner: GameRunner::from_state(restored),
        feeder: board.feeder,
        ability_index: board.ability_index,
    };
    take(&mut taken, representable);
    assert_eq!(
        life(taken.runner.state()),
        at_offer + GAIN_PER_REPETITION * representable as i32,
        "the representable count is still taken"
    );
}

/// CR 732.2a: an offer whose repetition statement is too large to publish still publishes its
/// count window, and a count other than the suggested one is declared through it and taken.
#[test]
fn an_offer_whose_statement_is_too_large_keeps_its_count_window() {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, submit_interaction,
    };
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::interaction::{
        InteractionAvailability, InteractionOpportunityResponse, InteractionResponse,
        InteractionResponseSpec, InteractionSessionId, InteractionShortcutCountSpec,
        InteractionShortcutDecision, InteractionSubmission, ViewerInteraction,
        MAX_INTERACTION_LIST_LEN,
    };
    use engine::types::mana::{ManaType, ManaUnit};

    // Secure the Wastes: "Create X 1/1 white Warrior creature tokens."
    let db = shared_card_db().expect("required Feeder/Archangel/Secure the Wastes fixtures");
    let mut board = board(20, db, &[(P0, "Secure the Wastes", Zone::Hand)]);
    let wastes = *board.runner.state().players[0]
        .hand
        .iter()
        .find(|id| board.runner.state().objects[id].name == "Secure the Wastes")
        .expect("Secure the Wastes is in P0's hand");
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, Vec::new());
    let state = board.runner.state_mut();
    state.add_mana_to_pool(P0, mana(ManaType::White));
    for _ in 0..100 {
        state.add_mana_to_pool(P0, mana(ManaType::Colorless));
    }
    board.runner.cast(wastes).x(100).resolve();

    assert_eq!(
        drive_to_offer(&mut board),
        (IterationCount::Fixed(BUDGET), BUDGET)
    );
    let at_offer = life(board.runner.state());
    let project = |state: &mut GameState| -> ViewerInteraction {
        bind_interaction_authority(state, InteractionSessionId("p0".to_string()))
            .expect("binds over the live offer");
        derive_viewer_interaction(state, &filter_state_for_viewer(state, P0), P0)
    };
    let shortcut = |view: &ViewerInteraction| {
        let Some(InteractionOpportunityResponse::Schema {
            spec: spec @ InteractionResponseSpec::Shortcut { .. },
            ..
        }) = view
            .opportunities
            .first()
            .map(|opportunity| &opportunity.response)
        else {
            panic!("P0 is offered a shortcut schema");
        };
        spec.clone()
    };

    let state = board.runner.state_mut();
    let WaitingFor::LoopShortcut { certificate, .. } = &state.waiting_for else {
        panic!("the loop is offered");
    };
    let stated = certificate.period_objects.clone();
    let sources: Vec<_> = (stated.sources.iter())
        .map(|id| state.objects[id].name.as_str())
        .collect();
    assert_eq!(sources, ["Spike Feeder", "Archangel of Thune"]);
    assert_eq!(
        stated.changes.len(),
        101,
        "Archangel of Thune and the 100 Warriors"
    );
    assert!(stated
        .changes
        .iter()
        .all(|changed| changed.object != board.feeder
            && changed.change
                == engine::analysis::resource::ObjectChange::Counters {
                    counter_type: CounterType::Plus1Plus1,
                    amount: 1,
                }));
    let InteractionResponseSpec::Shortcut { period, .. } = shortcut(&project(&mut state.clone()))
    else {
        unreachable!("a shortcut spec")
    };
    assert_eq!(period.map(|period| period.changes.len()), Some(101));

    // The offer's own measured entries, repeated past what one published list may carry.
    let WaitingFor::LoopShortcut { certificate, .. } = &mut state.waiting_for else {
        unreachable!("the loop is offered")
    };
    certificate.period_objects.changes = (stated.changes.iter().cycle())
        .take(MAX_INTERACTION_LIST_LEN + 1)
        .cloned()
        .collect();
    let view = project(state);
    assert_eq!(view.availability, InteractionAvailability::InputRequired);
    let InteractionResponseSpec::Shortcut { count, period, .. } = shortcut(&view) else {
        unreachable!("a shortcut spec")
    };
    assert_eq!(
        count,
        InteractionShortcutCountSpec::Fixed {
            min: 1,
            max: BUDGET,
            suggested: BUDGET,
        }
    );
    assert_eq!(period, None);
    let wire = |state: &GameState| serde_json::to_string(state).expect("a state serializes");
    assert!(wire(state).contains("period_objects"));
    for viewer in [
        filter_state_for_viewer(state, P0),
        filter_state_for_viewer(state, P1),
        engine::game::visibility::filter_state_for_unseated_viewer(state),
    ] {
        assert!(matches!(
            viewer.waiting_for,
            WaitingFor::LoopShortcut { .. }
        ));
        assert!(!wire(&viewer).contains("period_objects"));
    }

    submit_interaction(
        state,
        P0,
        InteractionSubmission {
            interaction_id: view.opportunities[0].interaction_id.clone(),
            response: InteractionResponse::Shortcut {
                decision: InteractionShortcutDecision::Fixed { iterations: 3 },
                pins: Vec::new(),
            },
        },
    )
    .expect("a count inside the window is accepted");
    let WaitingFor::RespondToShortcut { proposal, .. } = &state.waiting_for else {
        panic!("the declaration opened the response window");
    };
    assert_eq!(proposal.count, IterationCount::Fixed(3));
    board
        .runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("P1's accept takes the shortcut");
    assert_eq!(
        life(board.runner.state()),
        at_offer + 3 * GAIN_PER_REPETITION
    );
}

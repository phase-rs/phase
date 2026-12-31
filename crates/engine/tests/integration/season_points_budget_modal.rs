//! CR 700.2i — WOE "Season of …" pawprint points-budget modal cycle.
//!
//! Each Season sorcery reads "Choose up to five {P} worth of modes. You may
//! choose the same mode more than once." with three modes weighted
//! `{P}` / `{P}{P}` / `{P}{P}{P}`. The controller has a budget of 5 *points*;
//! each chosen mode (repeats allowed, CR 700.2d) costs its pawprint count, and
//! the SUM of the chosen modes' weights must be ≤ 5 (CR 700.2i).
//!
//! These tests drive the REAL card-data path (`add_real_card` + rehydrate, per
//! the `parser_fix_inert_until_data_regen` memory) — `from_oracle_text` would
//! re-parse and mask a stale data path. The pawprint budget is therefore an
//! end-to-end regression guard, not an AST-shape assertion.

use engine::game::ability_utils::{pawprint_budget_satisfied, validate_modal_indices};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ModalChoice;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

/// The pawprint `ModalChoice` parsed for a Season card, pulled from the spell
/// ability stored in the regenerated card database. Panics if the card has no
/// pawprint modal — that is exactly the parser-collection break this cycle
/// fixes, so a panic here is a meaningful failure.
fn season_modal(db: &engine::database::card_db::CardDatabase, name: &str) -> ModalChoice {
    let face = db
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("card '{name}' not found in CardDatabase"));
    // Spell-level modal metadata lives on `CardFace.modal` (the per-mode
    // `AbilityDefinition`s are stored in `face.abilities`).
    face.modal
        .clone()
        .filter(|m| !m.mode_pawprints.is_empty())
        .unwrap_or_else(|| panic!("card '{name}' has no pawprint modal"))
}

/// Fund `player`'s pool with enough mana to cast any Season card (two of a
/// color + four generic covers the most expensive cost in the cycle).
fn fund_season_pool(
    scenario: &mut GameScenario,
    player: engine::types::player::PlayerId,
    color: ManaType,
) {
    let mut pool = Vec::new();
    for _ in 0..2 {
        pool.push(ManaUnit::new(
            color,
            engine::types::identifiers::ObjectId(0),
            false,
            vec![],
        ));
    }
    for _ in 0..4 {
        pool.push(ManaUnit::new(
            ManaType::Colorless,
            engine::types::identifiers::ObjectId(0),
            false,
            vec![],
        ));
    }
    scenario.with_mana_pool(player, pool);
}

fn token_count(state: &engine::types::game_state::GameState, subtype: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state.objects.get(id).is_some_and(|obj| {
                obj.is_token
                    && obj
                        .card_types
                        .subtypes
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(subtype))
            })
        })
        .count()
}

/// Test 1 — the parser collects three pawprint modes and `max_choices` stays the
/// budget (5), UNCAPPED to `mode_count` (3). The pre-fix `build_modal_choice`
/// clamped 5 → 3 (`header.max_choices.min(mode_count)`); this assertion flips if
/// that clamp is restored.
#[test]
fn season_gathering_parses_three_pawprint_modes() {
    let Some(db) = load_db() else {
        return;
    };
    let modal = season_modal(db, "Season of Gathering");

    assert_eq!(modal.mode_count, 3, "three weighted modes");
    assert_eq!(
        modal.mode_pawprints,
        vec![1u8, 2, 3],
        "pawprint weights are {{P}}/{{P}}{{P}}/{{P}}{{P}}{{P}}"
    );
    assert_eq!(
        modal.max_choices, 5,
        "max_choices is the 5-point budget, NOT clamped to mode_count (the cap-bug fix)"
    );
    assert_eq!(
        modal.min_choices, 0,
        "\"up to five\" permits choosing zero modes"
    );
    assert!(
        modal.allow_repeat_modes,
        "\"you may choose the same mode more than once\""
    );
}

/// Test 2 — the budget counts {P}, not modes: the 1-point mode (Bold creates a
/// tapped Treasure) may be chosen FIVE times (Σ = 5 ≤ 5). All five resolve.
#[test]
fn season_bold_repeats_one_point_mode_five_times() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bold = scenario.add_real_card(P0, "Season of the Bold", Zone::Hand, db);
    fund_season_pool(&mut scenario, P0, ManaType::Red);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(bold).modes(&[0, 0, 0, 0, 0]).resolve();

    assert_eq!(
        token_count(outcome.state(), "Treasure"),
        5,
        "five {{P}} mode-0 selections create five Treasure tokens (budget is 5 {{P}}, not 3 modes)"
    );
}

/// Test 3 — Σ weight ≤ budget is enforced by `validate_modal_indices`. `[2,2]`
/// (Σ = 3+3 = 6) and `[2,0,0,0]` (Σ = 3+1+1+1 = 6) are rejected; `[2,0,0]`
/// (Σ = 3+1+1 = 5) is accepted.
#[test]
fn season_budget_blocks_overspend() {
    let Some(db) = load_db() else {
        return;
    };
    let modal = season_modal(db, "Season of Gathering");

    assert!(
        validate_modal_indices(&modal, &[2, 2], &[]).is_err(),
        "two 3-point modes total 6 {{P}} > budget 5"
    );
    assert!(
        validate_modal_indices(&modal, &[2, 0, 0, 0], &[]).is_err(),
        "3+1+1+1 = 6 {{P}} > budget 5"
    );
    assert!(
        validate_modal_indices(&modal, &[2, 0, 0], &[]).is_ok(),
        "3+1+1 = 5 {{P}} == budget 5 is legal"
    );
}

/// Test 4 — a mixed-weight selection resolves through the REAL pipeline (not
/// just header collection): Weaving `[0, 0]` draws two cards (mode 0 = "Draw a
/// card", weight 1, chosen twice, Σ = 2 ≤ 5). Asserts the mode BODY resolves to
/// a real `Effect` rather than `Unimplemented`.
#[test]
fn season_weaving_mode_body_resolves() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Stock the library so draws have cards to pull.
    for _ in 0..4 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let weaving = scenario.add_real_card(P0, "Season of Weaving", Zone::Hand, db);
    fund_season_pool(&mut scenario, P0, ManaType::Blue);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(weaving).modes(&[0, 0]).resolve();

    // `hand_drawn` is measured from the post-commit baseline (after the spell
    // left hand), so two draw modes yield a +2 delta.
    assert_eq!(
        outcome.hand_drawn(P0),
        2,
        "two weight-1 draw modes resolve as two real Draw effects (not Unimplemented)"
    );
}

/// Test 5 — declining all modes (empty selection) resolves cleanly as a no-op.
/// CR 700.2i + `min_choices == 0` permit choosing zero modes.
#[test]
fn season_decline_all_modes_resolves_noop() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let weaving = scenario.add_real_card(P0, "Season of Weaving", Zone::Hand, db);
    fund_season_pool(&mut scenario, P0, ManaType::Blue);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(weaving).modes(&[]).resolve();

    assert!(
        outcome.state().stack.is_empty(),
        "the spell resolves and leaves the stack with no modes chosen"
    );
    // No mode chosen → no draw, no other effect.
    assert_eq!(
        outcome.hand_drawn(P0),
        0,
        "declining all modes applies no effects"
    );
}

/// Test 6 — the AI candidate generator prunes pawprint sequences to budget-legal
/// ones. `[0,0,0,0,0]` (Σ = 5) is offered; any sequence with Σ > 5 is not.
#[test]
fn candidate_generator_respects_pawprint_budget() {
    let Some(db) = load_db() else {
        return;
    };
    let modal = season_modal(db, "Season of Gathering");

    // Drive the budget authority directly across the candidate space the
    // generator would enumerate, asserting the post-filter predicate the AI arm
    // applies.
    assert!(
        pawprint_budget_satisfied(&modal, &[0, 0, 0, 0, 0]),
        "five 1-point modes (Σ = 5) are budget-legal"
    );
    assert!(
        !pawprint_budget_satisfied(&modal, &[2, 2]),
        "two 3-point modes (Σ = 6) exceed the budget and must be pruned"
    );
    assert!(
        !pawprint_budget_satisfied(&modal, &[0, 0, 0, 0, 0, 0]),
        "six 1-point modes (Σ = 6) exceed the budget and must be pruned"
    );
}

/// The whole cycle parses as a pawprint budget modal with weights [1,2,3] and an
/// uncapped 5-point budget. Covers all five "Season of …" cards (the pattern
/// class, not a single card) and keeps Season of the Burrow in the fixture.
#[test]
fn whole_season_cycle_parses_as_pawprint_budget() {
    let Some(db) = load_db() else {
        return;
    };
    for name in [
        "Season of Gathering",
        "Season of Loss",
        "Season of the Bold",
        "Season of the Burrow",
        "Season of Weaving",
    ] {
        let modal = season_modal(db, name);
        assert_eq!(
            modal.mode_pawprints,
            vec![1u8, 2, 3],
            "{name}: weights [1,2,3]"
        );
        assert_eq!(modal.max_choices, 5, "{name}: 5-point budget, uncapped");
        assert_eq!(modal.mode_count, 3, "{name}: three modes");
        assert!(modal.allow_repeat_modes, "{name}: repeats allowed");
    }
}

#[test]
fn season_loss_draws_for_its_controllers_creature_death_only() {
    use engine::types::game_state::WaitingFor;

    let db = load_db().expect("Season of Loss fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Swamp", "Swamp"]);
    scenario.with_library_top(P1, &["Forest"]);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let memnite = scenario.add_real_card(P1, "Memnite", Zone::Battlefield, db);
    let loss = scenario.add_real_card(P0, "Season of Loss", Zone::Hand, db);
    fund_season_pool(&mut scenario, P0, ManaType::Black);

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // CR 608.2c + CR 700.4: Both creatures die before the draw mode counts deaths.
    let outcome = runner.cast(loss).modes(&[0, 1]).resolve();
    outcome.assert_zone(&[bears, memnite], Zone::Graveyard);
    outcome.assert_hand_drawn(P0, 1);
    outcome.assert_hand_drawn(P1, 0);
    assert_eq!(outcome.state().players[0].library.len(), 1);
    assert_eq!(outcome.state().players[1].library.len(), 1);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn season_weaving_copies_the_permanent_chosen_during_resolution() {
    use engine::types::{actions::GameAction, game_state::WaitingFor};

    let db = load_db().expect("Season of Weaving fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Season of Weaving", Zone::Hand, db);
    let artifact = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let creature = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Memnite", Zone::Battlefield, db);
    fund_season_pool(&mut scenario, P0, ManaType::Blue);
    let mut runner = scenario.build();

    // CR 115.10a + CR 608.2d: The copy recipient is a resolution choice.
    let committed = runner.cast(spell).modes(&[1]).commit();
    assert!(matches!(
        committed.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(committed
        .state()
        .stack
        .back()
        .unwrap()
        .ability()
        .unwrap()
        .targets
        .is_empty());
    let outcome = committed.resolve();
    let WaitingFor::ChooseFromZoneChoice {
        player,
        cards,
        count,
        ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "expected a resolution choice, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!((*player, *count), (P0, 1));
    assert_eq!(cards.len(), 2);
    assert!(cards.contains(&artifact) && cards.contains(&creature));
    runner
        .act(GameAction::SelectCards {
            cards: vec![artifact],
        })
        .unwrap();
    assert!(runner.state().stack.is_empty());
    let token_names: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|obj| obj.is_token && obj.zone == Zone::Battlefield)
        .map(|obj| obj.name.as_str())
        .collect();
    assert_eq!(token_names, ["Sol Ring"]);
}

fn advance_to_next_main(runner: &mut GameRunner) {
    use engine::types::{actions::GameAction, game_state::WaitingFor};

    let turn = runner.state().turn_number;
    for _ in 0..40 {
        if runner.state().turn_number > turn && runner.state().phase == Phase::PreCombatMain {
            return;
        }
        match runner.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().unwrap();
            }
            // CR 121.2d + CR 805.6a: The active team chooses its draw order.
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                runner
                    .act(GameAction::ChooseDrawStepPlayer {
                        player: candidates[0],
                    })
                    .unwrap();
            }
            ref prompt => panic!("unexpected prompt while advancing turns: {prompt:?}"),
        };
    }
    panic!("failed to reach the next turn's main phase");
}

#[test]
fn season_bold_delayed_damage_lasts_through_its_controllers_next_turn() {
    use engine::types::ability::{
        DelayedTriggerCondition, Effect, NextTurnExpiryBoundary, TargetRef, TurnGate,
        WheneverEventExpiry,
    };
    use engine::types::{actions::GameAction, game_state::WaitingFor};

    let db = load_db().expect("Season of the Bold fixture");
    let face = db.get_face_by_name("Season of the Bold").unwrap();
    assert!(matches!(
        face.abilities[2].effect.as_ref(),
        Effect::CreateDelayedTrigger {
            condition: DelayedTriggerCondition::WheneverEvent {
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    ends: NextTurnExpiryBoundary::End,
                    after: TurnGate::AfterCreationTurn,
                },
                ..
            },
            ..
        }
    ));
    assert_eq!(face.abilities[2].duration, None);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.with_library_top(P1, &["Forest", "Forest"]);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let bold = scenario.add_real_card(P0, "Season of the Bold", Zone::Hand, db);
    let memnite = scenario.add_real_card(P0, "Memnite", Zone::Hand, db);
    fund_season_pool(&mut scenario, P0, ManaType::Red);
    let mut runner = scenario.build();

    let outcome = runner.cast(bold).modes(&[2]).resolve();
    assert!(outcome.state().stack.is_empty());
    let creation_turn = outcome.state().turn_number;
    let assert_trigger = |runner: &GameRunner| {
        let [trigger] = runner.state().delayed_triggers.as_slice() else {
            panic!("expected the delayed damage trigger");
        };
        assert_eq!(trigger.controller, P0);
        assert!(matches!(
            trigger.condition,
            DelayedTriggerCondition::WheneverEvent {
                expiry: WheneverEventExpiry::UntilControllersNextTurn {
                    ends: NextTurnExpiryBoundary::End,
                    after: TurnGate::After(floor),
                },
                ..
            } if floor == creation_turn
        ));
    };
    assert_trigger(&runner);
    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, P1);
    assert_trigger(&runner);
    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().turn_number, creation_turn + 2);
    assert_trigger(&runner);

    let card_id = runner.state().objects[&memnite].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: memnite,
            card_id,
            targets: vec![],
            payment_mode: Default::default(),
        })
        .unwrap();
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected delayed damage target selection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].legal_targets, [TargetRef::Object(bears)]);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bears)],
        })
        .unwrap();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&memnite].zone, Zone::Battlefield);
    assert_trigger(&runner);

    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().delayed_triggers.is_empty());
}

#[test]
fn season_bold_delayed_damage_expires_after_its_controllers_shared_turn() {
    use engine::types::{
        ability::TargetRef, actions::GameAction, format::FormatConfig, game_state::WaitingFor,
        player::PlayerId,
    };

    let db = load_db().expect("Season of the Bold fixture");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let p2 = PlayerId(2);
    for player in [P0, P1, p2, PlayerId(3)] {
        scenario.with_library_top(player, &["Mountain", "Mountain"]);
    }
    let bears = scenario.add_real_card(p2, "Grizzly Bears", Zone::Battlefield, db);
    let other_bears = scenario.add_real_card(p2, "Grizzly Bears", Zone::Battlefield, db);
    let bold = scenario.add_real_card(P1, "Season of the Bold", Zone::Hand, db);
    let memnite = scenario.add_real_card(P1, "Memnite", Zone::Hand, db);
    let ornithopter = scenario.add_real_card(P1, "Ornithopter", Zone::Hand, db);
    fund_season_pool(&mut scenario, P1, ManaType::Red);
    let mut runner = scenario.build();

    let cast_as_teammate = |runner: &mut GameRunner, object_id| {
        let card_id = runner.state().objects[&object_id].card_id;
        engine::game::engine::apply(
            runner.state_mut(),
            P1,
            GameAction::CastSpell {
                object_id,
                card_id,
                targets: vec![],
                payment_mode: Default::default(),
            },
        )
        .unwrap();
    };

    // CR 805.4 + CR 805.5a: P1 can cast on the shared turn represented by P0.
    assert_eq!(runner.state().active_player, P0);
    cast_as_teammate(&mut runner, bold);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModeChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .unwrap();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bold].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let creation_turn = runner.state().turn_number;

    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, p2);
    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().turn_number, creation_turn + 2);
    cast_as_teammate(&mut runner, memnite);
    // CR 603.7d + CR 603.3d: The caster chooses the delayed ability's target.
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected delayed damage target selection");
    };
    assert_eq!(*player, P1);
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(bears)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .unwrap();
    runner.resolve_top();
    // CR 704.5g + CR 700.4: The damage destroys the 2/2 before Memnite resolves.
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&memnite].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());

    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, p2);
    // Capture this before the later cast so the cast itself still tests expiry.
    let expired_at_cleanup = runner.state().delayed_triggers.is_empty();
    advance_to_next_main(&mut runner);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().turn_number, creation_turn + 4);
    assert_eq!(runner.state().objects[&other_bears].zone, Zone::Battlefield);
    cast_as_teammate(&mut runner, ornithopter);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the later cast should not request delayed trigger targets"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only Ornithopter went on the stack"
    );
    runner.resolve_top();
    assert_eq!(runner.state().objects[&ornithopter].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    // CR 514.2: The delayed ability's duration ends in the next shared cleanup.
    assert!(expired_at_cleanup);
}

#[test]
fn season_gathering_grants_keywords_when_mandatory_counter_is_prohibited() {
    use engine::game::keywords::has_keyword;
    use engine::types::counter::CounterType;
    use engine::types::game_state::WaitingFor;
    use engine::types::keywords::Keyword;

    let db = load_db().expect("Season of Gathering fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let season = scenario.add_real_card(P0, "Season of Gathering", Zone::Hand, db);
    let keepers = scenario.add_real_card(P0, "Melira's Keepers", Zone::Battlefield, db);
    fund_season_pool(&mut scenario, P0, ManaType::Green);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(season).modes(&[0]).resolve();
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    let creature = &outcome.state().objects[&keepers];
    assert_eq!(
        creature
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(has_keyword(creature, &Keyword::Vigilance));
    assert!(has_keyword(creature, &Keyword::Trample));
}

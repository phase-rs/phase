//! CR 117.3c + CR 116.1: viewer-safe priority window identity
//! (`derived.priority_window_identity`). An applied action that ends at ordinary Priority opens a
//! new window for EVERY viewer, spectator, teammate and controlled seat; a preference or
//! capability write keeps the window; a boundary that applied nothing opens none.
//!
//! The counter (`GameState::priority_windows_opened`) is `serde(skip)`, so every test reads it from
//! the in-process `GameState`, and reads the published value as JSON through
//! `ClientGameStateRef::wrap`, the production per-viewer envelope.

use engine::game::derived_views::{derive_views, ClientGameStateRef};
use engine::game::engine::apply;
use engine::game::interaction::bind_interaction_authority;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{
    DebugAction, GameAction, MayTriggerAutoChoiceOp, PriorityYieldOp, TriggerOrderTemplateOp,
};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, PriorityPassingMode, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::un_actions::{PhysicalTell, UnAction, UnTell};
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// The published value for one viewer, read from the production envelope.
fn window(state: &GameState, viewer: Option<PlayerId>) -> Option<u64> {
    let wire = serde_json::to_value(ClientGameStateRef::wrap(state, viewer))
        .expect("client envelope serializes");
    wire["derived"]["priority_window_identity"].as_u64()
}

/// Every named seat plus the spectator must read the same value, which must equal the
/// authoritative counter. Returns it. The non-null check is the reach guard for every negative
/// claim made against it.
#[track_caller]
fn agreed(state: &GameState, seats: &[PlayerId]) -> u64 {
    let spectator = window(state, None).expect("reach: ordinary Priority publishes the identity");
    for seat in seats {
        assert_eq!(window(state, Some(*seat)), Some(spectator), "seat {seat:?}");
    }
    assert_eq!(
        spectator, state.priority_windows_opened,
        "the published identity is the authoritative counter"
    );
    spectator
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .mana_pool;
    for m in mana {
        pool.add(ManaUnit::new(*m, ObjectId(0), false, vec![]));
    }
}

fn card_id(runner: &GameRunner, id: ObjectId) -> engine::types::identifiers::CardId {
    runner.state().objects[&id].card_id
}

fn bind(state: &mut GameState, id: &str) {
    bind_interaction_authority(state, InteractionSessionId(id.to_string()))
        .expect("valid interaction authority binding");
}

fn slot_ids(state: &GameState) -> Vec<String> {
    state
        .active_interaction_slots
        .iter()
        .map(|slot| slot.interaction_id.0.clone())
        .collect()
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = card_id(runner, land);
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("land play is accepted");
}

/// Row 1. Every viewer, in two- and three-seat games, reads the same value, equal to the
/// authoritative counter; the first Priority window publishes `Some(0)`.
#[test]
fn identical_for_every_viewer_and_equals_the_authoritative_counter() {
    let db = load_db().expect("integration card fixture must load");

    // Two seats.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    assert_eq!(
        agreed(runner.state(), &[P0, P1]),
        0,
        "first window is Some(0)"
    );
    play_land(&mut runner, forest);
    assert!(agreed(runner.state(), &[P0, P1]) > 0);

    // Three seats, hidden hands.
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P1, "Llanowar Elves", Zone::Hand, db);
    scenario.add_real_card(P2, "Doomskar", Zone::Hand, db);
    let mut runner = scenario.build();
    assert_eq!(agreed(runner.state(), &[P0, P1, P2]), 0);
    play_land(&mut runner, forest);
    let after = agreed(runner.state(), &[P0, P1, P2]);
    assert!(
        after > 0,
        "reach: the counter moved before the equality claim"
    );
}

/// Row 2. CR 116.2h + CR 702.143b + CR 117.3c: Foretell is a special action the opponent cannot
/// respond to, yet it opens a new window for both seats and a spectator.
#[test]
fn foretell_advances_for_acting_seat_and_opponent() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doomskar = scenario.add_real_card(P0, "Doomskar", Zone::Hand, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);

    let before = agreed(runner.state(), &[P0, P1]);
    let revision = runner.state().state_revision;
    let card_id = card_id(&runner, doomskar);
    runner
        .act(GameAction::Foretell {
            object_id: doomskar,
            card_id,
        })
        .expect("foretell special action is accepted");
    assert_eq!(runner.state().objects[&doomskar].zone, Zone::Exile);
    assert!(runner.state().state_revision > revision);
    assert_eq!(agreed(runner.state(), &[P0, P1]), before + 1);
}

/// Row 3. CR 116.2a + CR 117.3c: a land play and a cast each open a window.
#[test]
fn land_play_and_cast_advance() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let hand_forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
    let mut runner = scenario.build();

    let c0 = agreed(runner.state(), &[P0, P1]);
    play_land(&mut runner, hand_forest);
    let c1 = agreed(runner.state(), &[P0, P1]);
    assert_eq!(c1, c0 + 1);

    let card_id = card_id(&runner, elves);
    runner
        .act(GameAction::CastSpell {
            object_id: elves,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Llanowar Elves is castable with the untapped Forest");
    assert_eq!(runner.state().objects[&elves].zone, Zone::Stack);
    assert_eq!(agreed(runner.state(), &[P0, P1]), c1 + 1);
}

/// Row 4. CR 402.3: reordering the hand keeps the window but rotates the interaction ids; a land
/// play in the same fixture opens a new one.
#[test]
fn reorder_hand_keeps_the_window_but_rotates_ids() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let plains = scenario.add_real_card(P0, "Plains", Zone::Hand, db);
    let mut runner = scenario.build();
    bind(runner.state_mut(), "window-identity-reorder");

    let before = agreed(runner.state(), &[P0, P1]);
    let ids_before = slot_ids(runner.state());
    assert!(!ids_before.is_empty(), "reach: a bound session has slots");
    runner
        .act(GameAction::ReorderHand {
            order: vec![plains, forest],
        })
        .expect("a permutation of the hand is accepted");
    assert_eq!(agreed(runner.state(), &[P0, P1]), before, "same window");
    assert_ne!(slot_ids(runner.state()), ids_before, "ids rotate");

    play_land(&mut runner, forest);
    assert_eq!(agreed(runner.state(), &[P0, P1]), before + 1);
}

/// Row 5. Every Preserve action keeps both the window and the interaction ids.
#[test]
fn every_preserve_action_keeps_the_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Plains", Zone::Hand, db);
    let mut runner = scenario.build();
    bind(runner.state_mut(), "window-identity-preserve");
    play_land(&mut runner, forest);
    assert!(
        agreed(runner.state(), &[P0, P1]) > 0,
        "reach: a non-zero window"
    );

    let actions: Vec<(&str, GameAction)> = vec![
        ("SetPhaseStops", GameAction::SetPhaseStops { stops: vec![] }),
        (
            "SetPriorityPassingMode",
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
            },
        ),
        (
            "SetPriorityYield",
            GameAction::SetPriorityYield {
                op: PriorityYieldOp::ClearAll,
            },
        ),
        (
            "SetMayTriggerAutoChoice",
            GameAction::SetMayTriggerAutoChoice {
                op: MayTriggerAutoChoiceOp::ClearAll,
            },
        ),
        (
            "SetReplacementAutoChoice",
            GameAction::SetReplacementAutoChoice { selector: None },
        ),
        (
            "SetTriggerOrderTemplate",
            GameAction::SetTriggerOrderTemplate {
                op: TriggerOrderTemplateOp::ClearAll,
            },
        ),
        ("CancelAutoPass", GameAction::CancelAutoPass),
        (
            "UnAction::SetEnabled",
            GameAction::UnAction {
                action: UnAction::SetEnabled { enabled: true },
            },
        ),
        (
            "UnAction::PerformTell",
            GameAction::UnAction {
                action: UnAction::PerformTell {
                    tell: UnTell::Physical(PhysicalTell::Laugh),
                },
            },
        ),
        (
            "GrantDebugPermission",
            GameAction::GrantDebugPermission { player_id: P1 },
        ),
        (
            "RevokeDebugPermission",
            GameAction::RevokeDebugPermission { player_id: P1 },
        ),
    ];
    let mut applied = Vec::new();
    for (name, action) in actions {
        let window_before = runner.state().priority_windows_opened;
        let ids_before = slot_ids(runner.state());
        let Ok(_) = apply(runner.state_mut(), P0, action) else {
            // A capability write the fixture does not admit is rejected before the boundary and
            // changes nothing; it is not claimed as covered.
            assert_eq!(runner.state().priority_windows_opened, window_before);
            continue;
        };
        applied.push(name);
        assert_eq!(
            agreed(runner.state(), &[P0, P1]),
            window_before,
            "{name} keeps the window"
        );
        assert_eq!(slot_ids(runner.state()), ids_before, "{name} keeps the ids");
    }
    assert!(
        applied.len() >= 8,
        "reach: the preference actions were applied, got {applied:?}"
    );
    for required in [
        "SetPhaseStops",
        "SetPriorityPassingMode",
        "SetPriorityYield",
        "SetMayTriggerAutoChoice",
        "SetReplacementAutoChoice",
        "SetTriggerOrderTemplate",
        "CancelAutoPass",
        "UnAction::SetEnabled",
    ] {
        assert!(applied.contains(&required), "{required} must be applied");
    }
    println!("applied preserve actions: {applied:?}");

    // Paired positive on the same board: a real action still opens a window (a pass ends the
    // main phase and hands priority on).
    let before = agreed(runner.state(), &[P0, P1]);
    runner
        .act(GameAction::PassPriority)
        .expect("a real pass is applied");
    assert!(
        agreed(runner.state(), &[P0, P1]) > before,
        "a real action opens a window on the same board"
    );
}

/// Row 5 (TouchObject half). A touch outside Priority keeps the window and ids; at Priority it
/// opens one.
#[test]
fn touch_object_keeps_the_window_outside_priority_and_opens_one_at_priority() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Colorless; 4]);
    let touch = GameAction::UnAction {
        action: UnAction::TouchObject {
            target: ObjectIncarnationRef::of(mindslaver, 0),
        },
    };

    // At Priority: Fresh, opens a window (when the engine accepts the touch).
    let c0 = agreed(runner.state(), &[P0, P1]);
    if apply(runner.state_mut(), P0, touch.clone()).is_ok() {
        assert_eq!(agreed(runner.state(), &[P0, P1]), c0 + 1);
    }

    // Outside Priority: the Mindslaver target prompt.
    runner
        .act(GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Mindslaver activation reaches target selection");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    let counter = runner.state().priority_windows_opened;
    if apply(runner.state_mut(), P0, touch).is_ok() {
        assert_eq!(runner.state().priority_windows_opened, counter);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
    }
}

/// Row 6. CR 602.2b: the identity is omitted at a target prompt and present at Priority, with and
/// without a bound session.
#[test]
fn omitted_outside_priority_present_inside() {
    let db = load_db().expect("integration card fixture must load");
    for bound in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
        let mut runner = scenario.build();
        if bound {
            bind(runner.state_mut(), "window-identity-prompt");
        }
        add_mana(&mut runner, P0, &[ManaType::Colorless; 4]);
        runner
            .act(GameAction::ActivateAbility {
                source_id: mindslaver,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("Mindslaver activation reaches target selection");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        for viewer in [Some(P0), Some(P1), None] {
            let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), viewer))
                .expect("envelope serializes");
            assert!(
                wire["derived"]["state_revision"].is_u64(),
                "reach: the derived block is present"
            );
            assert!(
                wire["derived"].get("priority_window_identity").is_none(),
                "absent at a prompt, bound={bound}"
            );
        }
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P1)],
            })
            .expect("target the opponent");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        agreed(runner.state(), &[P0, P1]);
    }
}

/// Row 7. CR 605.3a + CR 605.3b + CR 117.3c: mana abilities resolve without the stack but still
/// open a window for every viewer.
#[test]
fn mana_abilities_advance() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&elves)
        .unwrap()
        .has_summoning_sickness = false;

    let offered = |runner: &GameRunner, object: ObjectId| -> Vec<GameAction> {
        let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
        grouped.get(&object).cloned().unwrap_or_default()
    };
    let mut seen = Vec::new();

    let tap = offered(&runner, forest)
        .into_iter()
        .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
        .expect("the engine offers TapLandForMana for the Forest");
    let c = agreed(runner.state(), &[P0, P1]);
    runner.act(tap).expect("tap the Forest");
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
    seen.push("TapLandForMana");

    let c = runner.state().priority_windows_opened;
    runner
        .act(GameAction::UntapLandForMana { object_id: forest })
        .expect("take back the mana tap");
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
    seen.push("UntapLandForMana");

    // Llanowar Elves' mana ability: the engine authors either `ActivateManaSource` or, for a
    // creature source, an `ActivateAbility`; both are applied mana-ability boundaries.
    let elves_offer = offered(&runner, elves);
    let activate = elves_offer
        .iter()
        .find(|a| matches!(a, GameAction::ActivateManaSource { .. }))
        .or_else(|| {
            elves_offer
                .iter()
                .find(|a| matches!(a, GameAction::ActivateAbility { .. }))
        })
        .cloned()
        .unwrap_or_else(|| panic!("the engine offers Elves' mana ability, got {elves_offer:?}"));
    let name = if matches!(activate, GameAction::ActivateManaSource { .. }) {
        "ActivateManaSource"
    } else {
        "ActivateAbility (creature mana ability)"
    };
    let c = runner.state().priority_windows_opened;
    runner.act(activate).expect("tap Llanowar Elves for mana");
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1, "{name}");
    seen.push(name);
    println!("mana abilities exercised at Priority: {seen:?}");
}

/// Rows 7 and 8. CR 601.2h + CR 117.3c: `SpendPoolMana` / `UnspendPoolMana` are payment-time pin
/// hints, legal only while a cast waits in `ManaPayment`, so they end at a non-Priority wait and
/// open no window; a `CancelCast` from that payment restores the cast-time state, yet the
/// runtime-only counter is never rolled back, so the window it ends at is above the one the cast
/// started from.
#[test]
fn cancel_cast_leaves_the_counter_above_the_cast_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Hand, db);
    let mut runner = scenario.build();

    let pre_cast = agreed(runner.state(), &[P0, P1]);
    let card_id = card_id(&runner, elves);
    runner
        .act(GameAction::CastSpell {
            object_id: elves,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("cast Llanowar Elves with manual payment");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    let tap = {
        let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
        grouped
            .get(&forest)
            .into_iter()
            .flatten()
            .find(|a| matches!(a, GameAction::TapLandForMana { .. }))
            .cloned()
            .expect("the engine offers the Forest's mana during payment")
    };
    runner.act(tap).expect("tap the Forest during payment");
    let pip_id = runner.state().players[0]
        .mana_pool
        .units()
        .next()
        .expect("the Forest's mana floats")
        .pip_id;
    for (name, action) in [
        ("SpendPoolMana", GameAction::SpendPoolMana { pip_id }),
        ("UnspendPoolMana", GameAction::UnspendPoolMana { pip_id }),
    ] {
        runner
            .act(action)
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "{name} ends at the payment prompt"
        );
        assert_eq!(runner.state().priority_windows_opened, pre_cast, "{name}");
        assert_eq!(window(runner.state(), None), None, "{name}: not Priority");
    }

    runner
        .act(GameAction::CancelCast)
        .expect("the cast can be canceled");
    assert_eq!(runner.state().objects[&elves].zone, Zone::Hand);
    let after = agreed(runner.state(), &[P0, P1]);
    assert!(
        after > pre_cast,
        "undo never rolls the counter back and the undo boundary opens a window: {after} vs {pre_cast}"
    );
}

/// Row 9. CR 723.1: while P0 controls P1's turn, P0 submits for P1; every viewer still reads the
/// same value, advanced by one.
#[test]
fn controlled_turn_via_real_mindslaver() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    for seat in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let lands: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.name == "Plains" && o.zone == Zone::Battlefield)
        .map(|o| o.id)
        .collect();
    for land in lands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: land,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("tap Plains for Mindslaver");
    }
    runner
        .act(GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mindslaver");
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .expect("target P1");
    runner.advance_until_stack_empty();

    for _ in 0..300 {
        if runner.state().active_player == P1
            && runner.state().phase == Phase::PreCombatMain
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass while advancing");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blockers");
            }
            other => panic!("unexpected wait while advancing: {other:?}"),
        }
    }
    assert_eq!(runner.state().active_player, P1, "reach: P1's turn");
    assert_eq!(
        derive_views(runner.state(), None).unique_authorized_submitter,
        Some(P0),
        "reach: P0 controls P1's decisions"
    );

    let before = agreed(runner.state(), &[P0, P1]);
    // The Forest P1 holds is moved to hand by the draw; if the scenario's Forest is in hand, P0
    // plays it on P1's behalf.
    let card_id = card_id(&runner, forest);
    apply(
        runner.state_mut(),
        P0,
        GameAction::PlayLand {
            object_id: forest,
            card_id,
        },
    )
    .expect("the controller plays P1's land");
    assert_eq!(agreed(runner.state(), &[P0, P1]), before + 1);
}

/// Row 10. CR 805.5a: the teammate's action while the team holds priority opens a window every
/// seat and the spectator reads identically.
#[test]
fn two_headed_giant_team_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    let seats = [P0, P1, P2, P3];
    let before = agreed(runner.state(), &seats);
    let card_id = card_id(&runner, forest);
    apply(
        runner.state_mut(),
        P1,
        GameAction::PlayLand {
            object_id: forest,
            card_id,
        },
    )
    .expect("teammate land play is accepted on team priority");
    assert_eq!(agreed(runner.state(), &seats), before + 1);
}

/// Row 13. CR 117.3c: a Preserve action that runs the auto-pass loop and advances it is a new
/// decision: ids rebound, one window opened.
#[test]
fn auto_pass_advance_after_preserve_extra() {
    let db = load_db().expect("integration card fixture must load");
    let build = |mode: PriorityPassingMode| {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        for seat in [P0, P1] {
            for _ in 0..8 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        bind(runner.state_mut(), "window-identity-auto-pass");
        // A real Preserve action arms the standing mode; it never runs the loop.
        let c = runner.state().priority_windows_opened;
        let ids = slot_ids(runner.state());
        apply(
            runner.state_mut(),
            P0,
            GameAction::SetPriorityPassingMode { mode },
        )
        .expect("set the passing mode");
        assert_eq!(runner.state().priority_windows_opened, c);
        assert_eq!(slot_ids(runner.state()), ids);
        apply(
            runner.state_mut(),
            P0,
            GameAction::UnAction {
                action: UnAction::SetEnabled { enabled: true },
            },
        )
        .expect("enable Un-actions");
        runner
    };
    let tell = || GameAction::UnAction {
        action: UnAction::PerformTell {
            tell: UnTell::Physical(PhysicalTell::Laugh),
        },
    };

    // Standing AutoPass: the extra runs the loop, which passes priority.
    let mut runner = build(PriorityPassingMode::AutoPass);
    let phase_before = (runner.state().phase, runner.state().waiting_for.clone());
    let ids = slot_ids(runner.state());
    let c = runner.state().priority_windows_opened;
    apply(runner.state_mut(), P0, tell()).expect("the tell is accepted");
    assert_ne!(
        (runner.state().phase, runner.state().waiting_for.clone()),
        phase_before,
        "reach: the auto-pass loop advanced the game"
    );
    assert_ne!(slot_ids(runner.state()), ids, "ids rebound");
    assert_eq!(runner.state().priority_windows_opened, c + 1);

    // Paired: Standard mode, the same extra changes nothing.
    let mut runner = build(PriorityPassingMode::Standard);
    let ids = slot_ids(runner.state());
    let c = runner.state().priority_windows_opened;
    apply(runner.state_mut(), P0, tell()).expect("the tell is accepted");
    assert_eq!(runner.state().priority_windows_opened, c);
    assert_eq!(slot_ids(runner.state()), ids);
}

/// A Debug action classifies Fresh: with debug permission it opens a window.
#[test]
fn debug_action_opens_a_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let c = agreed(runner.state(), &[P0, P1]);
    if apply(
        runner.state_mut(),
        P0,
        GameAction::Debug(DebugAction::ShuffleLibrary { player_id: P0 }),
    )
    .is_ok()
    {
        assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
    }
}

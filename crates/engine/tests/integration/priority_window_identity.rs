//! Viewer-safe priority window identity (`derived.priority_window_identity`), a
//! presentation identity rather than a rules fact. The rules authorities for the boundaries that
//! open a window are CR 117.3c (after a cast, activation or special action), CR 117.3d (after a
//! pass) and CR 800.4a (a departing player who held priority). An applied action that ends at ordinary Priority opens a
//! new window for EVERY viewer, spectator, teammate and controlled seat; a preference or
//! capability write that moves no decision keeps the window; a boundary that applied nothing
//! opens none.
//!
//! The counter (`GameState::priority_windows_opened`) is `serde(skip)`, so every test reads it from
//! the in-process `GameState`, and reads the published value as JSON through
//! `ClientGameStateRef::wrap`, the production per-viewer envelope.

use engine::game::derived_views::{derive_filtered_views, derive_views, ClientGameStateRef};
use engine::game::engine::apply;
use engine::game::interaction::bind_interaction_authority;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::TargetRef;
use engine::types::actions::{
    DebugAction, GameAction, MayTriggerAutoChoiceOp, PriorityYieldOp, TriggerOrderTemplateOp,
};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, CastPaymentMode, GameState, PriorityPassingMode, TurnBoundary, WaitingFor,
};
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

/// Vile Bile (Unhinged), verbatim Oracle text.
const VILE_BILE: &str =
    "Whenever a player's skin or fingernail touches this creature, that player loses 2 life.";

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

/// Row 5. Every Preserve action keeps both the window and the interaction ids. All eleven are
/// applied (none is skipped on rejection): the fixture enables the Sandbox so the host may
/// grant and revoke debug permission, and the Un-action write precedes the tell.
#[test]
fn every_preserve_action_keeps_the_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    scenario.add_real_card(P0, "Plains", Zone::Hand, db);
    let mut runner = scenario.build();
    bind(runner.state_mut(), "window-identity-preserve");
    // The host (P0) may grant and revoke debug permission only in a Sandbox game.
    runner.state_mut().format_config.allow_debug_actions = true;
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
                boundary: None,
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
    let expected = actions.len();
    assert_eq!(expected, 11, "all eleven Preserve actions are listed");
    let mut applied = Vec::new();
    for (name, action) in actions {
        let window_before = runner.state().priority_windows_opened;
        let ids_before = slot_ids(runner.state());
        apply(runner.state_mut(), P0, action)
            .unwrap_or_else(|e| panic!("{name} must be applied, not rejected: {e:?}"));
        applied.push(name);
        assert_eq!(
            agreed(runner.state(), &[P0, P1]),
            window_before,
            "{name} keeps the window"
        );
        assert_eq!(slot_ids(runner.state()), ids_before, "{name} keeps the ids");
    }
    assert_eq!(applied.len(), expected, "every action was applied");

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

/// Row 5 (TouchObject half). Vile Bile (Unhinged, "Whenever a player's skin or fingernail touches
/// this creature, that player loses 2 life.") has a functioning touch trigger, so a touch is
/// accepted: at Priority it is Fresh and opens a window; outside Priority (a Mindslaver target
/// prompt) it only parks its trigger and keeps the window and the prompt.
#[test]
fn touch_object_keeps_the_window_outside_priority_and_opens_one_at_priority() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    // The printed body is 2.5/2.5, which the engine cannot represent (a `Variable` toughness
    // dies to state-based actions as soon as it is touched); the fixture body is 2/2 and the
    // touch ability is verbatim.
    let bile = scenario
        .add_creature_from_oracle(P0, "Vile Bile", 2, 2, VILE_BILE)
        .id();
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Colorless; 4]);
    apply(
        runner.state_mut(),
        P0,
        GameAction::UnAction {
            action: UnAction::SetEnabled { enabled: true },
        },
    )
    .expect("opt in to Un-actions");
    let incarnation = runner.state().objects[&bile].incarnation;
    let touch = GameAction::UnAction {
        action: UnAction::TouchObject {
            target: ObjectIncarnationRef::of(bile, incarnation),
        },
    };

    // At Priority: Fresh, opens a window.
    let c0 = agreed(runner.state(), &[P0, P1]);
    apply(runner.state_mut(), P0, touch.clone()).expect("the touch of Vile Bile is accepted");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the touch ended at ordinary Priority"
    );
    assert_eq!(agreed(runner.state(), &[P0, P1]), c0 + 1);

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
    apply(runner.state_mut(), P0, touch)
        .expect("a touch outside Priority is accepted and parks its trigger");
    assert_eq!(runner.state().priority_windows_opened, counter);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the prompt stands"
    );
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

/// Row 7. CR 605.3a + CR 605.3b + CR 117.3c: activating a mana ability is an activation, so a
/// mana ability that resolves without the stack still opens a window for every viewer.
#[test]
fn mana_abilities_advance() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let elves = scenario.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    // Wall of Roots ("Put a -0/-1 counter on this creature: Add {G}. Activate only once each
    // turn.") is a non-land mana source the engine offers as `ActivateManaSource`.
    let wall = scenario.add_real_card(P0, "Wall of Roots", Zone::Battlefield, db);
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

    // Wall of Roots: the engine offers `ActivateManaSource` for it at Priority.
    let selection =
        engine::game::mana_sources::activatable_mana_source_selections(runner.state(), P0)
            .into_iter()
            .find(|selection| selection.source.object_id == wall)
            .expect("the engine offers Wall of Roots as an activatable mana source");
    let c = runner.state().priority_windows_opened;
    runner
        .act(GameAction::ActivateManaSource { selection })
        .expect("activate Wall of Roots for mana");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        agreed(runner.state(), &[P0, P1]),
        c + 1,
        "ActivateManaSource"
    );
    seen.push("ActivateManaSource");

    // Llanowar Elves' mana ability: taken as `ActivateManaSource` when the engine offers that for
    // the creature, otherwise as the `ActivateAbility` it does offer; the recorded name says which.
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

/// Rows 7 and 8. CR 601.2h: `SpendPoolMana` / `UnspendPoolMana` are payment-time pin hints, legal
/// only while a cast waits in `ManaPayment`, so they end at a non-Priority wait and open no
/// window; a `CancelCast` from that payment restores the cast-time state, yet the runtime-only
/// counter is never rolled back, so the window it ends at is above the one the cast started from.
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
    assert_eq!(
        runner.state().priority_windows_opened,
        pre_cast,
        "a mana tap during payment ends at the payment prompt and opens no window"
    );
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

/// Rows 7 and 8 (completion). CR 601.2h: the pool-pin hints end at the payment prompt, so the
/// boundary that completes the payment is the one that lands at Priority (the cast spell on the
/// stack): it advances exactly once, from the window the cast started in.
#[test]
fn completing_a_manual_payment_advances_exactly_once() {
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
    assert_eq!(runner.state().priority_windows_opened, pre_cast);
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
    for action in [
        GameAction::SpendPoolMana { pip_id },
        GameAction::UnspendPoolMana { pip_id },
    ] {
        runner.act(action).expect("a pin hint during payment");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        assert_eq!(runner.state().priority_windows_opened, pre_cast);
    }

    runner
        .act(GameAction::PassPriority)
        .expect("passing confirms the manual payment");
    assert_eq!(runner.state().objects[&elves].zone, Zone::Stack);
    assert_eq!(
        agreed(runner.state(), &[P0, P1]),
        pre_cast + 1,
        "the completion that lands at Priority advances once"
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

/// Row 13. CR 117.3d: a Preserve action that runs the auto-pass loop and advances it (the loop
/// passes priority for the player) is a new decision: ids rebound, one window opened.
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
        engine::game::engine::select_priority_passing_mode(runner.state_mut(), P0, mode)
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

/// Row 13 (debug-permission writes). The same standing-AutoPass fixture: GrantDebugPermission and
/// RevokeDebugPermission are Preserve writes that run the auto-pass loop like any other
/// non-exempt action, so the loop advances the game and the boundary is a new decision: ids
/// rebound, one window opened each.
#[test]
fn debug_permission_writes_under_standing_auto_pass_advance_once() {
    let db = load_db().expect("integration card fixture must load");
    for (name, action) in [
        (
            "GrantDebugPermission",
            GameAction::GrantDebugPermission { player_id: P1 },
        ),
        (
            "RevokeDebugPermission",
            GameAction::RevokeDebugPermission { player_id: P1 },
        ),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        for seat in [P0, P1] {
            for _ in 0..8 {
                scenario.add_real_card(seat, "Plains", Zone::Library, db);
            }
        }
        let mut runner = scenario.build();
        bind(runner.state_mut(), "window-identity-debug-auto-pass");
        runner.state_mut().format_config.allow_debug_actions = true;
        engine::game::engine::select_priority_passing_mode(
            runner.state_mut(),
            P0,
            PriorityPassingMode::AutoPass,
        )
        .expect("set the passing mode");
        let phase_before = (runner.state().phase, runner.state().waiting_for.clone());
        let ids = slot_ids(runner.state());
        let c = runner.state().priority_windows_opened;
        apply(runner.state_mut(), P0, action).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        assert_ne!(
            (runner.state().phase, runner.state().waiting_for.clone()),
            phase_before,
            "{name}: reach: the auto-pass loop advanced the game"
        );
        assert_ne!(slot_ids(runner.state()), ids, "{name}: ids rebound");
        assert_eq!(runner.state().priority_windows_opened, c + 1, "{name}");
    }
}

/// Row 106. CR 117.3d: arming an auto-pass at Priority is Fresh; the armed loop passes priority
/// for the player, and the boundary it ends at opens exactly one window even though it crosses
/// several.
#[test]
fn arming_auto_pass_opens_one_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    for seat in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    bind(runner.state_mut(), "window-identity-arm-auto-pass");
    let phase_before = (runner.state().phase, runner.state().waiting_for.clone());
    let c = agreed(runner.state(), &[P0, P1]);
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
                first_pass: Default::default(),
            },
        },
    )
    .expect("arming auto-pass at Priority is accepted");
    assert_ne!(
        (runner.state().phase, runner.state().waiting_for.clone()),
        phase_before,
        "reach: the armed loop advanced the game"
    );
    assert_eq!(
        runner.state().priority_windows_opened,
        c + 1,
        "a boundary that crosses several windows increments once"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
}

/// A Hidden-information prompt (Opt: "Scry 1. Draw a card.") advances nothing; the Priority that
/// follows it counts once. CR 117.3c: casting Opt opens a window; CR 117.3d: each pass hands
/// priority on; CR 117.4: when all players pass in succession, Opt resolves into the Scry prompt.
#[test]
fn hidden_information_prompt_advances_nothing_and_the_priority_after_it_counts_once() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
    for seat in [P0, P1] {
        for _ in 0..8 {
            scenario.add_real_card(seat, "Plains", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    let before_cast = agreed(runner.state(), &[P0, P1]);
    let card_id = card_id(&runner, opt);
    runner
        .act(GameAction::CastSpell {
            object_id: opt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Opt is castable with the untapped Island");
    assert_eq!(agreed(runner.state(), &[P0, P1]), before_cast + 1);
    runner
        .act(GameAction::PassPriority)
        .expect("the caster passes");
    let at_opponent = agreed(runner.state(), &[P0, P1]);
    runner
        .act(GameAction::PassPriority)
        .expect("the opponent passes and Opt resolves");
    let WaitingFor::ScryChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "reach: Opt resolves into its Scry prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        runner.state().priority_windows_opened,
        at_opponent,
        "the hidden-information prompt advances nothing"
    );
    for viewer in [Some(P0), Some(P1), None] {
        assert_eq!(window(runner.state(), viewer), None, "{viewer:?}: a prompt");
    }

    runner
        .act(GameAction::SelectCards { cards })
        .expect("answer the Scry");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        agreed(runner.state(), &[P0, P1]),
        at_opponent + 1,
        "the Priority that follows the prompt counts once"
    );
}

/// The transport constructor (`ClientGameStateRef::wrap_filtered`, as called by engine-wasm and
/// phase-server) takes `(authoritative, filtered, viewer)`: the identity must come from the
/// authoritative counter, because the viewer projection clones the state with the counter zeroed.
/// A swapped-argument call site would publish the projection's zero.
#[test]
fn the_filtered_transport_constructor_reads_the_authoritative_counter() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db);
    let mut runner = scenario.build();
    play_land(&mut runner, forest);
    let counter = runner.state().priority_windows_opened;
    assert!(counter > 0, "reach: a non-zero counter");

    for viewer in [Some(P0), Some(P1), None] {
        let filtered = match viewer {
            Some(seat) => filter_state_for_viewer(runner.state(), seat),
            None => filter_state_for_unseated_viewer(runner.state()),
        };
        assert_eq!(
            filtered.priority_windows_opened, 0,
            "{viewer:?}: reach: the projection's own counter is zero, so reading it would be wrong"
        );
        assert_eq!(
            derive_filtered_views(runner.state(), &filtered, viewer).priority_window_identity,
            Some(counter),
            "{viewer:?}: derive_filtered_views"
        );
        let wire = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            runner.state(),
            &filtered,
            viewer,
        ))
        .expect("filtered envelope serializes");
        assert_eq!(
            wire["derived"]["priority_window_identity"].as_u64(),
            Some(counter),
            "{viewer:?}: wrap_filtered"
        );
    }
}

/// A Debug action classifies Fresh: with debug mode on (and no restricting permission set) it is
/// applied, ends at Priority, and opens a window.
#[test]
fn debug_action_opens_a_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Plains", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().debug_mode = true;
    let c = agreed(runner.state(), &[P0, P1]);
    apply(
        runner.state_mut(),
        P0,
        GameAction::Debug(DebugAction::ShuffleLibrary { player_id: P0 }),
    )
    .expect("a Debug action is accepted with debug mode on");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "reach: the Debug action ended at Priority"
    );
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
}

/// 2HG board shared by the teammate-arming rows: P0 (active) holds the team's Priority at
/// precombat main with a Forest, P1 is the teammate, P2/P3 the opposing team.
fn team_priority_runner(db: &engine::database::card_db::CardDatabase) -> GameRunner {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner
}

fn arm_until_end_of_turn() -> GameAction {
    GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    }
}

/// F1. CR 805.5b + CR 117.3d: a teammate arming Auto-pass while the holder is on Full Control
/// records no pass, so the write is a private preference and publishes no new decision to any
/// viewer; the interaction ids still rebind. The pass it later causes does open a window (T2 is
/// the proof that an actual pass advances).
#[test]
fn teammate_arming_auto_pass_under_full_control_keeps_the_identity() {
    let db = load_db().expect("integration card fixture must load");
    let mut runner = team_priority_runner(db);
    bind(runner.state_mut(), "window-identity-teammate-arm");
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P0 enables Full Control");
    let seats = [P0, P1, P2, P3];
    let before = agreed(runner.state(), &seats);
    let ids = slot_ids(runner.state());
    let revision = runner.state().state_revision;
    let phase = runner.state().phase;

    apply(runner.state_mut(), P1, arm_until_end_of_turn())
        .expect("a teammate may arm Auto-pass on the team's window");

    // Reach guards: the write landed, nothing public moved, and the opposing seats and the
    // spectator really cannot see the preference.
    assert!(
        runner.state().auto_pass.contains_key(&P1),
        "P1's preference is stored"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(!runner.state().priority_passes.contains(&P1));
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().phase, phase);
    assert!(filter_state_for_viewer(runner.state(), P2)
        .auto_pass
        .is_empty());
    assert!(filter_state_for_unseated_viewer(runner.state())
        .auto_pass
        .is_empty());
    // The identity is stable for every seat and the spectator; the ids still rebound.
    assert_eq!(agreed(runner.state(), &seats), before);
    assert!(runner.state().state_revision > revision);
    assert_ne!(slot_ids(runner.state()), ids, "ids rebind separately");

    // Positive sibling: once P0 hands priority on, P1's standing preference passes for P1 and
    // the pass opens a window for every viewer. In 2HG the loop stops at the opposing team's
    // window, so the step does not move.
    apply(
        runner.state_mut(),
        P0,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::Standard,
            boundary: None,
        },
    )
    .expect("P0 returns to Standard");
    assert_eq!(agreed(runner.state(), &seats), before);
    apply(runner.state_mut(), P0, GameAction::PassPriority).expect("P0 passes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    assert!(runner.state().priority_passes.contains(&P0));
    assert!(runner.state().priority_passes.contains(&P1));
    assert_eq!(agreed(runner.state(), &seats), before + 1);
}

/// F1. CR 117.3d: the holder arming Auto-pass at its own window passes for itself through the
/// reducer, handing priority on, even though the loop then stops at the next holder; that pass is
/// a new decision for every viewer, so the write opens exactly one window.
#[test]
fn holder_arming_hands_priority_on_and_opens_one_window_without_the_loop() {
    let db = load_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let mut runner = scenario.build();
    bind(runner.state_mut(), "window-identity-holder-arm");
    let c = agreed(runner.state(), &[P0, P1]);
    let phase = runner.state().phase;

    apply(runner.state_mut(), P0, arm_until_end_of_turn()).expect("the holder arms Auto-pass");

    // Reach guards: P0's own pass is recorded and P1 (no preference) now holds a real window,
    // so the loop did not drive the game further.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(runner.state().priority_passes.contains(&P0));
    assert_eq!(runner.state().phase, phase);
    assert_eq!(runner.state().priority_windows_opened, c + 1);
    assert_eq!(agreed(runner.state(), &[P0, P1]), c + 1);
}

/// F1 decision (pinned). CR 805.5b: a teammate arming Auto-pass while the holder is NOT on Full
/// Control records the teammate's own individual pass, which is public state, so the write opens
/// one window for every viewer (the same as an explicit teammate PassPriority).
#[test]
fn teammate_arming_without_full_control_records_a_public_pass_and_opens_one_window() {
    let db = load_db().expect("integration card fixture must load");
    let mut runner = team_priority_runner(db);
    bind(runner.state_mut(), "window-identity-teammate-arm-pass");
    let seats = [P0, P1, P2, P3];
    let before = agreed(runner.state(), &seats);

    apply(runner.state_mut(), P1, arm_until_end_of_turn())
        .expect("a teammate may arm Auto-pass on the team's window");

    assert!(
        runner.state().priority_passes.contains(&P1),
        "reach: P1's own pass is recorded"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(agreed(runner.state(), &seats), before + 1);
}

//! Issue #10763: a game paused on the target prompt of a fixed-direction P/T
//! change (CR 601.2c announcement, CR 613.4c layer 7c modification) survives
//! save and restore through the production persistence authority, then
//! resolves on the chosen target (CR 608.2c), creating an until-end-of-turn
//! -2/-2 effect on that creature (CR 611.2a).
//!
//! The prompt's slot carries `TargetEffectDetail::Modification`, which used to
//! serialize with a duplicate `"type"` key and fail to decode on restore.
//!
//! Oracle text (Scryfall-verified): Disfigure. Hill Giant and Grizzly Bears are
//! vanilla.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, GameState, PersistedGameState, PersistedRestoreFinalization,
    TargetEffectDetail, WaitingFor,
};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const DISFIGURE: &str = "Target creature gets -2/-2 until end of turn.";

/// The two steps of `engine-wasm`'s `serialize_trusted_game_state`.
fn save(state: &mut GameState) -> String {
    state.capture_rng_word_pos();
    serde_json::to_string(&PersistedGameState::capture(state.clone())).expect("state serializes")
}

/// The `engine-wasm` restore sequence: text decoded through `serde_json::Value`
/// (where a duplicate key collapses to its last value), then the persisted
/// admission and finalization.
fn restore(text: &str) -> GameState {
    let value: serde_json::Value = serde_json::from_str(text).expect("save is valid JSON");
    serde_json::from_value::<PersistedGameState>(value)
        .expect("persisted state decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("persisted state is admissible")
        .finalize_after_rehydration(|_| Ok(()))
        .expect("restored state is publishable")
}

#[test]
fn disfigure_target_prompt_survives_save_and_restore_and_resolves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Black);
    let disfigure = scenario
        .add_spell_to_hand_from_oracle(P0, "Disfigure", true, DISFIGURE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 0,
        })
        .id();
    // Two legal targets, so the cast pauses on a real prompt rather than
    // auto-selecting, and the restored prompt must bind the chosen one.
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&disfigure].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: disfigure,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Disfigure");

    // Reach guard: the save carries a directional P/T slot, not `None`.
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Disfigure must pause on its target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1, "Disfigure has one target slot");
    assert_eq!(target_slots[0].effect_kind, EffectKind::Pump);
    assert_ne!(
        target_slots[0].effect_detail,
        TargetEffectDetail::None,
        "a fixed -2/-2 slot carries its direction"
    );
    for creature in [giant, bears] {
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(creature)),
            "both creatures are legal targets"
        );
    }

    let saved_text = save(runner.state_mut());
    let saved_waiting_for = runner.state().waiting_for.clone();
    let restored = restore(&saved_text);
    assert_eq!(
        restored.waiting_for, saved_waiting_for,
        "the restored prompt is the saved prompt"
    );

    let mut runner = GameRunner::from_state(restored);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(giant)),
        })
        .expect("choose Hill Giant on the restored prompt");

    // Bounded: two passes resolve Disfigure.
    for _ in 0..8 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority while Disfigure resolves");
    }

    let state = runner.state();
    assert!(state.stack.is_empty(), "Disfigure resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "resolution completed to priority, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&disfigure].zone, Zone::Graveyard);
    // CR 613.4c: -2/-2 applies to the chosen creature's power and toughness.
    assert_eq!(state.objects[&giant].power(Reader::Outside), Some(1));
    assert_eq!(state.objects[&giant].toughness(Reader::Outside), Some(1));
    // The untargeted creature is unchanged.
    assert_eq!(state.objects[&bears].power(Reader::Outside), Some(2));
    assert_eq!(state.objects[&bears].toughness(Reader::Outside), Some(2));
}

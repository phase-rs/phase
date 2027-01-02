use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::game_object::{DisplayIdentity, GameObject};
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, intrinsic_copiable_values, printed_ref_from_face,
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card::TokenImageRef;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, CopiedCardData, GameState, PersistedGameState,
    PersistedRestoreFinalization, ReplacementCandidateSummary, ReplacementChoiceKind, ShardChoice,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::zones::Zone;
use serde_json::Value;

const LYNX: &str = "Steppe Lynx";
const BEARS: &str = "Grizzly Bears";
const BROODMASTER: &str = "Hydra Broodmaster";
const CLONE: &str = "Clone";
const DELVER: &str = "Delver of Secrets";
const ABERRATION: &str = "Insectile Aberration";

fn db() -> &'static Arc<CardDatabase> {
    static DB: LazyLock<Arc<CardDatabase>> =
        LazyLock::new(|| Arc::new(CardDatabase::from_integration_fixture_cached().unwrap()));
    &DB
}

fn scenario_at(phase: Phase, blue_mana: usize) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase).with_mana_pool(
        P0,
        (0..blue_mana)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn build(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    install_card_db(runner.state_mut(), Arc::clone(db()));
    runner
}

fn save(runner: &GameRunner) -> Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()
}

#[derive(PartialEq, Eq)]
enum CopySaveFormat {
    Stamped,
    PreStamp,
}

fn reload_copy(
    mut saved: Value,
    recipient: ObjectId,
    base: &str,
    live: &str,
    format: CopySaveFormat,
) -> GameRunner {
    if format == CopySaveFormat::PreStamp {
        saved
            .as_object_mut()
            .unwrap()
            .remove("block_history_format");
        let board = &mut saved["state"];
        board["resolution_state_version"] = Value::from(3);
        for object in board["objects"].as_object_mut().unwrap().values_mut() {
            object.as_object_mut().unwrap().remove("layer1_copy_effect");
        }
        // v0.97.0 persisted the same per-recipient CopyValues effect and
        // flat display fields, but had no token_art field in the effect.
        for effect in board["transient_continuous_effects"]
            .as_array_mut()
            .unwrap()
        {
            for modification in effect["modifications"].as_array_mut().unwrap() {
                if modification["type"] == "CopyValues" {
                    modification.as_object_mut().unwrap().remove("token_art");
                }
            }
        }
    }
    let state = serde_json::from_str::<PersistedGameState>(&saved.to_string())
        .expect("JSON save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("restore prepares")
        .finalize_after_rehydration(|state| {
            let object = &state.objects[&recipient];
            assert_eq!(object.zone, Zone::Battlefield);
            assert_eq!(
                object.layer1_copy_effect.is_some(),
                format == CopySaveFormat::Stamped,
                "copy stamp presence before rehydration"
            );
            assert_face(object, live);
            assert_eq!(object.base_name, base, "saved base precedes rehydration");
            assert_eq!(
                object.base_printed_ref,
                printed_ref_from_face(db().get_face_by_name(base).unwrap()),
                "saved base art precedes rehydration"
            );
            if format == CopySaveFormat::PreStamp {
                assert_ne!(
                    object.base_printed_ref, object.printed_ref,
                    "legacy copy shows another printed face"
                );
            }
            assert!(
                state.transient_continuous_effects.iter().any(|effect| {
                    matches!(effect.affected, TargetFilter::SpecificObject { id } if id == recipient)
                        && effect.modifications.iter().any(|modification| {
                            matches!(modification,
                                ContinuousModification::CopyValues { values, display }
                                    if values.name == live && display.printed_ref == object.printed_ref
                            )
                        })
                }),
                "saved copy effect targets the recipient and carries the live face"
            );
            state
                .format_config
                .validate_for_player_count(state.players.len() as u8)?;
            state.all_card_names = db().card_names();
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .expect("restore finalizes");
    GameRunner::from_state(state)
}

fn assert_face(object: &GameObject, expected: &str) {
    assert_eq!(object.name, expected);
    let art = object.printed_ref.as_ref().expect("card art reference");
    assert_eq!(
        db().get_face_by_printed_ref(art).map(|f| f.name.as_str()),
        Some(expected)
    );
}

fn assert_pt(object: &GameObject, power: i32, toughness: i32) {
    assert_eq!(object.power(Reader::Outside), Some(power));
    assert_eq!(object.toughness(Reader::Outside), Some(toughness));
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn fund(runner: &mut GameRunner, color: ManaType, amount: usize) {
    for _ in 0..amount {
        runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
            .unwrap();
    }
}

fn mirrorweave(runner: &mut GameRunner, spell: ObjectId, donor: ObjectId) {
    runner
        .cast(spell)
        .target_object(donor)
        .resolve()
        .assert_zone(&[spell], Zone::Graveyard);
    assert_settled(runner);
}

fn play_forest(runner: &mut GameRunner, forest: ObjectId) {
    // CR 305.1 + CR 603.6a: play a land and let its actual entrance raise Landfall.
    let card_id = runner.state().objects[&forest].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: forest,
            card_id,
        })
        .unwrap();
    assert_eq!(runner.state().objects[&forest].zone, Zone::Battlefield);
}

fn opponent_upkeep(runner: &mut GameRunner) {
    // CR 514.2: reaching the next upkeep crosses the copy's cleanup boundary.
    let turn = runner.state().turn_number;
    runner.advance_to_upkeep();
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
}

fn next_own_main(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    runner.advance_to_end_step();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P1, .. }
    ) {
        runner.declare_attackers(&[]).unwrap();
        runner.advance_to_end_step();
    }
    assert_eq!(runner.state().turn_number, turn);
    assert_eq!(runner.state().phase, Phase::End);
    runner.advance_to_upkeep();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_settled(runner);
}

#[test]
fn mirrorweave_reload_keeps_landfall_until_bears_revert_at_cleanup() {
    let mut scenario = scenario_at(Phase::PostCombatMain, 4);
    let bears = scenario.add_real_card(P0, BEARS, Zone::Battlefield, db());
    let lynx = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let first_forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let later_forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    scenario.add_real_card(P1, "Forest", Zone::Library, db());
    let mut control = build(scenario);
    mirrorweave(&mut control, weave, lynx);
    let saved = save(&control);
    let restored = reload_copy(saved.clone(), bears, BEARS, LYNX, CopySaveFormat::Stamped);
    let legacy = reload_copy(saved, bears, BEARS, LYNX, CopySaveFormat::PreStamp);

    for (branch, mut runner) in [
        ("no reload", control),
        ("reloaded", restored),
        ("pre-stamp reload", legacy),
    ] {
        // CR 707.2: the live copy has the Lynx's rules text as well as its name and P/T.
        assert_face(&runner.state().objects[&bears], LYNX);
        assert_pt(&runner.state().objects[&bears], 0, 1);
        play_forest(&mut runner, first_forest);
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_pt(&runner.state().objects[&lynx], 2, 3);
        assert_pt(&runner.state().objects[&bears], 2, 3);

        opponent_upkeep(&mut runner);
        // CR 611.2a + CR 514.2: the Bears are no longer subject to Mirrorweave.
        let object = &runner.state().objects[&bears];
        assert_eq!(object.name, BEARS, "{branch}: copy expired at cleanup");
        assert_face(object, BEARS);
        assert_pt(object, 2, 2);

        next_own_main(&mut runner);
        play_forest(&mut runner, later_forest);
        // CR 603.6a: only the printed Lynx should trigger on this land.
        assert_eq!(
            runner.state().stack.len(),
            1,
            "{branch}: only Lynx has Landfall"
        );
        assert_eq!(runner.state().stack[0].source_id, lynx);
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_pt(&runner.state().objects[&lynx], 2, 3);
        assert_pt(&runner.state().objects[&bears], 2, 2);
    }
}

#[test]
fn mirrorweave_same_face_reload_refreshes_printed_landfall() {
    let mut scenario = scenario_at(Phase::PostCombatMain, 4);
    let donor = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let recipient = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    scenario.add_real_card(P1, "Forest", Zone::Library, db());
    let mut control = build(scenario);
    mirrorweave(&mut control, weave, donor);
    let object = &control.state().objects[&recipient];
    assert_eq!(object.base_printed_ref, object.printed_ref);

    let mut saved = save(&control);
    let recipient_key = recipient.0.to_string();
    let triggers = saved["state"]["objects"][recipient_key.as_str()]["base_trigger_definitions"]
        .as_array_mut()
        .expect("control save includes the Lynx's printed triggers");
    assert!(!triggers.is_empty());
    triggers.clear();

    let mut restored = reload_copy(saved, recipient, LYNX, LYNX, CopySaveFormat::Stamped);
    opponent_upkeep(&mut restored);
    // CR 514.2: the copy has expired, so the recipient uses its printed abilities.
    assert!(restored.state().objects[&recipient]
        .layer1_copy_effect
        .is_none());

    next_own_main(&mut restored);
    play_forest(&mut restored, forest);
    restored.advance_until_stack_empty();
    assert_settled(&restored);
    // CR 603.6a: both Lynxes trigger when the land enters.
    assert_pt(&restored.state().objects[&donor], 2, 3);
    assert_pt(&restored.state().objects[&recipient], 2, 3);
}

#[test]
fn mirrorweave_reload_after_phased_out_copy_expires() {
    let mut scenario = scenario_at(Phase::PostCombatMain, 5);
    let bears = scenario.add_real_card(P0, BEARS, Zone::Battlefield, db());
    let lynx = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let slip = scenario.add_real_card(P0, "Slip Out the Back", Zone::Hand, db());
    scenario.add_real_card(P0, "Forest", Zone::Library, db());
    scenario.add_real_card(P1, "Forest", Zone::Library, db());
    let mut runner = build(scenario);
    mirrorweave(&mut runner, weave, lynx);
    runner
        .cast(slip)
        .target_object(bears)
        .resolve()
        .assert_zone(&[slip], Zone::Graveyard);
    assert_settled(&runner);
    opponent_upkeep(&mut runner);

    // CR 702.26f: Mirrorweave has expired, but the phased-out Bears still show the Lynx.
    assert!(runner.state().transient_continuous_effects.is_empty());
    let object = &runner.state().objects[&bears];
    assert!(object.is_phased_out_permanent());
    assert_face(object, LYNX);

    let state = serde_json::from_str::<PersistedGameState>(&save(&runner).to_string())
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .unwrap();
    assert!(state.objects[&bears].is_phased_out_permanent());
    assert_face(&state.objects[&bears], LYNX);

    let mut restored = GameRunner::from_state(state);
    next_own_main(&mut restored);
    // CR 702.26a + CR 702.26d: it phases in at untap with Slip's counter.
    let object = &restored.state().objects[&bears];
    assert!(object.is_phased_in_permanent());
    assert_face(object, BEARS);
    assert_pt(object, 3, 3);
}

fn cast_clone_as(
    runner: &mut GameRunner,
    clone: ObjectId,
    lynx: ObjectId,
    bears: ObjectId,
    donor: ObjectId,
) {
    // CR 614.1c + CR 614.12a: Clone offers the replacement and the choice before entry.
    runner.cast(clone).commit();
    runner.pass_both_players();
    let WaitingFor::ReplacementChoice {
        player: P0,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Clone's optional copy replacement: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2, "accept and decline");
    assert!(candidates
        .iter()
        .all(|candidate| candidate.source_id == clone));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    let WaitingFor::CopyTargetChoice {
        player: P0,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Clone's choice of creature: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, clone);
    assert_eq!(valid_targets.len(), 2);
    assert!(valid_targets.contains(&lynx) && valid_targets.contains(&bears));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(donor)),
        })
        .unwrap();
    assert_eq!(runner.state().objects[&clone].zone, Zone::Battlefield);
    assert_settled(runner);
}

#[test]
fn clone_reload_bounces_as_clone_and_can_choose_a_new_copy() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 9);
    let clone = scenario.add_real_card(P0, CLONE, Zone::Hand, db());
    let lynx = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P0, BEARS, Zone::Battlefield, db());
    let bounce = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let mut control = build(scenario);
    cast_clone_as(&mut control, clone, lynx, bears, lynx);
    let saved = save(&control);
    let restored = reload_copy(saved.clone(), clone, CLONE, LYNX, CopySaveFormat::Stamped);
    let legacy = reload_copy(saved, clone, CLONE, LYNX, CopySaveFormat::PreStamp);
    let clone_face = db().get_face_by_name(CLONE).unwrap();

    for (branch, mut runner) in [
        ("no reload", control),
        ("reloaded", restored),
        ("pre-stamp reload", legacy),
    ] {
        assert_face(&runner.state().objects[&clone], LYNX);
        runner
            .cast(bounce)
            .target_object(clone)
            .resolve()
            .assert_zone(&[clone], Zone::Hand);
        assert_settled(&runner);

        // CR 400.7: the card in hand is a new object, not the battlefield copy.
        let object = &runner.state().objects[&clone];
        assert_eq!(object.name, CLONE, "{branch}: the bounced card is Clone");
        assert_face(object, CLONE);
        assert_eq!(object.mana_cost, clone_face.mana_cost);
        assert!(object
            .replacement_definitions
            .iter_all()
            .eq(clone_face.replacements.iter()));
        assert!(object.trigger_definitions.is_empty());
        cast_clone_as(&mut runner, clone, lynx, bears, bears);
        assert_face(&runner.state().objects[&clone], BEARS);
    }
}

#[test]
fn mirrorweave_reload_preserves_lynx_token_rules_and_art_after_cleanup() {
    let mut scenario = scenario_at(Phase::PostCombatMain, 7);
    let lynx = scenario.add_real_card(P0, LYNX, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, BEARS, Zone::Battlefield, db());
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db());
    scenario.add_real_card(P1, "Forest", Zone::Library, db());
    let mut control = build(scenario);
    control
        .cast(counterpart)
        .target_object(lynx)
        .resolve()
        .assert_zone(&[counterpart], Zone::Graveyard);
    assert_settled(&control);
    let token = control
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| control.state().objects[id].is_token)
        .expect("Cackling Counterpart created a token");
    assert_face(&control.state().objects[&token], LYNX);
    let lynx_art = control.state().objects[&token].printed_ref.clone();
    mirrorweave(&mut control, weave, bears);
    let restored = reload_copy(save(&control), token, LYNX, BEARS, CopySaveFormat::Stamped);

    for (branch, mut runner) in [("no reload", control), ("reloaded", restored)] {
        assert_face(&runner.state().objects[&token], BEARS);
        assert_pt(&runner.state().objects[&token], 2, 2);
        opponent_upkeep(&mut runner);
        // CR 111.3 + CR 514.2: the token's own copiable base is the Lynx again.
        let object = &runner.state().objects[&token];
        assert!(object.is_token);
        assert_eq!(object.name, LYNX);
        assert_pt(object, 0, 1);
        assert_eq!(
            object.printed_ref, lynx_art,
            "{branch}: token regained its Lynx art"
        );
        assert_face(object, LYNX);

        next_own_main(&mut runner);
        play_forest(&mut runner, forest);
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_pt(&runner.state().objects[&token], 2, 3);
    }
}

#[test]
fn mutate_pre_stamp_reload_splits_into_the_original_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Green, ManaType::Blue]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let bears = scenario.add_real_card(P0, BEARS, Zone::Battlefield, db());
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let bounce = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let mut runner = build(scenario);
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(bears)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, merging_id, target_id }
            if merging_id == gemrazer && target_id == bears
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    // CR 500.2: the merge settled the spell, so these passes end the main phase.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_settled(&runner);
    assert!(runner.state().resolving_stack_entry.is_none());
    assert!(runner.state().pending_resolution_completion.is_none());

    let mut restored = reload_copy(
        save(&runner),
        bears,
        BEARS,
        "Gemrazer",
        CopySaveFormat::PreStamp,
    );
    // CR 702.140e: the pile still has Gemrazer on top.
    assert_face(&restored.state().objects[&bears], "Gemrazer");
    assert_pt(&restored.state().objects[&bears], 4, 4);
    // CR 731.3: Unsummon returns each component as its own card.
    restored
        .cast(bounce)
        .target_object(bears)
        .resolve()
        .assert_zone(&[bears, gemrazer], Zone::Hand);
    assert!(restored.state().objects[&island].tapped);
    assert_settled(&restored);
    assert_face(&restored.state().objects[&bears], BEARS);
    assert_face(&restored.state().objects[&gemrazer], "Gemrazer");
}

#[test]
fn mirrorweave_pre_stamp_reload_reverts_to_delver_from_its_other_face() {
    let mut scenario = scenario_at(Phase::End, 4);
    let donor = scenario.add_real_card(P0, DELVER, Zone::Battlefield, db());
    let recipient = scenario.add_real_card(P1, DELVER, Zone::Battlefield, db());
    let opt = scenario.add_real_card(P1, "Opt", Zone::Library, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let mut runner = build(scenario);
    runner
        .act(GameAction::Transform { object_id: donor })
        .unwrap();
    assert_face(&runner.state().objects[&donor], ABERRATION);
    assert_eq!(
        runner.state().objects[&donor]
            .printed_ref
            .as_ref()
            .unwrap()
            .oracle_id,
        runner.state().objects[&recipient]
            .printed_ref
            .as_ref()
            .unwrap()
            .oracle_id,
    );
    mirrorweave(&mut runner, weave, donor);

    let mut restored = reload_copy(
        save(&runner),
        recipient,
        DELVER,
        ABERRATION,
        CopySaveFormat::PreStamp,
    );
    assert_face(&restored.state().objects[&recipient], ABERRATION);
    assert_delver_upkeep_after_copy(&mut restored, recipient, opt, "pre-stamp reload");
}

#[test]
fn mirrorweave_legacy_delver_reload_recovers_its_missing_transform_face() {
    for copied_face in [DELVER, LYNX] {
        assert_delver_recovers_missing_transform_face(copied_face);
    }
}

fn assert_delver_recovers_missing_transform_face(copied_face: &str) {
    let mut scenario = scenario_at(Phase::End, 4);
    let donor = scenario.add_real_card(P0, copied_face, Zone::Battlefield, db());
    let recipient = scenario.add_real_card(P1, DELVER, Zone::Battlefield, db());
    let opt = scenario.add_real_card(P1, "Opt", Zone::Library, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let mut control = build(scenario);
    mirrorweave(&mut control, weave, donor);

    // Omit only the recipient's stored other face; the control keeps it.
    let mut saved = save(&control);
    let recipient_key = recipient.0.to_string();
    let removed = saved["state"]["objects"][recipient_key.as_str()]
        .as_object_mut()
        .unwrap()
        .remove("back_face")
        .expect("current save includes Delver's other face");
    assert_eq!(removed["name"], ABERRATION);
    let restored = reload_copy(
        saved,
        recipient,
        DELVER,
        copied_face,
        CopySaveFormat::Stamped,
    );

    for (branch, mut runner) in [("no reload", control), ("reloaded", restored)] {
        assert_face(&runner.state().objects[&recipient], copied_face);
        assert_delver_upkeep_after_copy(&mut runner, recipient, opt, branch);
    }
}

fn assert_delver_upkeep_after_copy(
    runner: &mut GameRunner,
    recipient: ObjectId,
    opt: ObjectId,
    branch: &str,
) {
    opponent_upkeep(runner);
    let object = &runner.state().objects[&recipient];
    assert_face(object, DELVER);
    assert!(object.layer1_copy_effect.is_none());
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, recipient);
    assert_eq!(runner.state().players[1].library[0], opt);
    runner.pass_both_players();
    // CR 608.2d + CR 701.27a: accept Delver's reveal, then transform on the instant.
    assert!(
        matches!(runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == recipient
        ),
        "{branch}: Delver must offer to reveal Opt"
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert_settled(runner);
    let object = &runner.state().objects[&recipient];
    assert_eq!(
        object.name, ABERRATION,
        "{branch}: Delver transforms after cleanup"
    );
    assert!(object.transformed);
    assert_face(object, ABERRATION);
    assert_pt(object, 3, 2);
}

fn restore_saved_copy(saved: Value) -> GameRunner {
    let state = serde_json::from_value::<PersistedGameState>(saved)
        .expect("save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("restore prepares")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db(),
                CardDbRehydrationFinalization::Defer,
            );
            install_card_db(state, Arc::clone(db()));
            Ok(())
        })
        .expect("restore finalizes");
    GameRunner::from_state(state)
}

#[test]
fn clone_recovers_its_own_reference_only_when_the_copy_key_is_absent() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 5);
    let clone = scenario.add_real_card(P0, CLONE, Zone::Hand, db());
    let lynx = scenario.add_real_card(P1, LYNX, Zone::Battlefield, db());
    let bears = scenario.add_real_card(P1, BEARS, Zone::Battlefield, db());
    let bounce = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db());
    let mut runner = build(scenario);
    cast_clone_as(&mut runner, clone, lynx, bears, bears);
    assert_face(&runner.state().objects[&clone], BEARS);
    assert_pt(&runner.state().objects[&clone], 2, 2);

    let mut saved = save(&runner);
    let board = &mut saved["state"];
    let object = board["objects"][clone.0.to_string()]
        .as_object_mut()
        .unwrap();
    // v0.1.35's live copiable values changed the name and body, not the object's reference.
    let own_ref = object.remove("base_printed_ref").unwrap();
    object.insert("printed_ref".to_string(), own_ref);
    object.remove("layer1_copy_effect");

    let effects = board["transient_continuous_effects"]
        .as_array_mut()
        .unwrap();
    let [effect] = effects.as_mut_slice() else {
        panic!("expected Clone's one copy effect")
    };
    let modifications = effect["modifications"].as_array_mut().unwrap();
    let [copy] = modifications.as_mut_slice() else {
        panic!("expected one copy modification")
    };
    assert_eq!(copy["type"], "CopyValues");
    assert_eq!(copy["values"]["name"], BEARS);
    // v0.1.35 wrote only `type` and `values`, and no later fields in the value set.
    copy.as_object_mut()
        .unwrap()
        .retain(|key, _| matches!(key.as_str(), "type" | "values"));
    copy["values"].as_object_mut().unwrap().retain(|key, _| {
        matches!(
            key.as_str(),
            "name"
                | "mana_cost"
                | "color"
                | "card_types"
                | "power"
                | "toughness"
                | "loyalty"
                | "keywords"
                | "abilities"
                | "trigger_definitions"
                | "replacement_definitions"
                | "static_definitions"
        )
    });

    let mut with_null = saved.clone();
    with_null["state"]["transient_continuous_effects"][0]["modifications"][0]["printed_ref"] =
        Value::Null;
    for (mut runner, repaired) in [
        (restore_saved_copy(saved), true),
        (restore_saved_copy(with_null), false),
    ] {
        let object = &runner.state().objects[&clone];
        assert_eq!(object.name, BEARS);
        assert_pt(object, 2, 2);
        assert!(object.layer1_copy_effect.is_some());
        runner
            .cast(bounce)
            .target_object(clone)
            .resolve()
            .assert_zone(&[clone], Zone::Hand);
        assert_settled(&runner);
        let object = &runner.state().objects[&clone];
        assert_eq!(object.name, CLONE);
        if repaired {
            assert_face(object, CLONE);
        } else {
            assert!(object.printed_ref.is_none());
        }
    }
}

#[test]
fn phased_out_gemrazer_top_merge_does_not_adopt_an_expired_copy_reference() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let command = scenario.add_real_card(P0, "Krenko's Command", Zone::Hand, db());
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let slip = scenario.add_real_card(P0, "Slip Out the Back", Zone::Hand, db());
    let titan = scenario.add_real_card(P1, "Grave Titan", Zone::Battlefield, db());
    for player in [P0, P1] {
        scenario.add_real_card(player, "Forest", Zone::Library, db());
    }
    let mut runner = build(scenario);
    // Fund each cast separately so a generic pip cannot spend the next spell's mana.
    fund(&mut runner, ManaType::Red, 2);
    runner
        .cast(command)
        .resolve()
        .assert_zone(&[command], Zone::Graveyard);
    let goblin = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.name == "Goblin Token"
        })
        .expect("Krenko's Command creates Goblins");
    fund(&mut runner, ManaType::Green, 3);
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(goblin)
        .commit();
    runner.advance_until_stack_empty();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::MutateMergeChoice {
        player: P0, merging_id, target_id
    } if merging_id == gemrazer && target_id == goblin)
    );
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    runner.pass_both_players();
    assert_settled(&runner);
    let pile = &runner.state().objects[&goblin];
    let merge_effect = pile.merge_layer_effect_id.unwrap();
    assert_eq!(pile.merged_components.as_slice(), &[gemrazer, goblin]);
    // CR 731.2d: a card on top makes the merged permanent a nontoken.
    assert!(!pile.is_token);
    assert!(pile.base_printed_ref.is_none());
    assert_face(pile, "Gemrazer");
    let gemrazer_ref = serde_json::to_value(&pile.printed_ref).unwrap();

    fund(&mut runner, ManaType::Blue, 4);
    mirrorweave(&mut runner, weave, titan);
    assert_face(&runner.state().objects[&goblin], "Grave Titan");
    assert!(!runner.state().objects[&goblin]
        .trigger_definitions
        .is_empty());
    fund(&mut runner, ManaType::Blue, 1);
    runner
        .cast(slip)
        .target_object(goblin)
        .resolve()
        .assert_zone(&[slip], Zone::Graveyard);
    opponent_upkeep(&mut runner);
    // CR 702.26f: Mirrorweave expired, but the phased-out pile still shows Titan.
    let object = &runner.state().objects[&goblin];
    assert!(object.is_phased_out_permanent());
    assert_face(object, "Grave Titan");
    assert!(!object.is_token);
    assert!(object.base_printed_ref.is_none());
    let saved = save(&runner);
    let remaining_copy = saved["state"]["transient_continuous_effects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|effect| effect["id"].as_u64() == Some(merge_effect))
        .expect("merge persists while the pile is phased out");
    let modification = &remaining_copy["modifications"][0];
    assert_eq!(modification["type"], "CopyValues");
    assert_eq!(modification["values"]["name"], "Gemrazer");
    assert_eq!(
        modification.get("printed_ref"),
        Some(&gemrazer_ref),
        "the merge's explicit copy key names Gemrazer, not the expired Titan copy"
    );

    let mut restored = restore_saved_copy(saved);
    let object = &restored.state().objects[&goblin];
    assert!(object.is_phased_out_permanent());
    assert!(!object.is_token);
    assert_face(object, "Grave Titan");
    assert!(object.base_printed_ref.is_none());
    next_own_main(&mut restored);
    let object = &restored.state().objects[&goblin];
    assert!(object.is_phased_in_permanent());
    assert_face(object, "Gemrazer");
    assert!(!object.is_token);
    assert!(object.base_printed_ref.is_none());
}

fn token_art_for(runner: &GameRunner, subtype: &str, card_name: &str) -> Vec<TokenImageRef> {
    runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| {
            object.is_token
                && object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|token_subtype| token_subtype == subtype)
                && object.controller == P0
        })
        .map(|object| {
            let image = object
                .token_image_ref
                .as_ref()
                .expect("token has catalog art");
            let preset = engine::game::token_presets::known_token_preset_by_id(&image.preset_id)
                .expect("art names a registered preset");
            assert!(preset
                .source_card_names
                .iter()
                .any(|source| source == card_name));
            image.clone()
        })
        .collect()
}

#[test]
fn grave_titan_copy_uses_zombie_art_after_restore() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 2);
    let queen = scenario.add_real_card(P0, "Hornet Queen", Zone::Battlefield, db());
    let titan = scenario.add_real_card(P1, "Grave Titan", Zone::Battlefield, db());
    let aura = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, db());
    let mut runner = build(scenario);
    runner
        .cast(aura)
        .target_object(queen)
        .copy_target(titan)
        .resolve()
        .assert_zone(&[aura], Zone::Battlefield);
    let mut restored = reload_copy(
        save(&runner),
        queen,
        "Hornet Queen",
        "Grave Titan",
        CopySaveFormat::Stamped,
    );
    let source = &restored.state().objects[&queen];
    assert_face(source, "Grave Titan");
    assert!(
        !source.source_related_token_ids.is_empty(),
        "Queen's own links still take the first lookup"
    );
    assert!(token_art_for(&restored, "Zombie", "Grave Titan").is_empty());
    // CR 508.1: the copied attack trigger creates Zombies, not the Queen's Insects.
    restored.advance_to_phase(Phase::BeginCombat);
    restored
        .declare_attackers(&[(queen, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(restored.state().stack.last().unwrap().source_id, queen);
    restored.advance_until_stack_empty();
    let art = token_art_for(&restored, "Zombie", "Grave Titan");
    assert_eq!(art.len(), 2);
}

/// The catalog entry of a token holds its mana cost too. A Hornet Queen that is a copy of Ginger
/// makes a Gingerbrute that costs {1}. In v0.148.0 the Queen's own token links hid that entry, and
/// the token cost nothing, so Pernicious Deed for 0 destroyed it.
#[test]
fn a_copied_ginger_makes_a_gingerbrute_with_its_mana_cost_except_in_older_recordings() {
    for (rule, mana_value) in [
        (CopiedCardData::BroughtByAbility, 1),
        (CopiedCardData::HeldByPermanent, 0),
    ] {
        let mut scenario = scenario_at(Phase::PostCombatMain, 2);
        let queen = scenario.add_real_card(P0, "Hornet Queen", Zone::Battlefield, db());
        let ginger = scenario.add_real_card(P1, "Ginger, Queen of Sweets", Zone::Battlefield, db());
        let aura = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, db());
        for player in [P0, P1] {
            scenario.add_real_card(player, "Forest", Zone::Library, db());
            scenario.add_real_card(player, "Forest", Zone::Library, db());
        }
        let mut runner = build(scenario);
        runner.state_mut().copied_card_data = rule;
        runner.state_mut().monarch = Some(P0);
        runner
            .cast(aura)
            .target_object(queen)
            .copy_target(ginger)
            .resolve()
            .assert_zone(&[aura], Zone::Battlefield);
        // The monarch draws at the end step, so pass one priority at a time.
        while runner.state().phase != Phase::Upkeep {
            runner.act(GameAction::PassPriority).unwrap();
        }
        runner.advance_until_stack_empty();
        let brutes: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|object| object.is_token && object.controller == P0)
            .map(|object| (object.name.as_str(), object.mana_cost.mana_value()))
            .collect();
        assert_eq!(brutes, [("Gingerbrute", mana_value)], "{rule:?}");
    }
}

fn make_two_hydras(runner: &mut GameRunner, source: ObjectId) {
    // {X}{X}{G} with X = 2. CR 701.37a: the source becomes monstrous, and its
    // trigger creates two 2/2 Hydras.
    fund(runner, ManaType::Green, 5);
    runner.activate(source, 0).x(2).resolve();
    runner.advance_until_stack_empty();
    assert_settled(runner);
}

#[test]
fn restored_broodmaster_copy_uses_linked_art_for_its_two_two_hydras() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 2);
    let queen = scenario.add_real_card(P0, "Hornet Queen", Zone::Battlefield, db());
    let broodmaster = scenario.add_real_card(P1, BROODMASTER, Zone::Battlefield, db());
    let aura = scenario.add_real_card(P0, "Metamorphic Alteration", Zone::Hand, db());
    let mut runner = build(scenario);
    let queen_token_ids = runner.state().objects[&queen]
        .source_related_token_ids
        .clone();
    assert!(!queen_token_ids.is_empty(), "Queen has her own token links");
    runner
        .cast(aura)
        .target_object(queen)
        .copy_target(broodmaster)
        .resolve()
        .assert_zone(&[aura], Zone::Battlefield);
    assert_settled(&runner);
    let mut restored = reload_copy(
        save(&runner),
        queen,
        "Hornet Queen",
        BROODMASTER,
        CopySaveFormat::Stamped,
    );
    let source = &restored.state().objects[&queen];
    assert_face(source, BROODMASTER);
    assert!(source.layer1_copy_effect.is_some());
    assert_eq!(source.source_related_token_ids, queen_token_ids);
    assert!(token_art_for(&restored, "Hydra", BROODMASTER).is_empty());

    make_two_hydras(&mut restored, queen);
    assert_eq!(token_art_for(&restored, "Hydra", BROODMASTER).len(), 2);
    let hydra = restored
        .state()
        .battlefield
        .iter()
        .map(|id| &restored.state().objects[id])
        .find(|object| object.is_token && object.controller == P0)
        .unwrap();
    assert_pt(hydra, 2, 2);
}

#[test]
fn mirrorweave_keeps_linked_art_for_source_defined_power_and_toughness() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 0);
    let source = scenario.add_real_card(P0, BROODMASTER, Zone::Battlefield, db());
    let donor = scenario.add_real_card(P1, BROODMASTER, Zone::Battlefield, db());
    let weave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let printed = build(scenario);
    let mut copied = GameRunner::from_state(printed.state().clone());
    fund(&mut copied, ManaType::Blue, 4);
    mirrorweave(&mut copied, weave, donor);
    let copy = &copied.state().objects[&source];
    assert_face(copy, BROODMASTER);
    assert!(copy.layer1_copy_effect.is_some());

    let [printed_art, copied_art] = [printed, copied].map(|mut runner| {
        make_two_hydras(&mut runner, source);
        let art = token_art_for(&runner, "Hydra", BROODMASTER);
        assert_eq!(art.len(), 2);
        art
    });
    assert_eq!(printed_art, copied_art, "the copy keeps the linked preset");
}

#[test]
fn transformed_nissa_keeps_her_linked_token_art() {
    let mut scenario = scenario_at(Phase::PreCombatMain, 0);
    let nissa = scenario.add_real_card(P0, "Nissa, Vastwood Seer", Zone::Battlefield, db());
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db());
    }
    let forest = scenario.add_real_card(P0, "Forest", Zone::Hand, db());
    let mut runner = build(scenario);
    play_forest(&mut runner, forest);
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let object = &runner.state().objects[&nissa];
    assert!(object.transformed);
    assert_face(object, "Nissa, Sage Animist");

    let restored = restore_saved_copy(save(&runner));
    let [live_art, restored_art] = [runner, restored].map(|mut runner| {
        assert_face(&runner.state().objects[&nissa], "Nissa, Sage Animist");
        runner.activate(nissa, 1).resolve();
        assert_settled(&runner);
        let art = token_art_for(&runner, "Elemental", "Nissa, Sage Animist");
        assert_eq!(art.len(), 1);
        art
    });
    assert_eq!(live_art, restored_art);
}

#[test]
fn copy_effect_writes_an_empty_printed_reference_as_null() {
    let mut scenario = GameScenario::new();
    let donor = scenario.add_creature(P0, BEARS, 2, 2).id();
    let runner = scenario.build();
    let values = intrinsic_copiable_values(&runner.state().objects[&donor]);
    let modification = ContinuousModification::CopyValues {
        values: Box::new(values),
        display: DisplayIdentity::default(),
    };
    let json = serde_json::to_value(&modification).unwrap();
    // Loading a save uses a missing key to recognize copies written by v0.1.35
    // and earlier, so the key must always be written.
    assert_eq!(json.get("printed_ref"), Some(&Value::Null));
}

const QUEEN: &str = "Hornet Queen";
const GINGER: &str = "Ginger, Queen of Sweets";
const CAVALRY: &str = "Drogskol Cavalry";
const INSTIGATOR: &str = "Goblin Instigator";
const ALTERATION: &str = "Metamorphic Alteration";
const SLIP: &str = "Slip Out the Back";
const CYBER: &str = "Cyber Conversion";
const WEAVE: &str = "Mirrorweave";
const ART: &str = "right art";
const NO_ART: &str = "no art";

/// P0 is the active player and has `field` and `hand`. P1 has `foes` and an answer to everything.
fn token_board(phase: Phase, field: &[&str], hand: &[&str], foes: &[&str]) -> GameRunner {
    let answers = [SLIP, "Unsummon", CYBER, WEAVE, "Disenchant", "Murder"];
    let mut scenario = scenario_at(phase, 0);
    for (player, zone, names) in [
        (P0, Zone::Battlefield, field),
        (P0, Zone::Hand, hand),
        (P1, Zone::Battlefield, foes),
        (P1, Zone::Hand, &answers[..]),
        (P0, Zone::Library, &["Forest"; 3][..]),
        (P1, Zone::Library, &["Forest"; 3][..]),
    ] {
        for name in names {
            scenario.add_real_card(player, name, zone, db());
        }
    }
    build(scenario)
}

/// The first of `player`'s cards with this printed name.
fn card(runner: &GameRunner, player: PlayerId, name: &str) -> ObjectId {
    let objects = runner.state().objects.values();
    objects
        .filter(|object| object.owner == player && object.base_name == name)
        .map(|object| object.id)
        .min()
        .unwrap()
}

fn fund_any(runner: &mut GameRunner, player: PlayerId, colors: &[ManaType]) {
    for &color in colors {
        let mana = ManaUnit::new(color, ObjectId(0), false, vec![]);
        runner.state_mut().add_mana_to_pool(player, mana).unwrap();
    }
}

/// P0's card `name` becomes a copy of P1's `donor`.
fn alter(runner: &mut GameRunner, name: &str, donor: &str) -> ObjectId {
    let (aura, source) = (card(runner, P0, ALTERATION), card(runner, P0, name));
    let donor = card(runner, P1, donor);
    fund(runner, ManaType::Blue, 2);
    let cast = runner.cast(aura).target_object(source).copy_target(donor);
    cast.resolve().assert_zone(&[aura], Zone::Battlefield);
    source
}

/// P0 casts Mythos of Illuna on P1's `donor`.
fn mythos_token(runner: &mut GameRunner, donor: &str) -> ObjectId {
    let (mythos, donor) = (
        card(runner, P0, "Mythos of Illuna"),
        card(runner, P1, donor),
    );
    fund(runner, ManaType::Blue, 4);
    runner.cast(mythos).target_object(donor).commit();
    runner.pass_both_players();
    let tokens: Vec<_> = runner.state().battlefield.iter().copied().collect();
    let made = |id: &ObjectId| runner.state().objects[id].is_token;
    tokens.into_iter().find(made).expect("Mythos makes a token")
}

/// P1 casts `answer` on `target`. It resolves, and what waits on the stack still waits.
fn respond(runner: &mut GameRunner, answer: &str, target: ObjectId) {
    let waiting = runner.state().stack.len();
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1) {
        runner.pass_holding_team().unwrap();
    }
    let color = match answer {
        "Disenchant" => ManaType::White,
        "Murder" => ManaType::Black,
        _ => ManaType::Blue,
    };
    let spell = card(runner, P1, answer);
    let cost = runner.state().objects[&spell].mana_cost.mana_value();
    fund_any(runner, P1, &vec![color; cost as usize]);
    runner.cast(spell).target_object(target).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), waiting, "{answer}");
}

/// P1 answers with `answer`, after which `source` no longer is what it was.
fn answer_source(runner: &mut GameRunner, answer: &str, source: ObjectId) {
    let target = match answer {
        "Disenchant" => card(runner, P0, ALTERATION),
        WEAVE => card(runner, P1, BEARS),
        _ => source,
    };
    respond(runner, answer, target);
    let object = runner.state().objects.get(&source);
    let changed = match answer {
        SLIP => object.is_some_and(|now| now.is_phased_out_permanent()),
        CYBER => object.is_some_and(|now| now.face_down && now.printed_ref.is_none()),
        WEAVE => object.is_some_and(|now| now.name == BEARS),
        "Disenchant" => object.is_some_and(|now| now.layer1_copy_effect.is_none()),
        _ => object.is_none_or(|now| now.zone == Zone::Hand),
    };
    assert!(changed, "{answer}");
}

/// The mana value and the art of each `token` that P0 has once the waiting ability resolves.
fn made(runner: &mut GameRunner, token: &str, source: &str) -> Vec<(u32, &'static str)> {
    runner.resolve_top();
    let objects = runner.state().battlefield.iter();
    objects
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.is_token && object.controller == P0 && object.name == token)
        .map(|object| {
            let art = object.token_image_ref.as_ref().map(|image| {
                let id = &image.preset_id;
                engine::game::token_presets::known_token_preset_by_id(id).unwrap()
            });
            let art = match art {
                None => NO_ART,
                Some(preset) if preset.source_card_names.iter().any(|name| name == source) => ART,
                Some(_) => "other art",
            };
            (object.mana_cost.mana_value(), art)
        })
        .collect()
}

/// Notes in `wrong` when the waiting ability makes something else, in play or after a load.
fn check(
    wrong: &mut Vec<String>,
    case: &str,
    runner: &GameRunner,
    (token, source): (&str, &str),
    expected: &[(u32, &str)],
) {
    let live = GameRunner::from_state(runner.state().clone());
    for (when, mut runner) in [("live", live), ("loaded", restore_saved_copy(save(runner)))] {
        let made = made(&mut runner, token, source);
        if made != expected {
            wrong.push(format!("{case}, {when}: {made:?}, not {expected:?}"));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum GingerSource {
    Copy,
    Printed,
    UnderGemrazer,
    Token,
}

/// P0 is the monarch, and at P1's upkeep Ginger's trigger waits. It comes from P0's `source`.
fn ginger_trigger(
    source: GingerSource,
    rule: CopiedCardData,
    field: &[&str],
) -> (GameRunner, ObjectId) {
    let printed = matches!(source, GingerSource::Printed | GingerSource::UnderGemrazer);
    let hand = [ALTERATION, "Gemrazer", "Mythos of Illuna"];
    let foes: &[&str] = if printed { &[BEARS] } else { &[GINGER, BEARS] };
    let own = if printed { GINGER } else { QUEEN };
    let field = [&[own], field].concat();
    let mut runner = token_board(Phase::PostCombatMain, &field, &hand, foes);
    runner.state_mut().copied_card_data = rule;
    let id = match source {
        GingerSource::Copy => alter(&mut runner, QUEEN, GINGER),
        GingerSource::Printed => card(&runner, P0, GINGER),
        GingerSource::Token => mythos_token(&mut runner, GINGER),
        GingerSource::UnderGemrazer => {
            let (gemrazer, ginger) = (card(&runner, P0, "Gemrazer"), card(&runner, P0, GINGER));
            fund(&mut runner, ManaType::Green, 3);
            let cast = runner
                .cast(gemrazer)
                .casting_variant(CastingVariant::Mutate);
            let cast = cast.alternative_cast(AlternativeCastDecision::Alternative);
            cast.target_object(ginger).commit();
            runner.advance_until_stack_empty();
            let side = MergeSide::Top;
            runner
                .act(GameAction::ChooseMutateMergeSide { side })
                .unwrap();
            runner.pass_both_players();
            assert_face(&runner.state().objects[&ginger], "Gemrazer");
            ginger
        }
    };
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    runner.state_mut().monarch = Some(P0);
    while runner.state().phase != Phase::Upkeep {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, id);
    (runner, id)
}

/// The Gingerbrute costs {1}, and its catalog entry is where that cost comes from. CR 113.7a: what
/// happens to Ginger while her trigger waits does not change it.
#[test]
fn a_waiting_ginger_trigger_makes_a_gingerbrute_that_costs_one_whatever_happens_to_its_source() {
    use GingerSource::*;
    let mut wrong = Vec::new();
    for (source, answers) in [
        (Copy, &[SLIP, "Unsummon", CYBER, WEAVE, "Disenchant"][..]),
        (Printed, &[SLIP, "Unsummon", CYBER, WEAVE]),
        (Token, &["Unsummon"]),
        (UnderGemrazer, &[""]),
    ] {
        for answer in answers {
            let (mut runner, id) = ginger_trigger(source, CopiedCardData::BroughtByAbility, &[]);
            if !answer.is_empty() {
                answer_source(&mut runner, answer, id);
            }
            let case = format!("{source:?} {answer}");
            check(
                &mut wrong,
                &case,
                &runner,
                ("Gingerbrute", GINGER),
                &[(1, ART)],
            );
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// P0 activates the first ability that `source` has now.
fn activate_first(runner: &mut GameRunner, source: ObjectId, colors: &[ManaType]) {
    fund_any(runner, P0, colors);
    let ability = GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    runner.act(ability).unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, source);
}

/// Hornet Queen is a copy of Drogskol Cavalry, and "{3}{W}: Create a 1/1 white Spirit creature
/// token with flying." waits.
fn cavalry_ability(rule: CopiedCardData) -> (GameRunner, ObjectId) {
    let foes = [CAVALRY, BEARS];
    let mut runner = token_board(Phase::PostCombatMain, &[QUEEN], &[ALTERATION], &foes);
    runner.state_mut().copied_card_data = rule;
    let queen = alter(&mut runner, QUEEN, CAVALRY);
    activate_first(&mut runner, queen, &[ManaType::White; 4]);
    (runner, queen)
}

const SPIRIT: (&str, &str) = ("Spirit Token", CAVALRY);

#[test]
fn an_activated_ability_of_a_copy_keeps_the_token_art_of_the_copied_card() {
    let mut wrong = Vec::new();
    let (mut runner, queen) = cavalry_ability(CopiedCardData::BroughtByAbility);
    answer_source(&mut runner, "Disenchant", queen);
    check(&mut wrong, "copy ended", &runner, SPIRIT, &[(0, ART)]);

    // The cost sacrifices the source, so the copy is gone before the ability resolves.
    let mut runner = token_board(
        Phase::PostCombatMain,
        &[QUEEN],
        &[ALTERATION],
        &["Broodspinner"],
    );
    let queen = alter(&mut runner, QUEEN, "Broodspinner");
    let cost = [[ManaType::Black; 3], [ManaType::Green; 3]].concat();
    activate_first(&mut runner, queen, &cost);
    assert_eq!(runner.state().objects[&queen].zone, Zone::Graveyard);
    // One Insect for the creature card and one for the Aura.
    let insect = ("Insect Token", "Broodspinner");
    check(&mut wrong, "sacrificed", &runner, insect, &[(0, ART); 2]);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn an_enters_trigger_of_a_copy_keeps_the_token_art_of_the_copied_card() {
    let goblin = ("Goblin Token", INSTIGATOR);
    let mut wrong = Vec::new();
    let hand = [CLONE, "Mythos of Illuna"];
    let start = || token_board(Phase::PostCombatMain, &[], &hand, &[INSTIGATOR, BEARS]);

    let mut runner = start();
    let clone = card(&runner, P0, CLONE);
    let donor = card(&runner, P1, INSTIGATOR);
    fund(&mut runner, ManaType::Blue, 4);
    runner.cast(clone).commit();
    runner.pass_both_players();
    let copy = GameAction::ChooseReplacement { index: 0 };
    runner.act(copy).unwrap();
    let target = Some(TargetRef::Object(donor));
    runner.act(GameAction::ChooseTarget { target }).unwrap();
    assert_face(&runner.state().objects[&clone], INSTIGATOR);
    assert_eq!(runner.state().stack.len(), 1);
    answer_source(&mut runner, "Unsummon", clone);
    check(&mut wrong, "Clone", &runner, goblin, &[(0, ART)]);

    let token_trigger = |answer| {
        let mut runner = start();
        let token = mythos_token(&mut runner, INSTIGATOR);
        assert_eq!(runner.state().stack.len(), 1);
        answer_source(&mut runner, answer, token);
        runner
    };
    let runner = token_trigger(WEAVE);
    check(&mut wrong, "token copy", &runner, goblin, &[(0, ART)]);
    // Only in play. While this token is face down, a save of the game does not load, whether or not
    // an ability waits. That is a separate bug, older than this test.
    let face_down = made(&mut token_trigger(CYBER), goblin.0, goblin.1);
    if face_down != [(0, ART)] {
        wrong.push(format!("face-down token copy: {face_down:?}"));
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

const XIRA: &str = "Xira, the Golden Sting";

/// Xira attacks and puts an egg counter on Bears. She stops being Xira, the Bears die, and her
/// delayed trigger waits.
fn xira_delayed_trigger(own: &str, answer: &str, rule: CopiedCardData) -> GameRunner {
    let foes: &[&str] = if own == QUEEN {
        &[XIRA, BEARS]
    } else {
        &[BEARS, BEARS]
    };
    let mut runner = token_board(Phase::PreCombatMain, &[own], &[ALTERATION], foes);
    runner.state_mut().copied_card_data = rule;
    let source = match own {
        QUEEN => alter(&mut runner, QUEEN, XIRA),
        _ => card(&runner, P0, own),
    };
    // P1's last Bears get the egg. Mirrorweave takes the first.
    let bears = |object: &&GameObject| object.owner == P1 && object.base_name == BEARS;
    let objects = runner.state().objects.values().filter(bears);
    let egg = objects.map(|object| object.id).max().unwrap();
    runner.advance_to_phase(Phase::BeginCombat);
    let attack = [(source, AttackTarget::Player(P1))];
    runner.declare_attackers(&attack).unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        let target = Some(TargetRef::Object(egg));
        runner.act(GameAction::ChooseTarget { target }).unwrap();
    }
    runner.resolve_top();
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    answer_source(&mut runner, answer, source);
    runner.pass_holding_team().unwrap();
    let murder = card(&runner, P1, "Murder");
    fund_any(&mut runner, P1, &[ManaType::Black; 3]);
    runner.cast(murder).target_object(egg).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&egg].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "the delayed trigger waits");
    runner
}

#[test]
fn a_delayed_trigger_of_a_copy_keeps_the_token_art_of_the_copied_card() {
    let mut wrong = Vec::new();
    for (own, answer) in [(QUEEN, "Disenchant"), (XIRA, WEAVE)] {
        let runner = xira_delayed_trigger(own, answer, CopiedCardData::BroughtByAbility);
        check(
            &mut wrong,
            own,
            &runner,
            ("Insect Token", XIRA),
            &[(0, ART)],
        );
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_reflexive_trigger_of_a_copy_keeps_the_token_art_of_the_copied_card() {
    let caesar = "Caesar, Legion's Emperor";
    let field = [QUEEN, BEARS];
    let mut runner = token_board(Phase::PreCombatMain, &field, &[ALTERATION], &[caesar]);
    let queen = alter(&mut runner, QUEEN, caesar);
    runner.advance_to_phase(Phase::BeginCombat);
    let attack = [(queen, AttackTarget::Player(P1))];
    runner.declare_attackers(&attack).unwrap();
    for _ in 0..12 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { .. } => GameAction::SelectCards {
                cards: vec![card(&runner, P0, BEARS)],
            },
            WaitingFor::AbilityModeChoice { .. } => {
                let indices = vec![0, 1];
                runner.act(GameAction::SelectModes { indices }).unwrap();
                break;
            }
            _ => GameAction::PassPriority,
        };
        runner.act(action).unwrap();
    }
    assert_eq!(runner.state().stack.len(), 1, "the reflexive trigger waits");
    answer_source(&mut runner, "Unsummon", queen);
    let mut wrong = Vec::new();
    check(
        &mut wrong,
        "reflexive",
        &runner,
        ("Soldier Token", caesar),
        &[(0, ART); 2],
    );
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Removes `key` everywhere in `value` and says how often it was there.
fn remove_key(value: &mut Value, key: &str) -> usize {
    match value {
        Value::Object(map) => {
            let own = usize::from(map.remove(key).is_some());
            own + map
                .values_mut()
                .map(|value| remove_key(value, key))
                .sum::<usize>()
        }
        Value::Array(items) => items.iter_mut().map(|item| remove_key(item, key)).sum(),
        _ => 0,
    }
}

/// A save from before the copied card was kept: a trigger still names it in what it saved of its
/// source, and an activated ability has only the source as it is now.
#[test]
fn an_older_save_uses_what_it_has_for_the_token_of_a_waiting_ability() {
    let load_without = |runner: &GameRunner, key: &str| {
        let mut saved = save(runner);
        assert!(remove_key(&mut saved["state"]["stack"], key) > 0, "{key}");
        restore_saved_copy(saved)
    };
    let rule = CopiedCardData::BroughtByAbility;
    let (mut runner, queen) = ginger_trigger(GingerSource::Copy, rule, &[]);
    answer_source(&mut runner, "Unsummon", queen);
    let mut older = load_without(&runner, "printed_origin");
    assert_eq!(made(&mut older, "Gingerbrute", GINGER), [(1, ART)]);

    let (mut runner, queen) = cavalry_ability(rule);
    let mut older = load_without(&runner, "copied_face");
    assert_eq!(made(&mut older, SPIRIT.0, SPIRIT.1), [(0, ART)]);
    answer_source(&mut runner, "Disenchant", queen);
    let mut older = load_without(&runner, "copied_face");
    assert_eq!(made(&mut older, SPIRIT.0, SPIRIT.1), [(0, NO_ART)]);
}

fn names_copied_card(value: &impl serde::Serialize) -> bool {
    let json = serde_json::to_string(value).unwrap();
    json.contains("copied_face")
}

/// A recording from before the change plays as it was played.
#[test]
fn older_recordings_keep_the_older_token_lookup_for_waiting_abilities() {
    use GingerSource::*;
    let rule = CopiedCardData::HeldByPermanent;
    let mut results = Vec::new();
    for (source, answer) in [
        (Copy, SLIP),
        (Copy, "Unsummon"),
        (Printed, WEAVE),
        (UnderGemrazer, ""),
    ] {
        let (mut runner, id) = ginger_trigger(source, rule, &[]);
        if !answer.is_empty() {
            answer_source(&mut runner, answer, id);
        }
        let made = made(&mut runner, "Gingerbrute", GINGER);
        results.push((format!("{source:?} {answer}"), made));
    }
    let (mut runner, queen) = cavalry_ability(rule);
    answer_source(&mut runner, "Disenchant", queen);
    assert!(!names_copied_card(&runner.state().stack));
    let spirits = made(&mut runner, SPIRIT.0, SPIRIT.1);
    results.push(("activated".to_string(), spirits));

    let mut runner = xira_delayed_trigger(QUEEN, "Disenchant", rule);
    assert!(!names_copied_card(&runner.state().stack));
    let insects = made(&mut runner, "Insect Token", XIRA);
    results.push(("delayed".to_string(), insects));

    let wrong: Vec<_> = results
        .iter()
        .filter(|(_, made)| *made != [(0, NO_ART)])
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// CR 616.1: P0 orders Chatterfang and Peregrin Took while the Gingerbrute waits to be created.
fn parked_gingerbrute() -> GameRunner {
    let field = ["Chatterfang, Squirrel General", "Peregrin Took"];
    let rule = CopiedCardData::BroughtByAbility;
    let (mut runner, queen) = ginger_trigger(GingerSource::Copy, rule, &field);
    answer_source(&mut runner, "Unsummon", queen);
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let pending = runner.state().pending_replacement.as_ref().unwrap();
    let ProposedEvent::CreateToken { spec, .. } = &pending.proposed else {
        panic!("the token event waits: {pending:?}");
    };
    let face = spec.copied_face.as_ref().expect("the event keeps the card");
    assert_eq!(face.face_name, GINGER);
    runner
}

#[test]
fn a_gingerbrute_that_waits_for_a_replacement_order_still_costs_one() {
    let parked = parked_gingerbrute();
    let loaded = restore_saved_copy(save(&parked));
    for (when, mut runner) in [("live", parked), ("loaded", loaded)] {
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            panic!("{when}: the order prompt survives");
        };
        let chatterfang = card(&runner, P0, "Chatterfang, Squirrel General");
        let first = |candidate: &ReplacementCandidateSummary| candidate.source_id == chatterfang;
        let index = candidates.iter().position(first).unwrap();
        runner.act(GameAction::ChooseReplacement { index }).unwrap();
        let mut tokens: Vec<_> = runner
            .state()
            .battlefield
            .iter()
            .map(|id| &runner.state().objects[id])
            .filter(|object| object.is_token)
            .map(|object| (object.name.as_str(), object.mana_cost.mana_value()))
            .collect();
        tokens.sort_unstable();
        let expected = [("Food Token", 0), ("Gingerbrute", 1), ("Squirrel Token", 0)];
        assert_eq!(tokens, expected, "{when}");
    }
}

/// CR 708.5 + CR 400.2: a player who may not know the source does not learn which card it copied.
/// Only the engine reads that card, so no view has it.
#[test]
fn no_view_names_the_card_that_a_waiting_ability_keeps() {
    let assert_unnamed = |runner: &GameRunner, step: &str| {
        assert!(names_copied_card(&save(runner)), "{step}");
        for view in [
            filter_state_for_viewer(runner.state(), P0),
            filter_state_for_viewer(runner.state(), P1),
            filter_state_for_unseated_viewer(runner.state()),
        ] {
            assert_eq!(view.stack.len(), runner.state().stack.len());
            assert!(!names_copied_card(&view), "{step}");
        }
    };
    for answer in [CYBER, "Unsummon"] {
        let (mut runner, queen) = cavalry_ability(CopiedCardData::BroughtByAbility);
        answer_source(&mut runner, answer, queen);
        assert_unnamed(&runner, answer);
    }

    let runner = parked_gingerbrute();
    assert_unnamed(&runner, "replacement order");
    let chooser = filter_state_for_viewer(runner.state(), P0);
    assert!(matches!(
        chooser.waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let pending = chooser.pending_replacement.as_ref().unwrap();
    assert!(matches!(
        pending.proposed,
        ProposedEvent::CreateToken { .. }
    ));
}

/// CR 708.5: Hornet Queen is a copy of Hex Parasite, "{X}{B/P}: Remove up to X counters from target
/// permanent", and is face down when the prompt for the counters opens.
#[test]
fn a_prompt_does_not_name_the_card_that_its_face_down_source_copied() {
    let hex = "Hex Parasite";
    let phase = Phase::PostCombatMain;
    let mut runner = token_board(phase, &[QUEEN], &[ALTERATION], &[hex, BEARS]);
    let queen = alter(&mut runner, QUEEN, hex);
    let bears = card(&runner, P1, BEARS);
    let object = runner.state_mut().objects.get_mut(&bears).unwrap();
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 1);
    fund_any(&mut runner, P0, &[ManaType::Black; 2]);
    let mut waiting = GameAction::ActivateAbility {
        source_id: queen,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    loop {
        runner.act(waiting).unwrap();
        waiting = match &runner.state().waiting_for {
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 1 },
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bears)],
            },
            WaitingFor::PhyrexianPayment { .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana],
            },
            WaitingFor::Priority { .. } => break,
            other => panic!("not a step of the activation: {other:?}"),
        };
    }
    assert_eq!(runner.state().stack.len(), 1);
    answer_source(&mut runner, CYBER, queen);
    runner.pass_both_players();
    let prompt = |state: &GameState| {
        let WaitingFor::RemoveCountersChoice {
            player: P0,
            available,
            pending_effect,
            ..
        } = &state.waiting_for
        else {
            panic!("the counter prompt opens: {:?}", state.waiting_for);
        };
        assert_eq!(available.len(), 1);
        assert_eq!(pending_effect.source_id, queen);
        names_copied_card(pending_effect)
    };
    assert!(prompt(runner.state()));
    for view in [
        filter_state_for_viewer(runner.state(), P0),
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
    ] {
        assert!(!prompt(&view));
        assert!(!names_copied_card(&view));
    }
}

/// CR 608.2d: Hornet Queen is a copy of Master of the Wild Hunt. Its ability resolves, and P1
/// divides Colossal Dreadmaw's damage among the two Wolves.
#[test]
fn a_damage_division_prompt_does_not_name_the_card_that_its_source_copied() {
    let master = "Master of the Wild Hunt";
    let field = [QUEEN, "Watchwolf", "Lone Wolf"];
    let foes = [master, "Colossal Dreadmaw"];
    let mut runner = token_board(Phase::PostCombatMain, &field, &[ALTERATION], &foes);
    let queen = alter(&mut runner, QUEEN, master);
    let dreadmaw = card(&runner, P1, "Colossal Dreadmaw");
    let wolves = [
        card(&runner, P0, "Watchwolf"),
        card(&runner, P0, "Lone Wolf"),
    ];
    runner
        .act(GameAction::ActivateAbility {
            source_id: queen,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(dreadmaw)],
        })
        .unwrap();
    runner.pass_both_players();
    assert!(names_copied_card(&runner.state().waiting_for));
    // What a client gets never has it, whatever the filter leaves.
    let sent = ClientGameStateRef::wrap_filtered(runner.state(), runner.state(), Some(P1));
    assert!(!names_copied_card(&sent));
    for view in [
        filter_state_for_viewer(runner.state(), P0),
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
    ] {
        assert!(matches!(
            view.waiting_for,
            WaitingFor::DistributeAmong { player: P1, .. }
        ));
        assert!(!names_copied_card(&view));
    }

    let [watchwolf, lone_wolf] = wolves;
    let distribution = vec![
        (TargetRef::Object(watchwolf), 5),
        (TargetRef::Object(lone_wolf), 1),
    ];
    runner
        .act(GameAction::DistributeAmong { distribution })
        .unwrap();
    assert_eq!(runner.state().objects[&watchwolf].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&lone_wolf].zone, Zone::Battlefield);
}

/// CR 602.2b: Hornet Queen is a copy of Deepwood Drummer, "{G}, {T}, Discard a card: Target
/// creature gets +2/+2 until end of turn". The discard prompt opens after the target is chosen.
#[test]
fn a_discard_prompt_does_not_name_the_card_that_its_source_copied() {
    let drummer = "Deepwood Drummer";
    let hand = [ALTERATION, "Forest", "Island"];
    let mut runner = token_board(Phase::PostCombatMain, &[QUEEN], &hand, &[drummer, BEARS]);
    let queen = alter(&mut runner, QUEEN, drummer);
    let bears = card(&runner, P1, BEARS);
    fund_any(&mut runner, P0, &[ManaType::Green]);
    let mut next = GameAction::ActivateAbility {
        source_id: queen,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    };
    loop {
        runner.act(next).unwrap();
        next = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::SelectTargets {
                targets: vec![TargetRef::Object(bears)],
            },
            WaitingFor::PayCost { .. } => break,
            other => panic!("not a step of the activation: {other:?}"),
        };
    }
    let json = |state: &GameState| serde_json::to_string(&state.waiting_for).unwrap();
    let collector = "activation_trigger_collection";
    assert!(json(runner.state()).contains(collector));
    assert!(names_copied_card(&runner.state().waiting_for));
    for view in [
        filter_state_for_viewer(runner.state(), P0),
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
    ] {
        assert!(matches!(
            view.waiting_for,
            WaitingFor::PayCost { player: P0, .. }
        ));
        assert!(!json(&view).contains(collector));
        assert!(!names_copied_card(&view));
    }

    // The cost is still paid from the full state.
    let discarded = card(&runner, P0, "Island");
    runner
        .act(GameAction::SelectCards {
            cards: vec![discarded],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&discarded].zone, Zone::Graveyard);
    runner.resolve_top();
    let power = runner.state().objects[&bears].power(Reader::Outside);
    assert_eq!(power, Some(4));
}

use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::game_object::GameObject;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, printed_ref_from_face, rehydrate_game_from_card_db_with_finalization,
    CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{
    CastingVariant, PersistedGameState, PersistedRestoreFinalization, ReplacementChoiceKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use serde_json::Value;

const LYNX: &str = "Steppe Lynx";
const BEARS: &str = "Grizzly Bears";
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
    // The stack is already empty, but the popped spell still needs settlement.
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
    // CR 730.3: Unsummon returns each component as its own card.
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

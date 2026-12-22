use std::sync::{Arc, LazyLock};

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{DisplayIdentity, GameObject};
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    install_card_db, intrinsic_copiable_values, printed_ref_from_face,
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card::TokenImageRef;
use engine::types::game_state::{
    CastingVariant, CopiedCardData, PersistedGameState, PersistedRestoreFinalization,
    ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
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
            object.is_token && object.name == "Goblin"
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
    // CR 730.2d: a card on top makes the merged permanent a nontoken.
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

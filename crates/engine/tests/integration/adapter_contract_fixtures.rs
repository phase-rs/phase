use engine::game::combat::AttackTarget;
use engine::game::derived_views::ClientGameStateRef;
use engine::game::dungeon::DungeonId;
use engine::game::engine::apply_with_rejection;
use engine::game::game_object::GameObject;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{TargetFilter, TypeFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::CombatDamageAssignmentMode::{AsThoughUnblocked, Normal};
use engine::types::game_state::{CombatDamageAssignmentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoiceId, InteractionDamageAssignmentMode, InteractionOpportunityResponse,
    InteractionPresentationSurface, InteractionReasonCode, InteractionResponse,
    InteractionResponseSpec, InteractionRoleCode, InteractionSessionId,
    InteractionShortcutDecision, InteractionSubmission,
};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::support::shared_card_db;
use CombatBoard::{BandingBlocker, BearsDoubleBlocked, LastBlockerGone, LoneWolfBlocked};

/// U8 byte-linkage: the Rust end of the one fixture the TS row also reads. The
/// variant is asserted before the values, so a fixture that parsed into the
/// wrong response variant cannot pass on the values alone.
///
/// The same payload is then driven through the production submission entry
/// point on the board it was curated from — `i-1` is that board's interaction
/// session, so every id in the fixture is one the engine itself minted. Parsing
/// alone accepted a payload production refuses, which is the gap this leg
/// closes: mutate an id, a group, or an `amount` and the submission is refused
/// rather than silently pinning a contract no adapter can use.
#[test]
fn shortcut_allocation_submission_fixture_matches_curated_client_contract() {
    let parsed: InteractionSubmission = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/shortcut_allocation_submission.json"
    ))
    .unwrap();
    assert_eq!(parsed.interaction_id.0, "i-1.0.1");
    let InteractionResponse::Shortcut { decision, pins } = &parsed.response else {
        panic!("wrong variant: {:?}", parsed.response);
    };
    assert_eq!(
        *decision,
        InteractionShortcutDecision::Fixed { iterations: 18 }
    );
    let allocation = pins
        .iter()
        .find(|pin| pin.group == 2)
        .unwrap_or_else(|| panic!("the allocation pin is stated over group 2: {pins:?}"));
    assert_eq!(
        allocation
            .choice_ids
            .iter()
            .map(|id| id.0.as_str())
            .collect::<Vec<_>>(),
        ["i-1.0.1.k0", "i-1.0.1.k1", "i-1.0.1.k2"]
    );
    assert_eq!(
        allocation
            .amounts
            .iter()
            .map(|assignment| (assignment.choice_id.0.as_str(), assignment.amount))
            .collect::<Vec<_>>(),
        [("i-1.0.1.k0", 6), ("i-1.0.1.k1", 6), ("i-1.0.1.k2", 6)]
    );

    let (mut state, proposer) = crate::interaction_contract::f4_offer_board();
    bind_interaction_authority(&mut state, InteractionSessionId("i-1".to_string()))
        .expect("the fixture's own session binds over the live offer");
    submit_interaction(&mut state, proposer, parsed)
        .expect("the curated submission is one the production entry point accepts");
    assert!(
        !matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
        "an accepted submission moves the pending interaction off the offer, so the leg above \
         is acceptance rather than an inert payload"
    );
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PromptSubmissions<Board> {
    board: Board,
    prompt: WaitingFor,
    response_spec: InteractionResponseSpec,
    candidate_ids: Vec<InteractionChoiceId>,
    cases: Vec<SubmissionCase>,
}

#[derive(Deserialize, Serialize)]
struct SubmissionCase {
    action: GameAction,
    submission: InteractionSubmission,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum CombatBoard {
    LoneWolfBlocked,
    BearsDoubleBlocked,
    LastBlockerGone,
    BandingBlocker,
}

#[test]
fn combat_damage_submissions_cover_all_modes_on_live_offers() {
    let wire = include_str!("../../../../fixtures/adapter-contract/combat_damage_submissions.json");
    let fixtures: Vec<PromptSubmissions<CombatBoard>> = serde_json::from_str(wire).unwrap();
    assert_eq!(
        serde_json::to_value(&fixtures).unwrap(),
        serde_json::from_str::<Value>(wire).unwrap()
    );
    let boards = [
        LoneWolfBlocked,
        BearsDoubleBlocked,
        LastBlockerGone,
        BandingBlocker,
    ];
    assert_eq!(fixtures.len(), boards.len());

    for board in boards {
        let fixture = fixtures
            .iter()
            .find(|fixture| fixture.board == board)
            .unwrap();
        let (mut state, attacker, blockers) = combat_assignment_board(board);
        let WaitingFor::AssignCombatDamage {
            player,
            attacker_id,
            assignment_modes,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "expected a combat damage prompt for {board:?}: {:?}",
                state.waiting_for
            );
        };
        let actor = *player;
        assert_eq!(*attacker_id, attacker, "{board:?}");
        // CR 702.22j: The defender assigns damage for an attacker blocked by a creature with banding.
        assert_eq!(
            actor,
            if board == BandingBlocker { P1 } else { P0 },
            "{board:?}"
        );
        let expected_modes: &[_] = match board {
            BearsDoubleBlocked => &[Normal],
            LoneWolfBlocked | LastBlockerGone | BandingBlocker => &[Normal, AsThoughUnblocked],
        };
        assert_modes(assignment_modes.iter().copied(), expected_modes);
        let expected_prompt = serde_json::to_value(&fixture.prompt).unwrap();
        assert_eq!(
            serde_json::to_value(&state.waiting_for).unwrap(),
            expected_prompt,
            "{board:?}"
        );

        bind_interaction_authority(&mut state, InteractionSessionId("i-combat".into())).unwrap();
        let filtered = filter_state_for_viewer(&state, actor);
        let interaction = derive_viewer_interaction(&state, &filtered, actor);
        assert_eq!(interaction.authorized_submitters, [actor.0]);
        assert!(interaction.can_submit);
        let [offer] = interaction.opportunities.as_slice() else {
            panic!("expected one damage offer for {board:?}");
        };
        let InteractionResponseSpec::AssignDamage { total, .. } = &fixture.response_spec else {
            panic!("expected the assignment fixture to include a damage schema for {board:?}");
        };
        let InteractionOpportunityResponse::Schema {
            spec: spec @ InteractionResponseSpec::AssignDamage { modes, .. },
            candidates,
        } = &offer.response
        else {
            panic!("expected an assignment schema for {board:?}");
        };
        let attacker_reference = attacker.0.to_string();
        assert!(offer.surfaces.iter().any(|surface| matches!(
            surface,
            InteractionPresentationSurface::Object { role: InteractionRoleCode::Source, reference, .. }
                if reference == &attacker_reference
        )));
        assert_eq!(*spec, fixture.response_spec, "{board:?}");
        assert!(
            candidates
                .iter()
                .map(|candidate| &candidate.id)
                .eq(&fixture.candidate_ids),
            "{board:?}"
        );
        assert_modes(modes.iter().copied().map(action_mode), expected_modes);
        let empty_normal = board == LastBlockerGone;
        assert_eq!(*total, if empty_normal { 0 } else { 2 });
        assert_eq!(offer.progress.confirmable, empty_normal);
        let client = serde_json::to_value(ClientGameStateRef::wrap_filtered(
            &state,
            &filtered,
            Some(actor),
        ))
        .unwrap();
        assert_eq!(client["state"]["waiting_for"], expected_prompt, "{board:?}");
        assert_eq!(client["state"]["waiting_for"]["data"]["total_damage"], 2);
        assert_eq!(
            client["derived"]["combat_damage_normal_total"],
            json!(total),
            "{board:?}"
        );

        let mut covered = Vec::new();
        for case in &fixture.cases {
            let GameAction::AssignCombatDamage { mode, .. } = case.action else {
                panic!("expected combat damage action for {board:?}");
            };
            let InteractionResponse::AssignDamage {
                mode: submission_mode,
                ..
            } = &case.submission.response
            else {
                panic!("expected combat damage submission for {board:?}");
            };
            assert_eq!(action_mode(*submission_mode), mode);
            assert_eq!(case.submission.interaction_id, offer.interaction_id);
            covered.push(mode);

            let mut via_interaction = state.clone();
            let applied = submit_interaction(&mut via_interaction, actor, case.submission.clone())
                .unwrap_or_else(|error| {
                    panic!("opaque submission for {board:?}, {mode:?}: {error:?}")
                });
            assert_eq!(applied.action, case.action);
            assert_combat_result(&via_interaction, board, mode, attacker, &blockers);

            let mut via_modal = state.clone();
            apply_with_rejection(&mut via_modal, actor, case.action.clone())
                .unwrap_or_else(|error| panic!("modal action for {board:?}, {mode:?}: {error:?}"));
            assert_combat_result(&via_modal, board, mode, attacker, &blockers);
        }
        assert_modes(covered, expected_modes);

        let normal = fixture
            .cases
            .iter()
            .find(|case| {
                matches!(
                    case.action,
                    GameAction::AssignCombatDamage { mode: Normal, .. }
                )
            })
            .unwrap();
        match board {
            LoneWolfBlocked | BearsDoubleBlocked => {
                let mut invalid = normal.submission.clone();
                let InteractionResponse::AssignDamage { mode, assignments } = &mut invalid.response
                else {
                    unreachable!("combat case checked above");
                };
                *mode = InteractionDamageAssignmentMode::AsThoughUnblocked;
                // A's mixed split is invalid even with permission. B's empty bypass is invalid
                // because the ordinary attacker does not offer it at all.
                if board == BearsDoubleBlocked {
                    assignments.clear();
                }
                assert_eq!(
                    submit_interaction(&mut state.clone(), actor, invalid)
                        .unwrap_err()
                        .code,
                    InteractionReasonCode::ConstraintUnsatisfied,
                    "{board:?}"
                );
            }
            BandingBlocker => assert_eq!(
                submit_interaction(&mut state.clone(), P0, normal.submission.clone())
                    .unwrap_err()
                    .code,
                InteractionReasonCode::NotAuthorized,
            ),
            LastBlockerGone => {}
        }

        if matches!(board, BearsDoubleBlocked | LastBlockerGone) {
            let mut restored = state.clone();
            let mut wire = serde_json::to_value(&restored.waiting_for).unwrap();
            // Old saves omitted the mode list and the action's mode field.
            wire["data"]
                .as_object_mut()
                .unwrap()
                .remove("assignment_modes");
            restored.waiting_for = serde_json::from_value(wire).unwrap();
            if board == LastBlockerGone {
                let client =
                    serde_json::to_value(ClientGameStateRef::wrap(&restored, Some(actor))).unwrap();
                let prompt = &client["state"]["waiting_for"];
                assert_eq!(prompt["type"], "AssignCombatDamage");
                assert_eq!(prompt["data"]["player"], json!(actor));
                assert_eq!(prompt["data"]["attacker_id"], json!(attacker));
                assert_eq!(prompt["data"]["assignment_modes"], json!([Normal]));
                assert_eq!(prompt["data"]["total_damage"], 2);
                assert_eq!(client["derived"]["combat_damage_normal_total"], 0);
            }
            let mut old_action = serde_json::to_value(&normal.action).unwrap();
            old_action["data"].as_object_mut().unwrap().remove("mode");
            apply_with_rejection(
                &mut restored,
                actor,
                serde_json::from_value(old_action).unwrap(),
            )
            .expect("historical prompt and action still accept normal assignment");
            assert_combat_result(&restored, board, Normal, attacker, &blockers);
        }
    }
}

#[test]
fn combat_damage_projection_preserves_explicit_mode_lists() {
    let (mut state, _, _) = combat_assignment_board(LoneWolfBlocked);
    let mut wire = serde_json::to_value(&state.waiting_for).unwrap();
    for modes in [&[][..], &[AsThoughUnblocked][..]] {
        // Restore explicit offers that do not include Normal so projection cannot invent it.
        wire["data"]["assignment_modes"] = json!(modes);
        state.waiting_for = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(serde_json::to_value(&state.waiting_for).unwrap(), wire);
        bind_interaction_authority(&mut state, InteractionSessionId("i-combat".into())).unwrap();
        let filtered = filter_state_for_viewer(&state, P0);
        let interaction = derive_viewer_interaction(&state, &filtered, P0);
        let [offer] = interaction.opportunities.as_slice() else {
            panic!("expected the restored interaction offer");
        };
        let InteractionOpportunityResponse::Schema {
            spec: InteractionResponseSpec::AssignDamage { modes: offered, .. },
            ..
        } = &offer.response
        else {
            panic!("expected a damage schema");
        };
        assert_modes(offered.iter().copied().map(action_mode), modes);
    }
}

fn action_mode(mode: InteractionDamageAssignmentMode) -> CombatDamageAssignmentMode {
    match mode {
        InteractionDamageAssignmentMode::Normal => CombatDamageAssignmentMode::Normal,
        InteractionDamageAssignmentMode::AsThoughUnblocked => {
            CombatDamageAssignmentMode::AsThoughUnblocked
        }
    }
}

fn assert_modes(
    actual: impl IntoIterator<Item = CombatDamageAssignmentMode>,
    expected: &[CombatDamageAssignmentMode],
) {
    let mut actual: Vec<_> = actual.into_iter().collect();
    actual.sort_unstable();
    assert_eq!(
        actual, expected,
        "every legal mode must appear exactly once"
    );
}

fn combat_assignment_board(board: CombatBoard) -> (GameState, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let db = shared_card_db().expect("committed integration card database");
    let attacker = scenario.add_real_card(
        P0,
        if board == CombatBoard::BearsDoubleBlocked {
            "Grizzly Bears"
        } else {
            "Lone Wolf"
        },
        Zone::Battlefield,
        db,
    );
    let blockers = match board {
        CombatBoard::LoneWolfBlocked => {
            vec![scenario.add_real_card(P1, "Horned Turtle", Zone::Battlefield, db)]
        }
        CombatBoard::BearsDoubleBlocked => (0..2)
            .map(|_| scenario.add_real_card(P1, "Horned Turtle", Zone::Battlefield, db))
            .collect(),
        CombatBoard::LastBlockerGone => {
            vec![scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db)]
        }
        CombatBoard::BandingBlocker => {
            vec![scenario.add_real_card(P1, "Benalish Hero", Zone::Battlefield, db)]
        }
    };
    let bolt = (board == CombatBoard::LastBlockerGone).then(|| {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db)
    });

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    let blocks: Vec<_> = blockers
        .iter()
        .map(|&blocker| (blocker, attacker))
        .collect();
    runner.declare_blockers(&blocks).unwrap();
    if let Some(bolt) = bolt {
        let outcome = runner.cast(bolt).target_object(blockers[0]).resolve();
        assert_eq!(outcome.zone_of(blockers[0]), Zone::Graveyard);
        assert!(outcome.state().stack.is_empty());
    }
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().phase == Phase::CombatDamage
        {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    let state = runner.state();
    // CR 509.1h: The attacker remains blocked even after its last blocker leaves combat.
    assert!(state
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|info| info.object_id == attacker && info.blocked));
    (state.clone(), attacker, blockers)
}

fn assert_combat_result(
    state: &GameState,
    board: CombatBoard,
    mode: CombatDamageAssignmentMode,
    attacker: ObjectId,
    blockers: &[ObjectId],
) {
    assert_eq!(state.phase, Phase::CombatDamage);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    // CR 510.1b + CR 609.4: bypass assigns all of Lone Wolf's power to the attacked player.
    let bypass = mode == CombatDamageAssignmentMode::AsThoughUnblocked;
    assert_eq!(
        state.players[usize::from(P1.0)].life,
        if bypass { 18 } else { 20 },
        "{board:?}"
    );
    match board {
        CombatBoard::LoneWolfBlocked => {
            assert_eq!(
                state
                    .objects
                    .get(&blockers[0])
                    .unwrap()
                    .damage_marked(Reader::Outside),
                if bypass { 0 } else { 2 }
            );
            // CR 510.1d + CR 609.4: assigning as though unblocked leaves the blocker's damage intact.
            assert_eq!(
                state
                    .objects
                    .get(&attacker)
                    .unwrap()
                    .damage_marked(Reader::Outside),
                1
            );
        }
        CombatBoard::BearsDoubleBlocked => {
            for blocker in blockers {
                assert_eq!(
                    state
                        .objects
                        .get(blocker)
                        .unwrap()
                        .damage_marked(Reader::Outside),
                    1
                );
            }
        }
        CombatBoard::LastBlockerGone => {
            assert_eq!(
                state
                    .objects
                    .get(&attacker)
                    .unwrap()
                    .damage_marked(Reader::Outside),
                0
            );
        }
        CombatBoard::BandingBlocker => {
            assert_eq!(
                state.objects.get(&blockers[0]).unwrap().zone,
                if bypass {
                    Zone::Battlefield
                } else {
                    Zone::Graveyard
                }
            );
            assert_eq!(
                state
                    .objects
                    .get(&attacker)
                    .unwrap()
                    .damage_marked(Reader::Outside),
                1
            );
        }
    }
}

#[test]
fn game_action_fixture_matches_curated_client_contract() {
    let parsed: GameAction = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/game_action.json"
    ))
    .unwrap();
    match parsed {
        GameAction::ChooseLegend { keep } => assert_eq!(keep.0, 1),
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn waiting_for_fixture_matches_curated_client_contract() {
    let parsed: WaitingFor = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for.json"
    ))
    .unwrap();
    match parsed {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            source_id,
            ..
        } => {
            assert_eq!(player.0, 0);
            assert_eq!(cards.len(), 2);
            assert_eq!(count, 1);
            assert_eq!(source_id.0, 99);
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn dig_choice_mode_round_trips_and_defaults_for_legacy_payloads() {
    use engine::types::game_state::DigChoiceMode;

    let mut wire: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_dig_choice.json"
    ))
    .unwrap();
    let prompt: WaitingFor = serde_json::from_value(wire.clone()).unwrap();
    assert!(matches!(
        prompt,
        WaitingFor::DigChoice {
            mode: DigChoiceMode::ReorderAllToLibraryTop,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(prompt).unwrap(), wire);

    wire["data"].as_object_mut().unwrap().remove("mode");
    let prompt: WaitingFor = serde_json::from_value(wire).unwrap();
    assert!(matches!(
        prompt,
        WaitingFor::DigChoice {
            mode: DigChoiceMode::Select,
            ..
        }
    ));
}

#[test]
fn waiting_for_choose_dungeon_fixture_matches_curated_client_contract() {
    let parsed: WaitingFor = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_choose_dungeon.json"
    ))
    .unwrap();
    match parsed {
        WaitingFor::ChooseDungeon { player, options } => {
            assert_eq!(player.0, 0);
            // Normal venture offers the AFR trio (CR 701.49a).
            assert_eq!(options.len(), 3);
            let lost_mine = options
                .iter()
                .find(|option| option.dungeon == DungeonId::LostMineOfPhandelver)
                .expect("Lost Mine offered");
            // CR 309.4a: each option previews the topmost room it enters.
            assert_eq!(lost_mine.entry_room.index, 0);
            assert_eq!(lost_mine.entry_room.name, "Cave Entrance");
            assert_eq!(lost_mine.entry_room.text, "Scry 1.");
            // The choice preview carries the whole dungeon behind the entry:
            // the card identity, every room with its edges and card geometry,
            // and the room count placing the entry within the whole.
            assert_eq!(lost_mine.room_count, 7);
            assert_eq!(lost_mine.rooms.len(), 7);
            assert_eq!(
                lost_mine.card.oracle_id,
                "5c446a7f-0301-4343-b0df-146cf2db605b"
            );
            assert_eq!(
                lost_mine.card.scryfall_id,
                "59b11ff8-f118-4978-87dd-509dc0c8c932"
            );
            assert_eq!(lost_mine.card.face_name, "Lost Mine of Phandelver");
            assert_eq!(lost_mine.rooms[0].room.name, "Cave Entrance");
            assert_eq!(lost_mine.rooms[0].next_rooms, vec![1, 2]);
            assert_eq!(lost_mine.rooms[0].marker.x_permille, 500);
            assert_eq!(lost_mine.rooms[0].marker.y_permille, 215);
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn waiting_for_priority_fixture_matches_curated_client_contract() {
    let parsed: WaitingFor = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_priority.json"
    ))
    .unwrap();
    match parsed {
        WaitingFor::Priority { player } => assert_eq!(player.0, 0),
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn waiting_for_sector_assignment_fixture_matches_curated_client_contract() {
    let parsed: WaitingFor = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_sector_assignment.json"
    ))
    .unwrap();
    match parsed {
        WaitingFor::SectorAssignment { player, creatures } => {
            assert_eq!(player.0, 1);
            assert_eq!(
                creatures,
                vec![ObjectId(10), ObjectId(11)],
                "prompt offers exactly the curated creatures"
            );
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn game_action_assign_sectors_fixture_matches_curated_client_contract() {
    use engine::types::sector::Sector;

    let parsed: GameAction = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/game_action_assign_sectors.json"
    ))
    .unwrap();
    match parsed {
        GameAction::AssignSectors { assignments } => {
            assert_eq!(assignments.len(), 2);
            assert_eq!(assignments[0].creature.0, 10);
            assert_eq!(assignments[0].sector, Sector::Alpha);
            assert_eq!(assignments[1].creature.0, 11);
            assert_eq!(assignments[1].sector, Sector::Beta);
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn waiting_for_category_choice_fixture_matches_curated_client_contract() {
    let parsed: WaitingFor = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/waiting_for_category_choice.json"
    ))
    .unwrap();
    match parsed {
        WaitingFor::CategoryChoice {
            player,
            target_player,
            categories,
            choose_filter,
            sacrifice_filter,
            source_controller,
            eligible_per_category,
            remaining_players,
            all_kept,
            scoped_players,
            ..
        } => {
            assert_eq!(player.0, 0);
            assert_eq!(target_player.0, 0);
            assert_eq!(categories.len(), 2);
            assert!(filter_contains_nonland(&choose_filter));
            assert!(filter_contains_nonland(&sacrifice_filter));
            assert_eq!(source_controller.0, 0);
            assert_eq!(eligible_per_category[0][0].0, 10);
            assert_eq!(remaining_players[0].0, 1);
            assert!(all_kept.is_empty());
            assert_eq!(scoped_players.len(), 2);
        }
        other => panic!("wrong variant: {other:?}"),
    }
}

fn filter_contains_nonland(filter: &TargetFilter) -> bool {
    match filter {
        TargetFilter::Typed(typed) => typed
            .type_filters
            .iter()
            .any(|type_filter| matches!(type_filter, TypeFilter::Non(inner) if **inner == TypeFilter::Land)),
        TargetFilter::And { filters } | TargetFilter::Or { filters } => {
            filters.iter().any(filter_contains_nonland)
        }
        TargetFilter::Not { filter } => filter_contains_nonland(filter),
        _ => false,
    }
}

#[test]
fn game_object_fixture_matches_curated_client_contract() {
    let parsed: GameObject = serde_json::from_str(include_str!(
        "../../../../fixtures/adapter-contract/game_object.json"
    ))
    .unwrap();
    assert_eq!(parsed.name, "Fixture Bear");
    assert_eq!(parsed.id.0, 1);
    assert_eq!(parsed.card_id.0, 100);
    assert_eq!(parsed.power(Reader::Outside), Some(2));
    assert_eq!(parsed.toughness(Reader::Outside), Some(2));
}

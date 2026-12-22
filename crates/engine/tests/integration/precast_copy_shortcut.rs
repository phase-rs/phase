//! Production-path regression coverage for the finite, pre-cast Witherbloom
//! Apprentice + Chain of Smog shortcut.

use engine::game::object_reads::Reader;
use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::derived_views::{derive_views, AutoPassRefusal};
use engine::game::engine::{apply, apply_as_current, ShortenRefusal};
use engine::game::game_object::GameObject;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{add_to_zone, remove_from_zone};
use engine::game::EngineError;
use engine::game::{filter_state_for_viewer, normalize_untrusted_restore};
use engine::types::ability::{
    CardSelectionMode, ContinuousModification, CopyRetargetPermission, Effect, QuantityExpr,
    QuantityModification, ReplacementDefinition, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::{GameAction, PrecastCopyShortcutResponse, ResolveAllScope};
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    AutoPassRequest, CastPaymentMode, GameState, TrustedGameStateEnvelope, TurnBoundary, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const CHAIN_OF_SMOG: &str =
    "Target player discards two cards. That player may copy this spell and may choose a new target for that copy.";

fn witherbloom_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/mtgjson/test_fixture.json"),
        )
        .expect("parser fixture must contain Witherbloom Apprentice")
    })
}

pub(super) fn setup_shortcut(player_count: u8) -> (GameRunner, ObjectId, ObjectId) {
    setup_shortcut_with(player_count, |_| {})
}

fn setup_shortcut_with(
    player_count: u8,
    extra: impl FnOnce(&mut GameScenario),
) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(player_count, 4_242);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 20);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    let chain = scenario
        .add_spell_to_hand_from_oracle(P0, "Chain of Smog", false, CHAIN_OF_SMOG)
        .id();
    let reserve_chain = scenario
        .add_spell_to_library_top(P0, "Chain of Smog", false)
        .from_oracle_text(CHAIN_OF_SMOG)
        .id();
    scenario.add_bolt_to_hand(P1);
    extra(&mut scenario);
    (scenario.build(), chain, reserve_chain)
}

#[test]
fn accepting_chain_publishes_one_serra_avatar_boundary() {
    // Chain of Smog: "Target player discards two cards. That player may copy this spell and may choose a new target for that copy."
    // Witherbloom Apprentice: "Magecraft — Whenever you cast or copy an instant or sorcery spell, each opponent loses 1 life and you gain 1 life."
    // Serra Avatar: "Serra Avatar's power and toughness are each equal to your life total.\nWhen Serra Avatar is put into a graveyard from anywhere, shuffle it into its owner's library."
    let db = crate::support::shared_card_db().expect("required Serra Avatar fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db);
    let chain = scenario.add_real_card(P0, "Chain of Smog", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
    }
    let mut runner = scenario.build();
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .unwrap();
    let before_life = runner.state().players[0].life;
    assert_eq!(before_life, 20);
    let result = runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Accept,
        })
        .unwrap();
    let glows: Vec<_> = result
        .events
        .iter()
        .map(|event| serde_json::to_value(event).unwrap())
        .filter(|event| event["data"]["kind"] == "BoundaryPresentation")
        .collect();
    assert_eq!(runner.state().players[0].life, 24);
    assert_eq!(
        glows,
        vec![serde_json::json!({"type":"PowerToughnessChanged","data":{
            "object_id":avatar,"incarnation":runner.state().objects[&avatar].incarnation,
            "kind":"BoundaryPresentation","power":24,"toughness":24,"power_delta":4,"toughness_delta":4
        }})]
    );
    assert!(result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::LifeChanged { .. })));
    assert!(!result.log_entries.is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

pub(super) fn cast_to_offer(runner: &mut GameRunner, chain: ObjectId) -> u64 {
    let card_id = runner.state().objects[&chain].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chain,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Chain through the normal pipeline");

    for _ in 0..8 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P0)),
                })
                .expect("target Chain at its caster"),
            WaitingFor::PrecastCopyShortcutOffer { epoch, .. } => return epoch,
            other => panic!("expected target selection or pre-cast offer, got {other:?}"),
        };
    }
    panic!("cast pipeline did not reach the pre-cast offer")
}

fn cast_to_target_selection(runner: &mut GameRunner, chain: ObjectId) {
    let card_id = runner.state().objects[&chain].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chain,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Chain through the normal pipeline");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
}

fn add_copy_count_replacement(
    runner: &mut GameRunner,
    controller: PlayerId,
    zone: Zone,
    modification: Option<QuantityModification>,
) {
    let state = runner.state_mut();
    let staff_id = ObjectId(state.next_object_id);
    state.next_object_id += 1;
    let mut staff = GameObject::new(
        staff_id,
        CardId(staff_id.0),
        controller,
        "Twinning Staff".to_string(),
        zone,
    );
    let definition = ReplacementDefinition::new(ReplacementEvent::CopySpell);
    staff.replacement_definitions = vec![match modification {
        Some(modification) => definition.quantity_modification(modification),
        None => definition,
    }]
    .into();
    state.objects.insert(staff_id, staff);
    if zone == Zone::Battlefield {
        state.battlefield.push_back(staff_id);
    }
}

fn add_twinning_staff_replacement(runner: &mut GameRunner) {
    add_copy_count_replacement(
        runner,
        P0,
        Zone::Battlefield,
        Some(QuantityModification::Plus { value: 1 }),
    );
}

fn assert_ordinary_priority_without_offer(runner: &mut GameRunner, chain: ObjectId) {
    cast_to_target_selection(runner, chain);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("hostile route remains a normal cast");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::PrecastCopyShortcutOffer { .. }
                | WaitingFor::RespondToPrecastCopyShortcut { .. }
        ),
        "an unproven route must not enter a shortcut protocol wait"
    );
    runner
        .act(GameAction::PassPriority)
        .expect("ordinary priority remains passable after the rejected route");
}

fn assert_noncanonical_chain_is_not_offered(mutator: impl FnOnce(&mut ResolvedAbility)) {
    let (mut runner, chain, _) = setup_shortcut(2);
    cast_to_target_selection(&mut runner, chain);
    let WaitingFor::TargetSelection { pending_cast, .. } = &mut runner.state_mut().waiting_for
    else {
        panic!("target selection retains the announced spell");
    };
    mutator(&mut pending_cast.ability);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("the mutated spell remains castable through target selection");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::PrecastCopyShortcutOffer { .. }
        ),
        "only the exact deterministic Chain route may receive an offer"
    );
}

fn resolve_declined_chain_to_empty_priority(runner: &mut GameRunner) {
    for _ in 0..32 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0)
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("normal priority pass while resolving declined Chain"),
            WaitingFor::DiscardChoice { cards, count, .. } => runner
                .act(GameAction::SelectCards {
                    cards: cards.iter().take(count).copied().collect(),
                })
                .expect("submit the only legal discard selection"),
            WaitingFor::OptionalEffectChoice { .. } => runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .expect("decline the ordinary Chain copy"),
            other => panic!("declined Chain reached an unexpected prompt: {other:?}"),
        };
    }
    panic!("declined Chain did not settle at ordinary P0 priority")
}

fn precast_shortcut_response_state() -> GameState {
    let mut state = GameState::new_two_player(42);
    state.phase = Phase::PreCombatMain;
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::RespondToPrecastCopyShortcut {
        player: P1,
        epoch: 7,
        breakpoint_ids: vec![99, 100],
        remaining_players: Vec::new(),
    };
    state
}

/// CR 732.2b: the responder is issued the accept and one shorten per breakpoint issued to it, and
/// nothing else; which one it answers with is the chooser's decision.
#[test]
fn precast_responder_is_issued_accept_and_each_of_its_breakpoints() {
    let state = precast_shortcut_response_state();

    let issued: Vec<GameAction> = engine::ai_support::candidate_actions(&state)
        .into_iter()
        .map(|candidate| candidate.action)
        .collect();
    assert_eq!(
        issued,
        [
            PrecastCopyShortcutResponse::Accept,
            PrecastCopyShortcutResponse::Shorten { breakpoint_id: 99 },
            PrecastCopyShortcutResponse::Shorten { breakpoint_id: 100 },
        ]
        .map(|response| GameAction::PrecastCopyShortcut { epoch: 7, response })
    );
}

/// CR 117.3c: `run_post_action_pipeline_from` leaves the first post-cast
/// priority window with the caster, even during another player's turn.
#[test]
fn precast_offer_uses_nonactive_casters_semantic_priority_after_cast_triggers() {
    let (mut runner, chain, _) = setup_shortcut(2);
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state
            .objects
            .get_mut(&chain)
            .unwrap()
            .keywords
            .push(Keyword::Flash);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }

    let epoch = cast_to_offer(&mut runner, chain);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PrecastCopyShortcutOffer { proposer, epoch: offered, .. }
            if proposer == P0 && offered == epoch
    ));
    assert_eq!(
        runner.state().stack.len(),
        2,
        "the Witherbloom cast trigger remains above the original Chain"
    );
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().priority_player, P0);
}

/// CR 117.3c + CR 723.5: P1 submits P0's controlled cast, but the semantic
/// offer owner remains P0.
#[test]
fn precast_offer_keeps_controlled_caster_as_semantic_owner() {
    let (mut runner, chain, _) = setup_shortcut(2);
    {
        let state = runner.state_mut();
        state.turn_decision_controller = Some(P1);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }

    let epoch = cast_to_offer(&mut runner, chain);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::PrecastCopyShortcutOffer { proposer, epoch: offered, .. }
            if proposer == P0 && offered == epoch
    ));
    assert_eq!(runner.state().priority_player, P1);
}

/// The authorized turn controller submits the controlled caster's proposal or
/// decline through the public action boundary; an unauthorized semantic
/// identity cannot bypass that authority.
#[test]
fn precast_controlled_caster_uses_authorized_submitter_for_protocol_actions() {
    let (mut proposed, chain, _) = setup_shortcut(2);
    {
        let state = proposed.state_mut();
        state.turn_decision_controller = Some(P1);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }
    let epoch = cast_to_offer(&mut proposed, chain);

    apply(
        proposed.state_mut(),
        P1,
        GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        },
    )
    .expect("the controller submits P0's proposal through the normal action boundary");
    assert!(matches!(
        proposed.state().waiting_for,
        WaitingFor::RespondToPrecastCopyShortcut { player, .. } if player == P1
    ));
    apply(
        proposed.state_mut(),
        P1,
        GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Accept,
        },
    )
    .expect("the responder's normal action-boundary response remains authorized");

    let (mut declined, chain, _) = setup_shortcut(2);
    {
        let state = declined.state_mut();
        state.turn_decision_controller = Some(P1);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }
    let epoch = cast_to_offer(&mut declined, chain);
    let decline = GameAction::PrecastCopyShortcut {
        epoch,
        response: PrecastCopyShortcutResponse::Decline,
    };
    assert!(
        apply(declined.state_mut(), P0, decline.clone()).is_err(),
        "the controlled semantic owner cannot bypass its turn controller"
    );
    apply(declined.state_mut(), P1, decline)
        .expect("the controller submits P0's decline through the normal action boundary");
    assert!(matches!(
        declined.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert_eq!(declined.state().priority_player, P1);
}

/// A controlled board at the pre-cast offer, with `turn_decision_controller`
/// latched onto P1 and P0 the offer's proposer.
fn controlled_offer(controller: Option<PlayerId>) -> (GameRunner, u64) {
    let (mut runner, chain, _) = setup_shortcut(2);
    {
        let state = runner.state_mut();
        state.turn_decision_controller = controller;
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }
    let epoch = cast_to_offer(&mut runner, chain);
    (runner, epoch)
}

fn protocol_action(epoch: u64, response: PrecastCopyShortcutResponse) -> GameAction {
    GameAction::PrecastCopyShortcut { epoch, response }
}

/// CR 723.5: submitter authorization is settled at the action boundary, so the
/// protocol handler resolves the response against the prompt it answers and the
/// owner-derived boundary form reaches it under control.
#[test]
fn a_controlled_offer_is_proposed_and_declined_through_the_owner_derived_boundary() {
    for controller in [Some(P1), None] {
        let (mut proposed, epoch) = controlled_offer(controller);
        apply_as_current(
            proposed.state_mut(),
            protocol_action(
                epoch,
                PrecastCopyShortcutResponse::Propose { route_id: epoch },
            ),
        )
        .expect("the proposal reaches the handler through the owner-derived boundary");
        assert!(
            matches!(
                proposed.state().waiting_for,
                WaitingFor::RespondToPrecastCopyShortcut { .. }
            ),
            "controller={controller:?} must advance to the responder wait, got {:?}",
            proposed.state().waiting_for
        );

        let (mut declined, epoch) = controlled_offer(controller);
        apply_as_current(
            declined.state_mut(),
            protocol_action(epoch, PrecastCopyShortcutResponse::Decline),
        )
        .expect("the decline reaches the handler through the owner-derived boundary");
        assert!(
            matches!(
                declined.state().waiting_for,
                WaitingFor::Priority { player } if player == P0
            ),
            "controller={controller:?} must return priority to the caster, got {:?}",
            declined.state().waiting_for
        );
    }
}

/// The deletion moved no authorization: the controlled proposer still cannot
/// submit its own response, and a proposal that does not name the live offer's
/// route is still refused by the conjunct that survives.
#[test]
fn a_controlled_offer_still_refuses_an_unauthorized_submitter_and_a_stale_route() {
    let (mut runner, epoch) = controlled_offer(Some(P1));
    assert!(
        matches!(
            apply(
                runner.state_mut(),
                P0,
                protocol_action(epoch, PrecastCopyShortcutResponse::Decline)
            ),
            Err(EngineError::WrongPlayer)
        ),
        "the controlled semantic owner is not an authorized submitter"
    );
    assert!(
        apply(
            runner.state_mut(),
            P1,
            protocol_action(
                epoch,
                PrecastCopyShortcutResponse::Propose {
                    route_id: epoch ^ 1
                }
            )
        )
        .is_err(),
        "a proposal must still name the live offer's route"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PrecastCopyShortcutOffer { .. }
        ),
        "both refusals leave the offer standing"
    );

    apply(
        runner.state_mut(),
        P1,
        protocol_action(
            epoch,
            PrecastCopyShortcutResponse::Propose { route_id: epoch },
        ),
    )
    .expect("the same board accepts the authorized submitter's live-route proposal");
}

/// CR 732.2b-c: every responder answers after a shorten and the selected
/// prefix replays exactly once at the end. P1 holds a printed Lightning Bolt
/// ("Lightning Bolt deals 3 damage to any target.") and a Mountain, so it has a
/// different game choice to name; P2 holds nothing and only accepts.
#[test]
fn precast_three_seat_shorten_waits_for_every_responder_and_replays_once() {
    let (mut runner, chain) = setup_shortcut_holding(3, |seat| {
        if seat == P1 {
            BOLT_AND_MOUNTAIN
        } else {
            NOTHING
        }
    });
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("proposer declares the issued route");

    let p1_breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut {
            player,
            epoch: response_epoch,
            breakpoint_ids,
            remaining_players,
        } => {
            assert_eq!(player, P1);
            assert_eq!(response_epoch, epoch);
            assert_eq!(remaining_players, vec![P2]);
            assert_eq!(breakpoint_ids.len(), 1);
            breakpoint_ids[0]
        }
        other => panic!("expected P1 shortcut response, got {other:?}"),
    };

    assert!(runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: p1_breakpoint.wrapping_add(10_000),
            },
        })
        .is_err());

    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: p1_breakpoint,
            },
        })
        .expect("P1 may select its own engine-issued breakpoint");
    let p2_epoch = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut {
            player,
            epoch,
            breakpoint_ids,
            remaining_players,
        } => {
            assert_eq!(player, P2, "a shorter does not skip later responders");
            assert!(remaining_players.is_empty());
            assert_eq!(breakpoint_ids.len(), 1);
            epoch
        }
        other => panic!("expected P2 response after P1 shortens, got {other:?}"),
    };
    assert!(runner
        .act(GameAction::PrecastCopyShortcut {
            epoch: p2_epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: p1_breakpoint,
            },
        })
        .is_err());

    let result = runner
        .act(GameAction::PrecastCopyShortcut {
            epoch: p2_epoch,
            response: PrecastCopyShortcutResponse::Accept,
        })
        .expect("the final responder accepts, so P1's prefix is the one replayed");
    assert!(result
        .events
        .iter()
        .all(|event| !matches!(event, GameEvent::SpellCopied { .. })));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert!(runner.state().priority_passes.contains(&P0));
    assert!(!runner.state().priority_passes.contains(&P1));
    assert_eq!(runner.state().stack.len(), 2);
    assert!(runner
        .act(GameAction::PrecastCopyShortcut {
            epoch: p2_epoch,
            response: PrecastCopyShortcutResponse::Accept,
        })
        .is_err());
}

/// The gate also returns `Err` for any `?` failure while rebuilding the boundary
/// (e.g. a breakpoint that no longer matches its transcript), so a bare `is_err()`
/// would pass for the wrong reason. A refusal for "no different choice" is
/// `InvalidAction` carrying `ShortenRefusal::NoDifferentChoice`'s reason.
fn assert_refused_for_no_different_choice<T>(result: Result<T, EngineError>, context: &str) {
    match result {
        Err(EngineError::InvalidAction(message)) => assert!(
            message.contains(ShortenRefusal::NoDifferentChoice.reason()),
            "{context}: refused, but not as no-different-choice: {message}"
        ),
        Err(other) => panic!("{context}: refused with the wrong error: {other:?}"),
        Ok(_) => panic!("{context}: the shorten was accepted"),
    }
}

/// CR 732.2b: P1 holds a payable Lightning Bolt ("Lightning Bolt deals 3 damage
/// to any target.") and a Mountain; P2 holds nothing. P1 shortens, P2 has only a
/// pass at its own breakpoint so its Shorten is refused and its answer stays
/// open, then P2's Accept takes P1's earlier prefix. Removing or loosening the
/// gate for a later responder flips P2's Shorten to `Ok`; the gate runs before
/// any state write, so the refused Shorten leaves P1's Shorten standing.
#[test]
fn precast_a_refused_shorten_leaves_an_earlier_shorten_standing() {
    let (mut runner, chain) = setup_shortcut_holding(3, |seat| {
        if seat == P1 {
            BOLT_AND_MOUNTAIN
        } else {
            NOTHING
        }
    });
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("proposer declares the issued route");

    let WaitingFor::RespondToPrecastCopyShortcut {
        player,
        breakpoint_ids,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected P1's response window");
    };
    assert_eq!(player, P1);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint_ids[0],
            },
        })
        .expect("P1 holds a castable Lightning Bolt, a different choice");

    // Positive reach-guard: the window moved on to P2 with its own issued breakpoint.
    let WaitingFor::RespondToPrecastCopyShortcut {
        player,
        breakpoint_ids,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected P2's response window after P1 shortens");
    };
    assert_eq!(player, P2);
    assert_eq!(breakpoint_ids.len(), 1);
    let before = runner.state().waiting_for.clone();
    assert_refused_for_no_different_choice(
        runner.act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint_ids[0],
            },
        }),
        "P2 has nothing but a pass at its own breakpoint",
    );
    assert_eq!(runner.state().waiting_for, before, "P2's answer stays open");

    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Accept,
        })
        .expect("accepting stays available");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 },
        "P1's earlier shorten still stands"
    );
    assert_eq!(runner.state().stack.len(), 2);
    assert!(runner.state().priority_passes.contains(&P0));
    assert!(!runner.state().priority_passes.contains(&P1));
    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "P1 still owes a different choice (CR 732.2c)"
    );
}

/// What an opponent holds at its response window: Lightning Bolt ("Lightning
/// Bolt deals 3 damage to any target.") and a Mountain ("({T}: Add {R}.)") to
/// cast it with, the Mountain untapped unless `tapped`.
#[derive(Clone, Copy)]
struct Hand {
    bolt: bool,
    mountain: bool,
    tapped: bool,
}

const NOTHING: Hand = Hand {
    bolt: false,
    mountain: false,
    tapped: false,
};
const BOLT_AND_MOUNTAIN: Hand = Hand {
    bolt: true,
    mountain: true,
    tapped: false,
};
const BOLT_NO_MANA: Hand = Hand {
    bolt: true,
    mountain: false,
    tapped: false,
};
const MOUNTAIN_ONLY: Hand = Hand {
    bolt: false,
    mountain: true,
    tapped: false,
};
const TAPPED_MOUNTAIN_ONLY: Hand = Hand {
    bolt: false,
    mountain: true,
    tapped: true,
};

/// P0 casts Chain of Smog with Witherbloom Apprentice out, as in
/// [`setup_shortcut`]; each opponent `seat` holds `hands(seat)`.
fn setup_shortcut_holding(
    player_count: u8,
    hands: impl Fn(PlayerId) -> Hand,
) -> (GameRunner, ObjectId) {
    setup_shortcut_holding_with(player_count, hands, |_, _| {})
}

/// [`setup_shortcut_holding`], with `extra` adding cards to the scenario (from the integration
/// fixture database) before it is built.
fn setup_shortcut_holding_with(
    player_count: u8,
    hands: impl Fn(PlayerId) -> Hand,
    extra: impl FnOnce(&mut GameScenario, &'static CardDatabase),
) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(player_count, 4_242);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    let chain = scenario.add_real_card(P0, "Chain of Smog", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
    }
    let mut tapped_mountains = Vec::new();
    for seat in (1..player_count).map(PlayerId) {
        let hand = hands(seat);
        if hand.bolt {
            scenario.add_real_card(seat, "Lightning Bolt", Zone::Hand, db);
        }
        if hand.mountain {
            let mountain = scenario.add_real_card(seat, "Mountain", Zone::Battlefield, db);
            if hand.tapped {
                tapped_mountains.push(mountain);
            }
        }
    }
    extra(&mut scenario, db);
    let mut runner = scenario.build();
    for mountain in tapped_mountains {
        runner
            .state_mut()
            .objects
            .get_mut(&mountain)
            .expect("the scenario built the Mountain")
            .tapped = true;
    }
    (runner, chain)
}

/// The Mountain `seat` controls on the battlefield.
fn mountain_of(runner: &GameRunner, seat: PlayerId) -> ObjectId {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &state.objects[id];
            object.name == "Mountain" && object.controller == seat
        })
        .expect("the seat holds a Mountain")
}

fn shorten_action(epoch: u64, breakpoint_id: u64) -> GameAction {
    GameAction::PrecastCopyShortcut {
        epoch,
        response: PrecastCopyShortcutResponse::Shorten { breakpoint_id },
    }
}

fn accept_action(epoch: u64) -> GameAction {
    GameAction::PrecastCopyShortcut {
        epoch,
        response: PrecastCopyShortcutResponse::Accept,
    }
}

/// Declare the route, accept for every earlier responder, and stop at `responder`'s window;
/// returns the breakpoint id issued to it.
fn respond_up_to(runner: &mut GameRunner, epoch: u64, responder: PlayerId) -> u64 {
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    loop {
        let WaitingFor::RespondToPrecastCopyShortcut {
            player,
            breakpoint_ids,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "expected a responder window, got {:?}",
                runner.state().waiting_for
            )
        };
        if player == responder {
            return breakpoint_ids[0];
        }
        runner
            .act(accept_action(epoch))
            .expect("an earlier responder accepts");
    }
}

/// Tap `seat`'s Mountain through the action the grouped board map offers for it.
fn tap_mountain(runner: &mut GameRunner, seat: PlayerId) -> Result<(), EngineError> {
    let mountain = mountain_of(runner, seat);
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let selection = grouped
        .get(&mountain)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
            _ => None,
        })
        .expect("the grouped board map offers the untapped Mountain's mana ability");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
}

/// CR 732.2b: a responder may shorten a proposal only "by naming a place where
/// they will make a game choice that's different than what's been proposed".
/// CR 732.2c then makes them "make a different game choice". Chain of Smog
/// ("Target player discards two cards. That player may copy this spell and may
/// choose a new target for that copy.") with Witherbloom Apprentice's Magecraft
/// is proposed. A responder may shorten when it has any legal action other than
/// the pass (CR 732.1: a game choice is "either taking an action or passing
/// priority"), and that includes a mana ability (CR 605.3a: a player may
/// activate one whenever they have priority): a printed Mountain ("({T}: Add
/// {R}.)") that is untapped, alone or with a Lightning Bolt ("Lightning Bolt
/// deals 3 damage to any target."). It may not when its only choice is the
/// pass: nothing in hand, a Lightning Bolt it has no mana for, or a tapped
/// Mountain. The engine then refuses the Shorten and leaves the answer open.
/// Checked for each responder seat at every seat count, the other seats holding
/// nothing.
#[test]
fn precast_shorten_is_admitted_exactly_where_the_responder_has_a_legal_action() {
    for seats in [2u8, 3, 4] {
        for responder in (1..seats).map(PlayerId) {
            for (label, hand, admitted) in [
                ("nothing", NOTHING, false),
                ("Bolt without a land", BOLT_NO_MANA, false),
                ("tapped Mountain", TAPPED_MOUNTAIN_ONLY, false),
                ("untapped Mountain", MOUNTAIN_ONLY, true),
                ("Bolt and Mountain", BOLT_AND_MOUNTAIN, true),
            ] {
                let context = format!("{seats} seats, {responder:?}, {label}");
                let (mut runner, chain) =
                    setup_shortcut_holding(
                        seats,
                        |seat| {
                            if seat == responder {
                                hand
                            } else {
                                NOTHING
                            }
                        },
                    );
                let epoch = cast_to_offer(&mut runner, chain);
                let breakpoint = respond_up_to(&mut runner, epoch, responder);
                let before = runner.state().waiting_for.clone();
                let result = runner.act(shorten_action(epoch, breakpoint));
                if admitted {
                    result.unwrap_or_else(|error| panic!("{context}: should shorten: {error:?}"));
                    // A shorter does not skip later responders; each of them holds nothing.
                    while matches!(
                        runner.state().waiting_for,
                        WaitingFor::RespondToPrecastCopyShortcut { .. }
                    ) {
                        runner
                            .act(accept_action(epoch))
                            .expect("a later responder accepts");
                    }
                    assert_eq!(
                        runner.state().waiting_for,
                        WaitingFor::Priority { player: responder },
                        "{context}: the shortened route stops at the responder"
                    );
                    assert!(
                        runner.act(GameAction::PassPriority).is_err(),
                        "{context}: the responder must make a different choice (CR 732.2c)"
                    );
                } else {
                    assert_refused_for_no_different_choice(result, &context);
                    assert_eq!(
                        runner.state().waiting_for,
                        before,
                        "{context}: the answer stays open"
                    );
                    runner
                        .act(accept_action(epoch))
                        .expect("accepting stays available");
                }
            }
        }
    }
}

/// CR 732.1 + CR 605.3a + CR 117.1d: Chain of Smog ("Target player discards two
/// cards. That player may copy this spell and may choose a new target for that
/// copy.") with Witherbloom Apprentice's Magecraft ("Whenever you cast or copy an
/// instant or sorcery spell, each opponent loses 1 life and you gain 1 life.") is
/// proposed, and the responder holds only an untapped Mountain ("({T}: Add {R}.)").
/// Tapping it is an action, so naming its place is a different game choice
/// (CR 732.2b): Shorten is accepted, the tap discharges CR 732.2c's requirement,
/// and the pass after it is the engine's ordinary flow for the shortened prefix.
/// Reverting the counted mana reading refuses the Shorten, so the first step fails.
#[test]
fn precast_shorten_by_a_mana_only_responder_then_tap_then_pass_runs_in_order() {
    for seats in [2u8, 3, 4] {
        let responder = P1;
        let (mut runner, chain) = setup_shortcut_holding(seats, |seat| {
            if seat == responder {
                MOUNTAIN_ONLY
            } else {
                NOTHING
            }
        });
        let mountain = mountain_of(&runner, responder);
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, responder);

        // 1. Shorten is accepted.
        runner
            .act(shorten_action(epoch, breakpoint))
            .unwrap_or_else(|error| {
                panic!("{seats} seats: a Mountain's mana ability is a different choice: {error:?}")
            });
        // A shorter does not skip later responders; each holds nothing, so its own Shorten is
        // refused and it accepts.
        while let WaitingFor::RespondToPrecastCopyShortcut {
            player,
            breakpoint_ids,
            ..
        } = runner.state().waiting_for.clone()
        {
            assert_ne!(player, responder, "{seats} seats");
            assert_refused_for_no_different_choice(
                runner.act(shorten_action(epoch, breakpoint_ids[0])),
                &format!("{seats} seats: {player:?} holds nothing"),
            );
            runner
                .act(accept_action(epoch))
                .expect("a later responder accepts");
        }

        // Reach guards: the route stopped at the Mountain holder, who may not pass yet, and the
        // board offers the tap (the flat list holds neither the pass nor the tap).
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: responder },
            "{seats} seats"
        );
        assert!(
            runner.act(GameAction::PassPriority).is_err(),
            "{seats} seats: CR 732.2c withholds the pass before a different choice"
        );
        let (flat, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
        assert!(
            !flat.contains(&GameAction::PassPriority),
            "{seats} seats: the latch withholds the pass from the flat list"
        );
        assert!(
            grouped.get(&mountain).is_some_and(|actions| actions
                .iter()
                .any(|action| matches!(action, GameAction::TapLandForMana { .. }))),
            "{seats} seats: the grouped board map offers the tap"
        );
        assert_eq!(runner.state().stack.len(), 2, "{seats} seats");
        let stack_at_breakpoint = runner.state().stack.clone();

        // 2. Tap: accepted, the Mountain is tapped, nothing used the stack (CR 605.3b).
        tap_mountain(&mut runner, responder)
            .expect("the Mountain's mana ability is accepted at the shortened boundary");
        assert!(runner.state().objects[&mountain].tapped, "{seats} seats");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: responder },
            "{seats} seats"
        );
        assert_eq!(runner.state().stack, stack_at_breakpoint, "{seats} seats");

        // 3. Pass: accepted now that the tap discharged the requirement.
        runner
            .act(GameAction::PassPriority)
            .expect("the tap discharged the requirement, so the pass is accepted");
    }
}

/// CR 732.2b: with no legal action but the pass there is no different choice to
/// name. A tapped Mountain ("({T}: Add {R}.)") alone, a Lightning Bolt ("Lightning
/// Bolt deals 3 damage to any target.") with no land, and an empty hand are each
/// refused with the no-different-choice reason and no state change, at every seat
/// count. The tapped-Mountain board pairs with the untapped one: untapping the
/// same Mountain admits the same Shorten, so the refusal is decided by the absence
/// of an action. Accepting the always-admitting reading flips every refusal here.
#[test]
fn precast_shorten_is_refused_with_no_usable_mana_source_and_no_other_action() {
    for seats in [2u8, 3, 4] {
        for (label, hand) in [
            ("tapped Mountain only", TAPPED_MOUNTAIN_ONLY),
            ("Bolt without a land", BOLT_NO_MANA),
            ("nothing", NOTHING),
        ] {
            let context = format!("{seats} seats, {label}");
            let responder = P1;
            let (mut runner, chain) =
                setup_shortcut_holding(
                    seats,
                    |seat| {
                        if seat == responder {
                            hand
                        } else {
                            NOTHING
                        }
                    },
                );
            let epoch = cast_to_offer(&mut runner, chain);
            let breakpoint = respond_up_to(&mut runner, epoch, responder);
            let before = runner.state().clone();
            assert_refused_for_no_different_choice(
                runner.act(shorten_action(epoch, breakpoint)),
                &context,
            );
            assert_eq!(
                runner.state().waiting_for,
                before.waiting_for,
                "{context}: the refusal keeps the answer open"
            );
            assert_eq!(runner.state().stack.len(), before.stack.len(), "{context}");
            assert_eq!(
                runner.state().priority_passes,
                before.priority_passes,
                "{context}"
            );
            assert_eq!(
                runner.state().state_revision,
                before.state_revision,
                "{context}: no state is written before the gate"
            );
            // Positive control: the same board with the Mountain untapped is admitted. The clone
            // starts with a cold admission memo (a copy never inherits a verdict), so editing it
            // without a revision bump cannot be answered from the refusal computed above.
            if hand.mountain && hand.tapped {
                let mut control = runner.state().clone();
                control
                    .objects
                    .get_mut(&mountain_of(&runner, responder))
                    .expect("the Mountain exists")
                    .tapped = false;
                apply(&mut control, responder, shorten_action(epoch, breakpoint))
                    .expect("untapping the Mountain makes the same Shorten admissible");
            }
            runner
                .act(accept_action(epoch))
                .expect("accepting stays available");
        }
    }
}

/// CR 732.2b: P1's zero place on the route is the breakpoint the offer issued it. Lightning Bolt
/// ("Lightning Bolt deals 3 damage to any target.") on Witherbloom Apprentice defuses the route
/// once it resolves; at the place, with the Apprentice alive and Chain of Smog on the stack, it is
/// not defused.
#[test]
fn pd1_bolting_the_apprentice_defuses_the_precast_route() {
    use engine::ai_support::{
        precast_defused, recorded_answer, shortened_priority_state, zero_place_shorten,
        ZeroPlaceStop,
    };
    let (mut runner, chain) = setup_shortcut_holding(3, |seat| {
        if seat == P1 {
            BOLT_AND_MOUNTAIN
        } else {
            NOTHING
        }
    });
    let epoch = cast_to_offer(&mut runner, chain);
    let breakpoint = respond_up_to(&mut runner, epoch, P1);
    let window = runner.state().clone();
    let shorten = shorten_action(epoch, breakpoint);
    let stop = ZeroPlaceStop::Precast { caster: P0 };
    assert_eq!(
        zero_place_shorten(&window, P1),
        Some((shorten.clone(), stop))
    );
    assert_eq!(recorded_answer(&window, &window), None);
    let apprentice = (window.battlefield.iter().copied())
        .find(|id| window.objects[id].name == "Witherbloom Apprentice")
        .expect("the Apprentice");

    // CR 117.4: once P1 and P2 pass at the place, the original Chain of Smog resolves first.
    let place = shortened_priority_state(&window, P1, &shorten).expect("P1's breakpoint place");
    assert!(place.stack.iter().any(|entry| entry.id == chain));
    assert!(place.battlefield.contains(&apprentice));
    assert!(!precast_defused(&window, &place));

    runner.act(shorten).expect("P1 shortens at its breakpoint");
    let WaitingFor::RespondToPrecastCopyShortcut { epoch, .. } = runner.state().waiting_for else {
        panic!("{:?}", runner.state().waiting_for);
    };
    runner.act(accept_action(epoch)).expect("P2 accepts");
    let bolt = (runner.state().players[1].hand.iter().copied())
        .find(|id| runner.state().objects[id].name == "Lightning Bolt")
        .expect("P1's Bolt");
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Bolt at the place");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(apprentice)),
        })
        .expect("target the Apprentice");
    let entries: Vec<ObjectId> = (runner.state().stack.iter())
        .filter(|entry| entry.source_id == bolt)
        .map(|entry| entry.id)
        .collect();
    assert_eq!(entries.len(), 1);

    // CR 117.3d: P1 and P2 pass, so P0 holds priority with Bolt on the stack.
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("a pass");
    }
    assert!(!stop.settled(runner.state(), &entries));
    // CR 117.4 + CR 117.3b: P0's pass completes the round, Bolt resolves, and the active player,
    // the caster, holds priority.
    runner.act(GameAction::PassPriority).expect("a pass");
    let s = runner.state();
    assert!(stop.settled(s, &entries));
    assert!(s.stack.iter().any(|entry| entry.id == chain));
    assert!(!s.battlefield.contains(&apprentice));
    assert!(precast_defused(&window, s));
}

/// The responder `viewer`'s typed exact choices at a pre-cast response window: the opportunity's
/// id and each choice's id with the shortcut response its surface names.
fn precast_exact_choices(
    state: &GameState,
    viewer: PlayerId,
) -> (
    engine::types::interaction::InteractionId,
    Vec<(
        engine::types::interaction::InteractionChoiceId,
        engine::types::interaction::InteractionShortcutResponseCode,
    )>,
) {
    use engine::game::interaction::derive_viewer_interaction;
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionPresentationSurface,
    };

    let filtered = filter_state_for_viewer(state, viewer);
    let view = derive_viewer_interaction(state, &filtered, viewer);
    assert!(view.can_submit, "reach guard: {viewer:?} is the submitter");
    let [opportunity] = &view.opportunities[..] else {
        panic!("one opportunity at the response window")
    };
    let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
        panic!("the response window is projected as exact choices")
    };
    let offered = choices
        .iter()
        .filter_map(|choice| {
            choice.surfaces.iter().find_map(|surface| match surface {
                InteractionPresentationSurface::ShortcutResponse { response } => {
                    Some((choice.id.clone(), *response))
                }
                _ => None,
            })
        })
        .collect();
    (opportunity.interaction_id.clone(), offered)
}

/// CR 732.2b: the responder's exact-choice projection offers Shorten exactly when the reducer
/// accepts it, so the client is never shown a button the reducer refuses. Boards: an empty hand,
/// a Lightning Bolt ("Lightning Bolt deals 3 damage to any target.") with no land, a tapped
/// Mountain ("({T}: Add {R}.)"), an untapped Mountain, and the Bolt with the Mountain; the first
/// and the last responder at 2, 3 and 4 seats. The reducer's verdict is also asserted against the
/// board table, so the projection is never checked only against its own source. Reverting the
/// projection to offer every issued breakpoint, or to the loop reading, flips a row here.
#[test]
fn precast_exact_choices_offer_shorten_exactly_when_the_reducer_accepts_it() {
    use engine::game::interaction::{bind_interaction_authority, preview_interaction};
    use engine::types::interaction::{
        InteractionPreviewRequest, InteractionPreviewStatus, InteractionResponse,
        InteractionSessionId, InteractionShortcutResponseCode, PreviewRequestId,
    };

    for seats in [2u8, 3, 4] {
        for responder in [P1, PlayerId(seats - 1)] {
            for (label, hand, admitted) in [
                ("nothing", NOTHING, false),
                ("Bolt without a land", BOLT_NO_MANA, false),
                ("tapped Mountain", TAPPED_MOUNTAIN_ONLY, false),
                ("untapped Mountain", MOUNTAIN_ONLY, true),
                ("Bolt and Mountain", BOLT_AND_MOUNTAIN, true),
            ] {
                let context = format!("{seats} seats, {responder:?}, {label}");
                let (mut runner, chain) =
                    setup_shortcut_holding(
                        seats,
                        |seat| {
                            if seat == responder {
                                hand
                            } else {
                                NOTHING
                            }
                        },
                    );
                bind_interaction_authority(
                    runner.state_mut(),
                    InteractionSessionId(format!("precast-exact-{seats}-{}", responder.0)),
                )
                .expect("valid interaction authority binding");
                let epoch = cast_to_offer(&mut runner, chain);
                let breakpoint = respond_up_to(&mut runner, epoch, responder);
                let state = runner.state();
                let shorten = shorten_action(epoch, breakpoint);

                // The reducer's verdict, against the board table.
                let reducer_accepts = apply(&mut state.clone(), responder, shorten.clone()).is_ok();
                assert_eq!(
                    reducer_accepts, admitted,
                    "{context}: the board decides, not the window"
                );

                // The typed projection offers Accept always, and Shorten iff the reducer accepts.
                let (interaction_id, offered) = precast_exact_choices(state, responder);
                let responses: Vec<_> = offered.iter().map(|(_, response)| *response).collect();
                assert!(
                    responses.contains(&InteractionShortcutResponseCode::Accept),
                    "{context}"
                );
                assert_eq!(
                    responses.contains(&InteractionShortcutResponseCode::Shorten),
                    reducer_accepts,
                    "{context}: offered iff accepted"
                );
                assert_eq!(offered.len(), 1 + usize::from(reducer_accepts), "{context}");

                // The flat legal list (the one the client renders) agrees.
                let (flat, _, _) = engine::ai_support::legal_actions_for_viewer(state, responder);
                assert_eq!(flat.contains(&shorten), reducer_accepts, "{context}");

                // An offered Shorten is accepted by the typed boundary.
                if let Some((choice_id, _)) = offered
                    .iter()
                    .find(|(_, response)| *response == InteractionShortcutResponseCode::Shorten)
                {
                    let preview = preview_interaction(
                        state,
                        responder,
                        &InteractionPreviewRequest {
                            request_id: PreviewRequestId("precast-shorten".to_string()),
                            interaction_id,
                            response: InteractionResponse::Choose {
                                choice_id: choice_id.clone(),
                            },
                        },
                    );
                    assert_eq!(
                        preview.status,
                        InteractionPreviewStatus::Confirmable,
                        "{context}"
                    );
                }
            }
        }
    }
}

/// CR 732.2b + hidden information: the responder's result is private to the responder. Two boards
/// differ only in whether the responder's Mountain ("({T}: Add {R}.)") is tapped, which decides
/// whether a Shorten is admitted; every other seat's view of the response window, its typed
/// projection, and its legal actions are identical across the two boards. The boards differ in a
/// public flag, not in a hidden card, so this proves the window and the non-responders'
/// projections carry no admission signal. A difference in a hidden card is covered by
/// `precast_a_hidden_off_battlefield_mana_ability_is_not_visible_to_any_other_seat`.
/// Dropping un-admitted breakpoints from the public `WaitingFor`, or handing a non-submitter the
/// responder's opportunity, flips an assertion here.
#[test]
fn precast_responders_result_is_not_visible_to_any_other_seat() {
    use engine::game::interaction::bind_interaction_authority;
    use engine::types::interaction::InteractionSessionId;

    for seats in [2u8, 3, 4] {
        let responder = P1;
        let board = |hand: Hand| {
            let (mut runner, chain) =
                setup_shortcut_holding(
                    seats,
                    |seat| {
                        if seat == responder {
                            hand
                        } else {
                            NOTHING
                        }
                    },
                );
            bind_interaction_authority(
                runner.state_mut(),
                InteractionSessionId(format!("precast-privacy-{seats}")),
            )
            .expect("valid interaction authority binding");
            let epoch = cast_to_offer(&mut runner, chain);
            respond_up_to(&mut runner, epoch, responder);
            runner
        };
        let admitted = board(BOLT_AND_MOUNTAIN);
        let refused = board(Hand {
            tapped: true,
            ..BOLT_AND_MOUNTAIN
        });

        // Reach guard: the responder's own typed projection differs between the boards.
        let offers_shorten = |runner: &GameRunner| {
            precast_exact_choices(runner.state(), responder)
                .1
                .iter()
                .any(|(_, response)| {
                    *response
                        == engine::types::interaction::InteractionShortcutResponseCode::Shorten
                })
        };
        assert!(offers_shorten(&admitted), "{seats} seats");
        assert!(!offers_shorten(&refused), "{seats} seats");

        assert_other_seats_see_the_same_window(&admitted, &refused, seats, responder);
    }
}

/// What every seat other than `responder` can observe of the response window, on two boards that
/// differ in whether `responder` is admitted a Shorten: identical, and no opportunity for a
/// non-submitter.
fn assert_other_seats_see_the_same_window(
    admitted: &GameRunner,
    refused: &GameRunner,
    seats: u8,
    responder: PlayerId,
) {
    use engine::game::interaction::derive_viewer_interaction;

    for viewer in (0..seats).map(PlayerId).filter(|seat| *seat != responder) {
        let (a, r) = (admitted.state(), refused.state());
        let (fa, fr) = (
            filter_state_for_viewer(a, viewer),
            filter_state_for_viewer(r, viewer),
        );
        assert_eq!(
            serde_json::to_value(&fa.waiting_for).unwrap(),
            serde_json::to_value(&fr.waiting_for).unwrap(),
            "{seats} seats, {viewer:?}: the public window is the same whatever the responder holds"
        );
        let WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } = &fr.waiting_for
        else {
            panic!("{seats} seats, {viewer:?}: expected the response window");
        };
        assert_eq!(
            breakpoint_ids.len(),
            1,
            "{seats} seats, {viewer:?}: the refused responder's boundary is still issued publicly"
        );
        let (view_a, view_r) = (
            derive_viewer_interaction(a, &fa, viewer),
            derive_viewer_interaction(r, &fr, viewer),
        );
        for view in [&view_a, &view_r] {
            assert!(
                !view.can_submit && view.opportunities.is_empty(),
                "{seats} seats, {viewer:?}: a non-submitter gets no opportunity"
            );
        }
        assert_eq!(view_a.availability, view_r.availability, "{seats} seats");
        assert_eq!(
            view_a.authorized_submitters, view_r.authorized_submitters,
            "{seats} seats"
        );
        assert!(
            engine::ai_support::legal_actions_for_viewer(a, viewer)
                .0
                .is_empty(),
            "{seats} seats, {viewer:?}"
        );
        assert!(
            engine::ai_support::legal_actions_for_viewer(r, viewer)
                .0
                .is_empty(),
            "{seats} seats, {viewer:?}"
        );
    }
}

/// The pre-cast family counts a mana ability as a different game choice and the loop family's
/// reading does not, on the same board: a responder holding only an untapped Mountain
/// ("({T}: Add {R}.)") at the response window of Chain of Smog with Witherbloom Apprentice, and
/// again at the committed shortened boundary. Pins that the loop path's reading is unchanged.
#[test]
fn precast_counts_a_mana_ability_and_the_loop_reading_does_not() {
    let (mut runner, chain) =
        setup_shortcut_holding(2, |seat| if seat == P1 { MOUNTAIN_ONLY } else { NOTHING });
    let epoch = cast_to_offer(&mut runner, chain);
    let breakpoint = respond_up_to(&mut runner, epoch, P1);
    let state = runner.state();
    assert!(
        engine::ai_support::has_different_game_choice(state, P1),
        "CR 732.1 + CR 605.3a: the tap is a different game choice"
    );
    assert!(
        !engine::ai_support::has_different_priority_choice(state, P1),
        "the loop family's reading is unchanged"
    );

    runner
        .act(shorten_action(epoch, breakpoint))
        .expect("the Mountain holder shortens");
    let boundary = runner.state();
    assert_eq!(boundary.waiting_for, WaitingFor::Priority { player: P1 });
    assert!(engine::ai_support::has_different_game_choice(boundary, P1));
    assert!(!engine::ai_support::has_different_priority_choice(
        boundary, P1
    ));
}

/// The same split for a mana ability that is not on the battlefield: a responder holding only
/// Elvish Spirit Guide ("Exile this card from your hand: Add {G}.") is a different game choice for
/// the pre-cast family (CR 732.2b: the flat list offers the hand-zone activation, CR 113.6b) and
/// not for the loop family's reading, at the response window and at the committed shortened
/// boundary. A Mountain does not pin this half: its tap is found by the board-map term, so only a
/// board whose sole choice is in the flat list shows that the loop reading ignores the flat list.
#[test]
fn precast_counts_a_hand_zone_mana_ability_and_the_loop_reading_does_not() {
    for seats in [2u8, 3, 4] {
        let responder = P1;
        let context = format!("{seats} seats");
        let (mut runner, chain) = setup_stash(
            seats,
            responder,
            Stash {
                card: Some(("Elvish Spirit Guide", Zone::Hand)),
                ..NO_STASH
            },
            "precast-loop-guide",
        );
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, responder);
        let state = runner.state();
        assert!(
            engine::ai_support::has_different_game_choice(state, responder),
            "{context}: CR 732.2b: the Guide's activation is a different game choice"
        );
        assert!(
            !engine::ai_support::has_different_priority_choice(state, responder),
            "{context}: the loop family's reading is unchanged"
        );

        runner
            .act(shorten_action(epoch, breakpoint))
            .expect("the Guide holder shortens");
        settle_later_responders(&mut runner, epoch, responder, &context);
        let boundary = runner.state();
        assert_eq!(
            boundary.waiting_for,
            WaitingFor::Priority { player: responder },
            "{context}"
        );
        assert!(
            engine::ai_support::has_different_game_choice(boundary, responder),
            "{context}"
        );
        assert!(
            !engine::ai_support::has_different_priority_choice(boundary, responder),
            "{context}: the loop reading still ignores the hand-zone activation"
        );
    }
}

/// With every opponent holding nothing the proposal can't be shortened by
/// anyone, and the responders' accepts take the whole route (Chain copied three
/// times, the stack empty) rather than stranding a seat at a priority it may not
/// pass.
#[test]
fn precast_route_with_no_responder_answer_is_taken_whole() {
    for seats in [2u8, 3, 4] {
        let (mut runner, chain) = setup_shortcut_holding(seats, |_| NOTHING);
        let epoch = cast_to_offer(&mut runner, chain);
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
            })
            .expect("declare shortcut");
        for responder in (1..seats).map(PlayerId) {
            let WaitingFor::RespondToPrecastCopyShortcut {
                player,
                breakpoint_ids,
                ..
            } = runner.state().waiting_for.clone()
            else {
                panic!("{seats} seats: expected {responder:?}'s response window");
            };
            assert_eq!(player, responder, "{seats} seats");
            assert_refused_for_no_different_choice(
                runner.act(GameAction::PrecastCopyShortcut {
                    epoch,
                    response: PrecastCopyShortcutResponse::Shorten {
                        breakpoint_id: breakpoint_ids[0],
                    },
                }),
                &format!("{seats} seats: {responder:?} has nothing but a pass"),
            );
            runner
                .act(GameAction::PrecastCopyShortcut {
                    epoch,
                    response: PrecastCopyShortcutResponse::Accept,
                })
                .expect("accepting stays available");
        }
        assert!(runner.state().stack.is_empty(), "{seats} seats");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("no seat is held at a boundary it can't change");
    }
}

/// CR 732.2c + CR 117.3d: manual and auto passes remain blocked until a real,
/// different action is accepted by the normal reducer.
#[test]
fn precast_shorten_requires_meaningful_divergence_before_manual_or_auto_pass() {
    let (mut runner, chain, _) = setup_shortcut(2);
    let bolt = runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P1)
        .and_then(|player| player.hand.front().copied())
        .expect("P1 has an alternate instant");
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");

    assert!(runner
        .act(GameAction::BeginResolveAll {
            max_resolutions: 7,
            scope: ResolveAllScope::Own
        })
        .is_err());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert!(runner.act(GameAction::PassPriority).is_err());
    assert!(runner
        .act(GameAction::SetAutoPass {
            mode: engine::types::game_state::AutoPassRequest::UntilStackEmpty,
        })
        .is_err());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    runner
        .act(GameAction::CancelAutoPass)
        .expect("preference actions remain available at the shortened boundary");
    assert!(runner.act(GameAction::PassPriority).is_err());

    let card_id = runner.state().objects[&bolt].card_id;
    assert!(runner
        .act(GameAction::CastSpell {
            object_id: ObjectId(99_999),
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err());
    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "a rejected cast must not discharge MustDiverge"
    );
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a different instant is a meaningful divergence");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("complete the ordinary Bolt cast");
    runner
        .act(GameAction::PassPriority)
        .expect("the owner may pass after a meaningful divergence");
}

/// CR 732.2c + CR 117.3d: control for the accepted route. The same accepted route
/// is played with and without a standing Auto-pass responder and ends in the same
/// game. It does NOT prove the replay hold (the end state is identical with or
/// without it); that is asserted by
/// `a_standing_auto_pass_holds_only_while_a_shortcut_transcript_is_replayed` in the
/// engine's auto-pass decision tests.
#[test]
fn accepting_the_route_is_the_same_game_with_an_auto_pass_responder() {
    use engine::types::game_state::PriorityPassingMode;

    // The same accepted route, with and without P1's standing Auto-pass: the replay
    // applies the recorded actions exactly, so the resulting game is identical.
    let play = |auto_pass: bool| {
        let (mut runner, chain, _) = setup_shortcut(2);
        if auto_pass {
            runner
                .state_mut()
                .priority_passing_modes
                .insert(P1, PriorityPassingMode::AutoPass);
        }
        let epoch = cast_to_offer(&mut runner, chain);
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
            })
            .expect("declare shortcut");
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Accept,
            })
            .expect("the responder accepts; the route replays");
        let state = runner.state();
        (
            state.waiting_for.clone(),
            state.priority_passes.clone(),
            state.stack.len(),
            state
                .players
                .iter()
                .map(|player| player.life)
                .collect::<Vec<_>>(),
            state
                .players
                .iter()
                .map(|player| player.hand.len())
                .collect::<Vec<_>>(),
        )
    };
    let plain = play(false);
    let seeded = play(true);
    assert!(matches!(plain.0, WaitingFor::Priority { .. }));
    assert_eq!(
        seeded, plain,
        "an Auto-pass responder changes nothing in the replay"
    );
}

/// CR 732.2c + CR 117.3d: a standing Auto-pass never passes a shortened shortcut's
/// boundary. P1's Auto-pass is seeded BEFORE the shortcut is shortened (selecting a
/// mode is a preference action and never runs the auto-pass runner), so the runner
/// really decides the shortened boundary: P1 keeps its window and is not recorded
/// as having passed. A real different cast discharges the obligation, after which
/// the standing pass resumes and passes for P1. Two-player (individual seat) path;
/// the shared-team scan has its own unit test.
#[test]
fn a_standing_auto_pass_waits_for_a_meaningful_divergence_at_a_shortened_boundary() {
    use engine::types::ability::TargetRef;
    use engine::types::game_state::PriorityPassingMode;

    let (mut runner, chain, _) = setup_shortcut(2);
    runner
        .state_mut()
        .priority_passing_modes
        .insert(P1, PriorityPassingMode::AutoPass);
    let bolt = runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P1)
        .and_then(|player| player.hand.front().copied())
        .expect("P1 has an alternate instant");
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");
    assert_eq!(
        runner.state().priority_passing_mode(P1),
        PriorityPassingMode::AutoPass
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P1
        ),
        "the standing pass does not pass the shortened boundary: {:?}",
        runner.state().waiting_for
    );
    assert!(!runner.state().priority_passes.contains(&P1));
    assert!(runner.act(GameAction::PassPriority).is_err());

    // A real different cast is the meaningful divergence; the standing pass then
    // passes for P1 again.
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a different instant is a meaningful divergence");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("complete the ordinary Bolt cast");
    assert!(
        runner.state().priority_passes.contains(&P1),
        "after the divergence the standing pass passes for P1: {:?}",
        runner.state().waiting_for
    );
}

/// CR 732.2c + CR 117.4: the engine offers a pass only where the pass is legal.
/// After a shortened shortcut the player who now has priority must make a
/// different game choice, so no pass destination and no pass submission is
/// published for them; a fresh offer appears with the next window where passing
/// is allowed.
#[test]
fn a_shortened_shortcut_withholds_the_pass_offer_until_a_different_choice() {
    use engine::game::derived_views::derive_filtered_views;
    use engine::game::interaction::bind_interaction_authority;
    use engine::types::interaction::InteractionSessionId;

    let (mut runner, chain, _) = setup_shortcut(2);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("shortened-shortcut".to_string()),
    )
    .expect("valid authority binding");
    let offer_for_p1 = |runner: &GameRunner| {
        let state = runner.state();
        let filtered = filter_state_for_viewer(state, P1);
        derive_filtered_views(state, &filtered, Some(P1))
    };
    let bolt = runner
        .state()
        .players
        .iter()
        .find(|player| player.id == P1)
        .and_then(|player| player.hand.front().copied())
        .expect("P1 has an alternate instant");
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");

    // Reach guard: P1 holds priority and the engine's own legality rejects a pass.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert!(runner.act(GameAction::PassPriority).is_err());

    let withheld = offer_for_p1(&runner);
    assert_eq!(withheld.pass_destination, None, "no destination for P1");
    assert_eq!(withheld.pass_submission, None, "no pass submission for P1");

    // CR 732.2c + CR 733.1: a different choice that is started and then
    // reversed is not made. Cancelling the Bolt at target selection leaves the
    // requirement armed: still no offer, and a bare pass is still rejected.
    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 starts a different instant");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the different cast is unfinished, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CancelCast)
        .expect("P1 backs out of the Bolt");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    let after_cancel = offer_for_p1(&runner);
    assert_eq!(
        after_cancel.pass_destination, None,
        "a cancelled cast makes no destination for P1"
    );
    assert_eq!(
        after_cancel.pass_submission, None,
        "a cancelled cast makes no pass submission for P1"
    );
    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "a bare pass is still rejected after the cancelled cast"
    );

    // A different, legal choice that is completed ends the restriction.
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a different instant is a meaningful divergence");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("complete the ordinary Bolt cast");
    let offered = offer_for_p1(&runner);
    assert!(
        offered.pass_destination.is_some() && offered.pass_submission.is_some(),
        "a fresh offer appears once passing is allowed: {:?} / {:?}",
        offered.pass_destination,
        offered.pass_submission
    );
}

/// CR 732.2c + CR 702.37e + CR 733.1: turning a creature face up is a special
/// action whose cost is chosen in a prompt. Starting it and backing out
/// reverses the whole action, so it is not the different choice a shortened
/// shortcut requires; paying the cost and turning the creature face up is.
#[test]
fn a_cancelled_turn_face_up_payment_leaves_the_shortened_shortcut_unpassable() {
    use engine::game::derived_views::derive_filtered_views;
    use engine::game::interaction::bind_interaction_authority;
    use engine::types::game_state::PayCostKind;
    use engine::types::interaction::InteractionSessionId;
    use engine::types::mana::ManaColor;

    let mut seer = None;
    let mut islands = Vec::new();
    let (mut runner, chain, _) = setup_shortcut_with(2, |scenario| {
        islands.push(scenario.add_basic_land(P1, ManaColor::Blue));
        islands.push(scenario.add_basic_land(P1, ManaColor::Blue));
        seer = Some(
            scenario
                .add_creature(P1, "Fathom Seer", 1, 3)
                .from_oracle_text(
                    "Morph—Return two Islands you control to their owner's hand.\nWhen this creature is turned face up, draw two cards.",
                )
                .id(),
        );
    });
    let seer = seer.unwrap();
    {
        // Save the face the engine restores when the permanent turns face up (CR 708.8).
        let object = runner
            .state_mut()
            .objects
            .get_mut(&seer)
            .expect("the seer exists");
        object.back_face = Some(engine::game::printed_cards::snapshot_object_face(object));
        object.face_down = true;
    }
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("shortened-face-up".to_string()),
    )
    .expect("valid authority binding");
    let offer_for_p1 = |runner: &GameRunner| {
        let state = runner.state();
        let filtered = filter_state_for_viewer(state, P1);
        derive_filtered_views(state, &filtered, Some(P1))
    };
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");
    assert!(runner.act(GameAction::PassPriority).is_err());

    runner
        .act(GameAction::TurnFaceUp {
            object_id: seer,
            x: Some(0),
        })
        .expect("P1 starts turning the seer face up");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PayCost {
                kind: PayCostKind::ReturnToHand,
                ..
            }
        ),
        "reach guard: the payment is unfinished, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CancelCast)
        .expect("P1 backs out of the special action");
    assert!(
        runner.state().objects[&seer].face_down,
        "reach guard: the cancel reversed the special action"
    );
    let after_cancel = offer_for_p1(&runner);
    assert_eq!(after_cancel.pass_destination, None);
    assert_eq!(after_cancel.pass_submission, None);
    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "a cancelled special action does not make the different choice"
    );

    runner
        .act(GameAction::TurnFaceUp {
            object_id: seer,
            x: Some(0),
        })
        .expect("P1 turns the seer face up again");
    runner
        .act(GameAction::SelectCards {
            cards: islands.clone(),
        })
        .expect("P1 pays the morph cost");
    assert!(
        !runner.state().objects[&seer].face_down,
        "reach guard: the special action completed"
    );
    let offered = offer_for_p1(&runner);
    assert!(
        offered.pass_destination.is_some() && offered.pass_submission.is_some(),
        "a completed special action is a different choice: {:?} / {:?}",
        offered.pass_destination,
        offered.pass_submission
    );
}

/// Trusted codec restores rekey opaque capabilities; raw/public state cannot
/// carry private transcript authority and therefore normalizes to priority.
#[test]
fn precast_epochs_rekey_at_trusted_restore_and_raw_public_state_fails_closed() {
    let (mut runner, chain, _) = setup_shortcut(2);
    let stale_epoch = cast_to_offer(&mut runner, chain);
    let raw_json = serde_json::to_value(runner.state()).expect("raw state serializes");
    assert!(raw_json.get("precast_shortcut_runtime").is_none());
    assert!(raw_json.get("route_id").is_none());
    assert!(raw_json.get("breakpoints").is_none());
    assert!(raw_json.get("transcript").is_none());
    assert!(
        serde_json::from_value::<TrustedGameStateEnvelope>(raw_json.clone()).is_err(),
        "a raw GameState must not be decoded as a trusted envelope"
    );

    let controller_view = filter_state_for_viewer(runner.state(), P0);
    let viewer_json = serde_json::to_value(controller_view).expect("viewer state serializes");
    assert!(viewer_json.get("precast_shortcut_runtime").is_none());
    assert!(viewer_json.get("route_id").is_none());

    let envelope_json =
        serde_json::to_string(&TrustedGameStateEnvelope::capture(runner.state().clone()))
            .expect("trusted state serializes");
    let restored: TrustedGameStateEnvelope =
        serde_json::from_str(&envelope_json).expect("trusted state decodes");
    let mut trusted = restored.into_game_state();
    let fresh_epoch = match trusted.waiting_for {
        WaitingFor::PrecastCopyShortcutOffer { epoch, .. } => epoch,
        ref other => panic!("trusted restore must reissue the offer, got {other:?}"),
    };
    assert_ne!(fresh_epoch, stale_epoch);
    assert!(apply(
        &mut trusted,
        P0,
        GameAction::PrecastCopyShortcut {
            epoch: stale_epoch,
            response: PrecastCopyShortcutResponse::Propose {
                route_id: stale_epoch,
            },
        },
    )
    .is_err());
    assert!(apply(
        &mut trusted,
        P0,
        GameAction::PrecastCopyShortcut {
            epoch: stale_epoch,
            response: PrecastCopyShortcutResponse::Decline,
        },
    )
    .is_err());

    apply(
        &mut trusted,
        P0,
        GameAction::PrecastCopyShortcut {
            epoch: fresh_epoch,
            response: PrecastCopyShortcutResponse::Propose {
                route_id: fresh_epoch,
            },
        },
    )
    .expect("fresh proposer capability remains valid");
    assert!(apply(
        &mut trusted,
        P1,
        GameAction::PrecastCopyShortcut {
            epoch: stale_epoch,
            response: PrecastCopyShortcutResponse::Accept,
        },
    )
    .is_err());

    let mut raw: engine::types::game_state::GameState =
        serde_json::from_value(raw_json).expect("raw public state decodes");
    normalize_untrusted_restore(&mut raw);
    assert!(matches!(raw.waiting_for, WaitingFor::Priority { player } if player == P0));
}

/// Raw state has no route authority. A response prompt returns control to its
/// semantic responder even when turn control authorized someone else to submit.
#[test]
fn raw_precast_response_normalizes_to_the_semantic_prompt_owner() {
    let (mut runner, chain, _) = setup_shortcut(2);
    {
        let state = runner.state_mut();
        state.turn_decision_controller = Some(P0);
        engine::game::public_state::sync_waiting_for(state, &WaitingFor::Priority { player: P0 });
    }
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("the controlled proposer declares the route");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::RespondToPrecastCopyShortcut { player, .. } if player == P1
    ));
    assert_eq!(runner.state().priority_player, P1);

    let raw_json = serde_json::to_value(runner.state()).expect("raw response state serializes");
    let mut raw = serde_json::from_value(raw_json).expect("raw response state decodes");
    normalize_untrusted_restore(&mut raw);
    assert!(matches!(raw.waiting_for, WaitingFor::Priority { player } if player == P1));
}

/// The finite route is a strict proof over one exact Chain shape. Every
/// mutation below would add a choice, alter copied characteristics, or change
/// the route's deterministic continuation, so the offer must fail closed.
#[test]
fn precast_offer_rejects_noncanonical_chain_prompts_and_modifications() {
    assert_noncanonical_chain_is_not_offered(|chain| {
        let Effect::Discard { selection, .. } = &mut chain.effect else {
            panic!("fixture must start with Chain's discard effect");
        };
        *selection = CardSelectionMode::Random;
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let Effect::Discard { count, .. } = &mut chain.effect else {
            panic!("fixture must start with Chain's discard effect");
        };
        *count = QuantityExpr::up_to(QuantityExpr::Fixed { value: 2 });
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let Effect::Discard { unless_filter, .. } = &mut chain.effect else {
            panic!("fixture must start with Chain's discard effect");
        };
        *unless_filter = Some(TargetFilter::Controller);
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let Effect::Discard { filter, .. } = &mut chain.effect else {
            panic!("fixture must start with Chain's discard effect");
        };
        *filter = Some(TargetFilter::Any);
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        chain.optional = true;
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let copy = chain
            .sub_ability
            .as_mut()
            .expect("fixture must start with Chain's copy continuation");
        let Effect::CopySpell { retarget, .. } = &mut copy.effect else {
            panic!("fixture must start with Chain's copy effect");
        };
        *retarget = CopyRetargetPermission::KeepOriginalTargets;
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let copy = chain
            .sub_ability
            .as_mut()
            .expect("fixture must start with Chain's copy continuation");
        let Effect::CopySpell {
            additional_modifications,
            ..
        } = &mut copy.effect
        else {
            panic!("fixture must start with Chain's copy effect");
        };
        additional_modifications.push(ContinuousModification::AddKeyword {
            keyword: Keyword::Flying,
        });
    });
    assert_noncanonical_chain_is_not_offered(|chain| {
        let copy = chain
            .sub_ability
            .as_mut()
            .expect("fixture must start with Chain's copy continuation");
        copy.sub_ability = Some(Box::new(ResolvedAbility::new(
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
            Vec::new(),
            copy.source_id,
            copy.controller,
        )));
    });
}

/// An active Twinning Staff changes the number of copies, so the finite
/// one-copy transcript must never be offered.
#[test]
fn precast_offer_rejects_twinning_staff_copy_replacement_before_protocol_wait() {
    let (mut runner, chain, _) = setup_shortcut(2);
    add_twinning_staff_replacement(&mut runner);
    assert_ordinary_priority_without_offer(&mut runner, chain);
}

/// CR 614.1a: preflight uses the normal copy-count authority. A CopySpell
/// replacement can affect the finite route only when it functions for the
/// Chain copier and changes the count; an opponent's Staff, inert definition,
/// or off-zone source leaves the one-copy transcript intact.
#[test]
fn precast_offer_uses_effective_copy_count_replacements_only() {
    let cases = [
        (
            "opponent staff",
            P1,
            Zone::Battlefield,
            Some(QuantityModification::Plus { value: 1 }),
        ),
        ("inert definition", P0, Zone::Battlefield, None),
        (
            "prevent definition",
            P0,
            Zone::Battlefield,
            Some(QuantityModification::Prevent),
        ),
        (
            "off-zone staff",
            P0,
            Zone::Hand,
            Some(QuantityModification::Plus { value: 1 }),
        ),
    ];

    for (label, controller, zone, modification) in cases {
        let (mut runner, chain, _) = setup_shortcut(2);
        add_copy_count_replacement(&mut runner, controller, zone, modification);
        cast_to_offer(&mut runner, chain);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::PrecastCopyShortcutOffer { proposer, .. } if proposer == P0
            ),
            "{label} must not block the one-copy shortcut route"
        );
    }
}

/// A second caster-controlled Magecraft trigger makes the post-cast transcript
/// non-canonical. It remains an ordinary post-cast priority sequence rather than
/// a shortcut wait that cannot be materialized.
#[test]
fn precast_offer_rejects_extra_cast_trigger_before_protocol_wait() {
    let mut scenario = GameScenario::new_n_player(2, 4_242);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    let chain = scenario
        .add_spell_to_hand_from_oracle(P0, "Chain of Smog", false, CHAIN_OF_SMOG)
        .id();
    let mut runner = scenario.build();

    cast_to_target_selection(&mut runner, chain);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("target the Chain at its caster");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    assert_eq!(
        runner.state().stack.len(),
        3,
        "the ordinary stack contains Chain plus both Magecraft triggers"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::PrecastCopyShortcutOffer { .. }
                | WaitingFor::RespondToPrecastCopyShortcut { .. }
        ),
        "extra cast triggers must remain in the ordinary post-cast pipeline"
    );
}

/// A decline is scoped to the current stack object. A later Chain-shaped cast
/// goes through the normal cast pipeline and receives a fresh offer.
#[test]
fn precast_decline_suppresses_only_the_current_cast() {
    let (mut runner, chain, reserve_chain) = setup_shortcut(2);
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Decline,
        })
        .expect("decline the current offer");
    runner
        .act(GameAction::PassPriority)
        .expect("immediate same-cast pass remains ordinary priority");
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::PrecastCopyShortcutOffer { .. }
    ));
    resolve_declined_chain_to_empty_priority(&mut runner);

    {
        let state = runner.state_mut();
        remove_from_zone(state, reserve_chain, Zone::Library, P0);
        add_to_zone(state, reserve_chain, Zone::Hand, P0);
        state.objects.get_mut(&reserve_chain).unwrap().zone = Zone::Hand;
    }
    let later_epoch = cast_to_offer(&mut runner, reserve_chain);
    assert_ne!(later_epoch, epoch);
}

/// `maybe_offer`: shared-team turns fail closed rather than assigning one
/// teammate's shortcut policy to the whole team.
#[test]
fn precast_shortcut_is_not_offered_in_shared_team_formats() {
    let (mut runner, chain, _) = setup_shortcut(4);
    runner.state_mut().format_config = FormatConfig::two_headed_giant();
    let card_id = runner.state().objects[&chain].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: chain,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Chain in a shared-team fixture");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("target Chain at P0");
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::PrecastCopyShortcutOffer { .. }
    ));
}

fn main_phase_of(state: &GameState, seat: PlayerId) -> bool {
    state.active_player == seat
        && state.phase == Phase::PreCombatMain
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

fn pass_until(runner: &mut GameRunner, reached: impl Fn(&GameState) -> bool) {
    for _ in 0..400 {
        if reached(runner.state()) {
            return;
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt on the way: {other:?}"),
        };
        runner.act(action).expect("pass the turn along");
    }
    panic!("never reached; at {:?}", runner.state().waiting_for);
}

/// P0's next turn after P1's, with Chain of Smog drawn into an otherwise empty hand; under
/// `worst_fears`, P1 cast Worst Fears at P0 on its own turn and controls that turn (CR 723.1).
fn chain_turn(worst_fears: bool) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("the committed integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 4_242);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    scenario
        .add_spell_to_library_top(P0, "Chain of Smog", false)
        .from_oracle_text(CHAIN_OF_SMOG);
    for seat in [P1, P2] {
        scenario.with_library_top(seat, &["Swamp", "Swamp", "Swamp"]);
    }
    for _ in 0..8 {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    // P1's different choice at its breakpoint (CR 732.2b): a printed Lightning Bolt ("Lightning Bolt
    // deals 3 damage to any target.") and a Red basic, added after the Swamps that pay for Worst Fears.
    scenario.add_basic_land(P1, engine::types::mana::ManaColor::Red);
    scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let fears = scenario.add_real_card(P1, "Worst Fears", Zone::Hand, db);
    let mut runner = scenario.build();
    pass_until(&mut runner, |state| main_phase_of(state, P1));
    if worst_fears {
        runner.cast(fears).target_player(P0).resolve();
    }
    pass_until(&mut runner, |state| main_phase_of(state, P0));
    let hand = &runner.state().players[0].hand;
    assert_eq!(hand.len(), 1, "reach guard: P0 holds only the drawn Chain");
    let chain = hand[0];
    (runner, chain)
}

/// CR 723.5 + CR 732.2a: under P1's Worst Fears, P0's Chain of Smog shortcut is proposed, P1
/// shortens it at its own breakpoint and P2 accepts; the shortened prefix is replayed with P0's
/// choices submitted by P1, reaching P1's priority exactly as on an uncontrolled turn.
#[test]
fn a_shortened_precast_route_materializes_during_a_controlled_turn() {
    for worst_fears in [true, false] {
        let (mut runner, chain) = chain_turn(worst_fears);
        let controller = if worst_fears { P1 } else { P0 };
        assert_eq!(
            runner.state().turn_decision_controller,
            worst_fears.then_some(P1)
        );
        assert_eq!(
            engine::game::turn_control::authorized_submitters(runner.state()),
            vec![controller]
        );
        let epoch = cast_to_offer(&mut runner, chain);
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
            })
            .expect("P0 proposes the route");
        let breakpoint = match runner.state().waiting_for.clone() {
            WaitingFor::RespondToPrecastCopyShortcut {
                player: P1,
                breakpoint_ids,
                ..
            } => breakpoint_ids[0],
            other => panic!("expected P1's response, got {other:?}"),
        };
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Shorten {
                    breakpoint_id: breakpoint,
                },
            })
            .expect("P1 shortens at its own breakpoint");
        let accept = match runner.state().waiting_for.clone() {
            WaitingFor::RespondToPrecastCopyShortcut {
                player: P2, epoch, ..
            } => GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Accept,
            },
            other => panic!("expected P2's response, got {other:?}"),
        };
        let accepted = runner.act(accept);
        assert!(accepted.is_ok(), "worst_fears={worst_fears}: {accepted:?}");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
        assert!(runner.state().priority_passes.contains(&P0));
    }
}

/// CR 723.5 + CR 723.5a + CR 732.2b + CR 732.2c: Worst Fears lets P0 answer
/// for P1, not spend P0's resources for P1. Quicken draws P0's Chain of Smog
/// and lets P0 cast it on P1's turn. P1's only different choice is the Bolt.
#[test]
fn a_controlled_precast_responder_can_shorten_and_cast_its_bolt() {
    use engine::game::interaction::submit_interaction;
    use engine::types::interaction::{
        InteractionResponse, InteractionShortcutResponseCode, InteractionSubmission,
    };
    use engine::types::mana::{ManaColor, ManaType, ManaUnit};

    let db = crate::support::shared_card_db().expect("the committed integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fears = scenario.add_real_card(P0, "Worst Fears", Zone::Hand, db);
    let quicken = scenario.add_real_card(P0, "Quicken", Zone::Hand, db);
    let chain = scenario.add_real_card(P0, "Chain of Smog", Zone::Library, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    scenario.with_mana_pool(
        P0,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_basic_land(P0, ManaColor::Blue);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    let mountain = scenario.add_basic_land(P1, ManaColor::Red);
    let mut runner = scenario.build();
    bind_authority(&mut runner, "precast-controlled-responder");

    runner.cast(fears).target_player(P1).resolve();
    pass_until(&mut runner, |state| {
        state.active_player == P1
            && state.phase == Phase::Upkeep
            && matches!(state.waiting_for, WaitingFor::Priority { player: P1 })
    });
    assert_eq!(runner.state().turn_decision_controller, Some(P0));
    tap_mountain(&mut runner, P1).expect("P0 floats red from P1's Mountain");
    assert!(runner.state().objects[&mountain].tapped);
    apply(runner.state_mut(), P0, GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner.cast(quicken).resolve();
    assert_eq!(runner.state().players[0].hand.front(), Some(&chain));
    pass_until(&mut runner, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    assert_eq!(
        runner.state().phase,
        Phase::Upkeep,
        "still on the same step"
    );
    let epoch = cast_to_offer(&mut runner, chain);
    respond_up_to(&mut runner, epoch, P1);
    assert_eq!(pool_total_of(runner.state(), P1), 1);

    let (interaction_id, choices) = precast_exact_choices(runner.state(), P0);
    let (choice_id, _) = choices
        .into_iter()
        .find(|(_, code)| *code == InteractionShortcutResponseCode::Shorten)
        .expect("P0 is offered the Shorten for P1's Bolt");
    submit_interaction(
        runner.state_mut(),
        P0,
        InteractionSubmission {
            interaction_id,
            response: InteractionResponse::Choose { choice_id },
        },
    )
    .expect("P0 shortens for P1");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert!(apply(runner.state_mut(), P0, GameAction::PassPriority).is_err());

    let (actions, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P0);
    let cast = actions
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt)
        })
        .expect("P0 is offered P1's Bolt");
    apply(runner.state_mut(), P0, cast).expect("P0 casts P1's Bolt");
    apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    )
    .expect("P0 targets themself for P1");
    assert_eq!(pool_total_of(runner.state(), P1), 0);
    let spell = runner
        .state()
        .stack
        .last()
        .expect("the Bolt is on the stack");
    assert_eq!(spell.source_id, bolt);
    assert_eq!(spell.controller, P1);
    apply(runner.state_mut(), P0, GameAction::PassPriority)
        .expect("P0 can pass P1's priority after the Bolt");
}

/// CR 732.2c: the viewer's published end-of-turn refusal follows the public
/// shortening sequence the reducer enforces, and clears once the holder takes a
/// different action.
#[test]
fn precast_shorten_publishes_the_end_of_turn_refusal_until_the_holder_diverges() {
    // Printed costs, paid from lands: Chain of Smog {1}{B}, Lightning Bolt {R}.
    let db = crate::support::shared_card_db().expect("the committed integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(
        P0,
        "Witherbloom Apprentice",
        Zone::Battlefield,
        witherbloom_db(),
    );
    let chain = scenario.add_real_card(P0, "Chain of Smog", Zone::Hand, db);
    for _ in 0..2 {
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
    }
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.add_basic_land(P1, engine::types::mana::ManaColor::Red);
    let mut runner = scenario.build();
    let epoch = cast_to_offer(&mut runner, chain);
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
        })
        .expect("declare shortcut");
    let breakpoint = match runner.state().waiting_for.clone() {
        WaitingFor::RespondToPrecastCopyShortcut { breakpoint_ids, .. } => breakpoint_ids[0],
        other => panic!("expected responder window, got {other:?}"),
    };
    runner
        .act(GameAction::PrecastCopyShortcut {
            epoch,
            response: PrecastCopyShortcutResponse::Shorten {
                breakpoint_id: breakpoint,
            },
        })
        .expect("shorten at the issued boundary");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));

    let arm = GameAction::SetAutoPass {
        mode: AutoPassRequest::UntilTurnBoundary {
            until: TurnBoundary::EndOfCurrentTurn,
            first_pass: Default::default(),
        },
    };
    assert_eq!(
        derive_views(runner.state(), Some(P1)).auto_pass_refusal,
        Some(AutoPassRefusal::ShortenedShortcut)
    );
    assert_eq!(
        derive_views(runner.state(), Some(P0)).auto_pass_refusal,
        None
    );
    assert!(apply(&mut runner.state().clone(), P1, arm.clone()).is_err());

    let card_id = runner.state().objects[&bolt].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("a different instant is a meaningful divergence");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("complete the ordinary Bolt cast");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert_eq!(
        derive_views(runner.state(), Some(P1)).auto_pass_refusal,
        None
    );
    let mut armed = runner.state().clone();
    apply(&mut armed, P1, arm).expect("P1 arms once it has done something else");
    assert_eq!(
        armed.auto_pass.get(&P1),
        Some(
            &engine::types::game_state::AutoPassMode::UntilTurnBoundary {
                until: TurnBoundary::EndOfCurrentTurn,
            }
        )
    );
    assert!(armed.priority_passes.contains(&P1), "arming passes for P1");
}

/// CR 723.5 + CR 732.2c: the same refusal on a turn controlled through Worst
/// Fears (P1 controls P0). Whoever shortens owes the different action: it is
/// published to that player and to nobody else, whether that is the turn
/// controller or the third player.
#[test]
fn a_shortened_route_on_a_controlled_turn_refuses_only_the_player_who_shortened() {
    for shortener in [P1, P2] {
        let db = crate::support::shared_card_db().expect("the committed integration card fixture");
        let mut scenario = GameScenario::new_n_player(3, 4_242);
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_real_card(
            P0,
            "Witherbloom Apprentice",
            Zone::Battlefield,
            witherbloom_db(),
        );
        for _ in 0..2 {
            scenario.add_basic_land(P0, engine::types::mana::ManaColor::Black);
        }
        // P0 draws the Chain on the controlled turn.
        scenario.add_real_card(P0, "Chain of Smog", Zone::Library, db);
        for seat in [P1, P2] {
            scenario.with_library_top(seat, &["Swamp", "Swamp", "Swamp"]);
        }
        for _ in 0..8 {
            scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
        }
        let fears = scenario.add_real_card(P1, "Worst Fears", Zone::Hand, db);
        // Each possible shortener holds a payable instant (CR 732.2b): a real
        // Lightning Bolt and a Mountain, added after the Swamps that pay for
        // Worst Fears.
        let bolts = [P1, P2].map(|seat| {
            scenario.add_basic_land(seat, engine::types::mana::ManaColor::Red);
            scenario.add_real_card(seat, "Lightning Bolt", Zone::Hand, db)
        });
        let mut runner = scenario.build();
        pass_until(&mut runner, |state| main_phase_of(state, P1));
        runner.cast(fears).target_player(P0).resolve();
        pass_until(&mut runner, |state| main_phase_of(state, P0));
        assert_eq!(runner.state().turn_decision_controller, Some(P1));
        let chain = runner.state().players[0].hand[0];

        let epoch = cast_to_offer(&mut runner, chain);
        runner
            .act(GameAction::PrecastCopyShortcut {
                epoch,
                response: PrecastCopyShortcutResponse::Propose { route_id: epoch },
            })
            .expect("the controller proposes for P0");
        while let WaitingFor::RespondToPrecastCopyShortcut {
            player,
            epoch,
            breakpoint_ids,
            ..
        } = runner.state().waiting_for.clone()
        {
            let response = if player == shortener {
                PrecastCopyShortcutResponse::Shorten {
                    breakpoint_id: breakpoint_ids[0],
                }
            } else {
                PrecastCopyShortcutResponse::Accept
            };
            runner
                .act(GameAction::PrecastCopyShortcut { epoch, response })
                .expect("respond to the shortcut");
        }
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: shortener }
        );

        let (actions, _, _) =
            engine::ai_support::legal_actions_for_viewer(runner.state(), shortener);
        let bolt = bolts[usize::from(shortener == P2)];
        assert!(
            actions.iter().any(
                |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == bolt)
            ),
            "{shortener:?} is offered the Bolt after shortening: {actions:?}"
        );

        for viewer in [P0, P1, P2] {
            assert_eq!(
                derive_views(runner.state(), Some(viewer)).auto_pass_refusal,
                (viewer == shortener).then_some(AutoPassRefusal::ShortenedShortcut),
                "{shortener:?} shortened, viewer {viewer:?}"
            );
        }
        assert!(apply(
            &mut runner.state().clone(),
            shortener,
            GameAction::SetAutoPass {
                mode: AutoPassRequest::UntilTurnBoundary {
                    until: TurnBoundary::EndOfCurrentTurn,
                    first_pass: Default::default(),
                },
            },
        )
        .is_err());
    }
}

// ---------------------------------------------------------------------------------------------
// Off-battlefield mana abilities, an X-cost turn-face-up, and the shared admission verdict.
// ---------------------------------------------------------------------------------------------

/// Bind the interaction authority the typed projection needs, before the cast.
fn bind_authority(runner: &mut GameRunner, session: &str) {
    engine::game::interaction::bind_interaction_authority(
        runner.state_mut(),
        engine::types::interaction::InteractionSessionId(session.to_string()),
    )
    .expect("valid interaction authority binding");
}

/// Whether `seat`'s typed projection at its response window offers a Shorten.
fn projection_offers_shorten(state: &GameState, seat: PlayerId) -> bool {
    precast_exact_choices(state, seat)
        .1
        .iter()
        .any(|(_, response)| {
            *response == engine::types::interaction::InteractionShortcutResponseCode::Shorten
        })
}

/// The mana `seat` has floating in its pool.
fn pool_total_of(state: &GameState, seat: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|player| player.id == seat)
        .map(|player| player.mana_pool.total())
        .expect("the seat exists")
}

/// Every responder after the shortener holds nothing in these boards: each one's own Shorten is
/// refused and it accepts, ending at the shortener's boundary.
fn settle_later_responders(
    runner: &mut GameRunner,
    epoch: u64,
    shortener: PlayerId,
    context: &str,
) {
    while let WaitingFor::RespondToPrecastCopyShortcut {
        player,
        breakpoint_ids,
        ..
    } = runner.state().waiting_for.clone()
    {
        assert_ne!(player, shortener, "{context}");
        assert_refused_for_no_different_choice(
            runner.act(shorten_action(epoch, breakpoint_ids[0])),
            &format!("{context}: {player:?} holds nothing"),
        );
        runner
            .act(accept_action(epoch))
            .expect("a later responder accepts");
    }
}

/// Tap the first untapped land the board map offers for the seat holding priority, through the
/// action the board offers for it, and return it.
fn tap_an_untapped_land(runner: &mut GameRunner) -> ObjectId {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let (land, selection) = grouped
        .iter()
        .find_map(|(id, actions)| {
            actions.iter().find_map(|action| match action {
                GameAction::TapLandForMana { selection, .. } => Some((*id, selection.clone())),
                _ => None,
            })
        })
        .expect("the grouped board map offers an untapped land's mana ability");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the land's mana ability is accepted at the shortened boundary");
    land
}

/// How many untapped Swamps `seat` controls.
fn untapped_swamps_of(state: &GameState, seat: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            let object = &state.objects[*id];
            object.name == "Swamp" && object.controller == seat && !object.tapped
        })
        .count()
}

/// The battlefield object named `name` that `seat` controls.
fn battlefield_object_named(runner: &GameRunner, seat: PlayerId, name: &str) -> ObjectId {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &state.objects[id];
            object.name == name && object.controller == seat
        })
        .unwrap_or_else(|| panic!("{seat:?} controls {name}"))
}

/// Turn a battlefield permanent face down the way the Fathom Seer test does: save the face the
/// engine restores when it turns face up (CR 708.8), then mark it face down.
fn turn_face_down(runner: &mut GameRunner, object_id: ObjectId) {
    let object = runner
        .state_mut()
        .objects
        .get_mut(&object_id)
        .expect("the permanent exists");
    object.back_face = Some(engine::game::printed_cards::snapshot_object_face(object));
    object.face_down = true;
}

/// Float {B}{B}{B} in `seat`'s pool by resolving a real Dark Ritual ("Add {B}{B}{B}.") that it holds,
/// in the same main phase as the Chain cast that follows, through public actions only: P0, the active
/// player, passes the empty stack and priority goes round to `seat`, which casts the ritual (tapping
/// its Swamp); everyone passes until it resolves, and priority returns to the active player
/// (CR 117.3b), who then casts Chain of Smog at sorcery speed. When `flip_guard` names a face-down
/// permanent, a copy of the state at that point passes P0's priority to `seat` and turns it face up
/// with X = 0, proving the flip is a legal special action on this board.
fn float_black_with_dark_ritual(
    runner: &mut GameRunner,
    seat: PlayerId,
    flip_guard: Option<ObjectId>,
) {
    let ritual = {
        let state = runner.state();
        state
            .players
            .iter()
            .find(|player| player.id == seat)
            .and_then(|player| {
                player
                    .hand
                    .iter()
                    .copied()
                    .find(|id| state.objects[id].name == "Dark Ritual")
            })
            .expect("the seat holds Dark Ritual")
    };
    for _ in 0..8 {
        if runner.state().waiting_for == (WaitingFor::Priority { player: seat }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes round to the seat");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: seat },
        "reach guard: the seat holds priority on the empty stack"
    );
    let card_id = runner.state().objects[&ritual].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: ritual,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the seat casts Dark Ritual");
    for _ in 0..16 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass while Dark Ritual resolves");
    }
    assert!(
        runner.state().stack.is_empty(),
        "reach guard: Dark Ritual resolved"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "reach guard: the active player holds priority after the resolution (CR 117.3b)"
    );
    assert_eq!(
        pool_total_of(runner.state(), seat),
        3,
        "reach guard: the ritual's {{B}}{{B}}{{B}} is floating"
    );
    if let Some(face_down) = flip_guard {
        let mut probe = runner.state().clone();
        for _ in 0..8 {
            if probe.waiting_for == (WaitingFor::Priority { player: seat }) {
                break;
            }
            apply_as_current(&mut probe, GameAction::PassPriority)
                .expect("priority passes round to the seat");
        }
        apply(
            &mut probe,
            seat,
            GameAction::TurnFaceUp {
                object_id: face_down,
                x: Some(0),
            },
        )
        .expect("reach guard: with {B}{B}{B} floating, the face-down permanent can turn face up for X = 0");
        assert!(
            !probe.objects[&face_down].face_down,
            "reach guard: the flip completed"
        );
    }
}

/// What a responder holds outside the Mountain-and-Bolt table.
#[derive(Clone, Copy)]
struct Stash {
    /// A card it owns in a zone other than the battlefield: printed name and zone.
    card: Option<(&'static str, Zone)>,
    /// A tapped Mountain on the battlefield.
    tapped_mountain: bool,
    /// {B}{B}{B} floating from a resolved Dark Ritual, with its Swamp tapped and no other land.
    ritual: bool,
}

const NO_STASH: Stash = Stash {
    card: None,
    tapped_mountain: false,
    ritual: false,
};

/// The board for `stash` held by `seat`, every other seat holding nothing, at P0's pre-cast window:
/// authority bound and, for a ritual board, the mana already floating.
fn setup_stash(seats: u8, seat: PlayerId, stash: Stash, session: &str) -> (GameRunner, ObjectId) {
    let (mut runner, chain) = setup_shortcut_holding_with(
        seats,
        |holder| {
            if holder == seat && stash.tapped_mountain {
                TAPPED_MOUNTAIN_ONLY
            } else {
                NOTHING
            }
        },
        |scenario, db| {
            if let Some((name, zone)) = stash.card {
                scenario.add_real_card(seat, name, zone, db);
            }
            if stash.ritual {
                scenario.add_real_card(seat, "Dark Ritual", Zone::Hand, db);
                scenario.add_real_card(seat, "Swamp", Zone::Battlefield, db);
            }
        },
    );
    bind_authority(&mut runner, session);
    if stash.ritual {
        float_black_with_dark_ritual(&mut runner, seat, None);
    }
    (runner, chain)
}

/// P1's board for the Bane of the Living rows: a face-down Bane of the Living (printed "Morph
/// {X}{B}{B}"), an empty hand, {B}{B}{B} floating from a resolved Dark Ritual, and every land
/// tapped, plus one untapped Swamp when `spare_swamp`. Authority bound.
fn setup_bane_board(seats: u8, spare_swamp: bool, session: &str) -> (GameRunner, ObjectId) {
    let (mut runner, chain) = setup_shortcut_holding_with(
        seats,
        |_| NOTHING,
        |scenario, db| {
            scenario.add_real_card(P1, "Bane of the Living", Zone::Battlefield, db);
            scenario.add_real_card(P1, "Dark Ritual", Zone::Hand, db);
            scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
            if spare_swamp {
                scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
            }
        },
    );
    bind_authority(&mut runner, session);
    let bane = battlefield_object_named(&runner, P1, "Bane of the Living");
    turn_face_down(&mut runner, bane);
    float_black_with_dark_ritual(&mut runner, P1, Some(bane));
    (runner, chain)
}

/// CR 732.1 + CR 605.3a + CR 605.1a: a responder whose only different choice is a mana ability
/// activated from a zone other than the battlefield. Chain of Smog ("Target player discards two
/// cards. That player may copy this spell and may choose a new target for that copy.") with
/// Witherbloom Apprentice ("Magecraft — Whenever you cast or copy an instant or sorcery spell, each
/// opponent loses 1 life and you gain 1 life.") is proposed, and the responder holds only Elvish
/// Spirit Guide ("Exile this card from your hand: Add {G}.") or Simian Spirit Guide ("Exile this
/// card from your hand: Add {R}."). The pre-cast generator offers the activation (CR 113.6b: it
/// functions from the hand), so naming its place is a different game choice (CR 732.2b). Through the
/// public actions: Shorten is offered and accepted, the Guide's mana ability is executed (it uses
/// no stack, CR 605.3b), and then the responder passes. Reverting the flat-list reading refuses
/// the Shorten, so the first step fails.
#[test]
fn precast_shorten_by_a_spirit_guide_only_responder_then_exile_then_pass_runs_in_order() {
    for seats in [2u8, 3, 4] {
        for guide_name in ["Elvish Spirit Guide", "Simian Spirit Guide"] {
            let responder = P1;
            let context = format!("{seats} seats, {guide_name}");
            let (mut runner, chain) = setup_stash(
                seats,
                responder,
                Stash {
                    card: Some((guide_name, Zone::Hand)),
                    ..NO_STASH
                },
                "precast-guide",
            );
            let guide = runner.state().players[responder.0 as usize]
                .hand
                .iter()
                .copied()
                .find(|id| runner.state().objects[id].name == guide_name)
                .expect("the responder holds the Guide");
            let epoch = cast_to_offer(&mut runner, chain);
            let breakpoint = respond_up_to(&mut runner, epoch, responder);

            // 1. Shorten is offered by the typed projection and accepted by the reducer.
            assert!(
                projection_offers_shorten(runner.state(), responder),
                "{context}: the projection offers the Shorten"
            );
            runner
                .act(shorten_action(epoch, breakpoint))
                .unwrap_or_else(|error| {
                    panic!(
                        "{context}: a mana ability from the hand is a different choice: {error:?}"
                    )
                });
            settle_later_responders(&mut runner, epoch, responder, &context);

            // Reach guards: the route stopped at the Guide's holder, who may not pass yet, and the
            // flat list holds the Guide's activation but not the pass.
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: responder },
                "{context}"
            );
            assert!(
                runner.act(GameAction::PassPriority).is_err(),
                "{context}: CR 732.2c withholds the pass before a different choice"
            );
            let (flat, _, _) = engine::ai_support::legal_actions_full(runner.state());
            assert!(
                !flat.contains(&GameAction::PassPriority),
                "{context}: the latch withholds the pass from the flat list"
            );
            let activation = flat
                .iter()
                .find(|action| {
                    matches!(
                        action,
                        GameAction::ActivateAbility { source_id, .. } if *source_id == guide
                    )
                })
                .cloned()
                .unwrap_or_else(|| {
                    panic!("{context}: the flat list offers the Guide's activation")
                });
            assert_eq!(runner.state().stack.len(), 2, "{context}");

            // 2. Execute the Guide's mana ability: it exiles the Guide, adds one mana and leaves
            // the stack alone (CR 605.3b).
            runner
                .act(activation)
                .unwrap_or_else(|error| panic!("{context}: the Guide's ability: {error:?}"));
            assert_eq!(
                runner.state().objects[&guide].zone,
                Zone::Exile,
                "{context}: the Guide was exiled as the cost"
            );
            assert_eq!(pool_total_of(runner.state(), responder), 1, "{context}");
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: responder },
                "{context}"
            );
            assert_eq!(runner.state().stack.len(), 2, "{context}: no stack use");

            // 3. Pass: accepted now that the activation discharged the requirement.
            runner
                .act(GameAction::PassPriority)
                .expect("the activation discharged the requirement, so the pass is accepted");
            // The activation is an action the responder took after the earlier passes, so the
            // round starts over: the responder's pass is on record and nothing has resolved yet
            // (the stack is as it was), at every seat count.
            assert!(
                runner.state().priority_passes.contains(&responder),
                "{context}: the responder's pass was taken"
            );
            assert_eq!(runner.state().stack.len(), 2, "{context}");
        }
    }
}

/// CR 732.2b + CR 113.6b + CR 605.1a: which off-battlefield holdings are a different choice for the
/// responder of the Chain of Smog / Witherbloom Apprentice proposal, at 2, 3 and 4 seats, for the
/// first and the last responder. Admitted: Elvish Spirit Guide ("Exile this card from your hand:
/// Add {G}.") or Simian Spirit Guide ("Exile this card from your hand: Add {R}.") in the hand
/// alone, or with a tapped Mountain ("({T}: Add {R}.)"); Jack-o'-Lantern ("{1}, {T}, Sacrifice this
/// artifact: Exile up to one target card from a graveyard. Draw a card.\n{1}, Exile this card from
/// your graveyard: Add one mana of any color.") in the graveyard with {B}{B}{B} floating from a
/// resolved Dark Ritual ("Add {B}{B}{B}.") and every land tapped, so only the graveyard-zone flat
/// entry can admit it. Refused: the Guide in the graveyard (its ability functions only from the
/// hand), Jack-o'-Lantern in the graveyard with nothing to pay {1}, and nothing at all. The
/// reducer's verdict is asserted against the table, and the typed projection and the flat legal
/// list agree with it, so none is checked only against its own source. Each refusal pairs with an
/// admitted row on the same card in the other zone or with the cost payable.
#[test]
fn precast_shorten_is_admitted_exactly_where_an_off_battlefield_mana_ability_is_usable() {
    const GUIDE: &str = "Elvish Spirit Guide";
    const JACK: &str = "Jack-o'-Lantern";
    for seats in [2u8, 3, 4] {
        for responder in [P1, PlayerId(seats - 1)] {
            for (label, stash, admitted) in [
                ("nothing", NO_STASH, false),
                (
                    "Elvish Spirit Guide in the hand",
                    Stash {
                        card: Some((GUIDE, Zone::Hand)),
                        ..NO_STASH
                    },
                    true,
                ),
                (
                    "Simian Spirit Guide in the hand",
                    Stash {
                        card: Some(("Simian Spirit Guide", Zone::Hand)),
                        ..NO_STASH
                    },
                    true,
                ),
                (
                    "Elvish Spirit Guide in the hand and a tapped Mountain",
                    Stash {
                        card: Some((GUIDE, Zone::Hand)),
                        tapped_mountain: true,
                        ..NO_STASH
                    },
                    true,
                ),
                (
                    "Elvish Spirit Guide in the graveyard",
                    Stash {
                        card: Some((GUIDE, Zone::Graveyard)),
                        ..NO_STASH
                    },
                    false,
                ),
                (
                    "Jack-o'-Lantern in the graveyard, nothing to pay {1}",
                    Stash {
                        card: Some((JACK, Zone::Graveyard)),
                        tapped_mountain: true,
                        ..NO_STASH
                    },
                    false,
                ),
                (
                    "Jack-o'-Lantern in the graveyard, {B}{B}{B} floating, no untapped land",
                    Stash {
                        card: Some((JACK, Zone::Graveyard)),
                        ritual: true,
                        ..NO_STASH
                    },
                    true,
                ),
            ] {
                let context = format!("{seats} seats, {responder:?}, {label}");
                let (mut runner, chain) = setup_stash(seats, responder, stash, "precast-offboard");
                let epoch = cast_to_offer(&mut runner, chain);
                let breakpoint = respond_up_to(&mut runner, epoch, responder);
                let state = runner.state();
                let shorten = shorten_action(epoch, breakpoint);

                let reducer_accepts = apply(&mut state.clone(), responder, shorten.clone()).is_ok();
                assert_eq!(
                    reducer_accepts, admitted,
                    "{context}: the board decides, not the window"
                );
                assert_eq!(
                    projection_offers_shorten(state, responder),
                    reducer_accepts,
                    "{context}: the projection offers Shorten iff the reducer accepts it"
                );
                let (flat, _, _) = engine::ai_support::legal_actions_for_viewer(state, responder);
                assert_eq!(flat.contains(&shorten), reducer_accepts, "{context}");

                let before = runner.state().waiting_for.clone();
                let result = runner.act(shorten);
                if admitted {
                    result.unwrap_or_else(|error| panic!("{context}: should shorten: {error:?}"));
                } else {
                    assert_refused_for_no_different_choice(result, &context);
                    assert_eq!(
                        runner.state().waiting_for,
                        before,
                        "{context}: the answer stays open"
                    );
                    runner
                        .act(accept_action(epoch))
                        .expect("accepting stays available");
                }
            }
        }
    }
}

/// CR 107.3d + CR 702.37e + CR 732.2c: a responder whose only other action is turning a face-down
/// Bane of the Living ("Morph {X}{B}{B} (You may cast this card face down as a 2/2 creature for
/// {3}. Turn it face up any time for its morph cost.)\nWhen this creature is turned face up, all
/// creatures get -X/-X until end of turn.") face up. Starting and withdrawing the
/// announcement are not the different choice; paying and turning it face up are.
#[test]
fn precast_shorten_with_only_a_payable_x_morph_requires_the_completed_flip() {
    use engine::game::interaction::{
        derive_viewer_interaction, interaction_action_id, submit_interaction,
    };
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionPresentationSurface, InteractionResponse,
        InteractionResponseSpec, InteractionSubmission,
    };

    let opportunity = |state: &GameState| {
        let filtered = filter_state_for_viewer(state, P1);
        let mut view = derive_viewer_interaction(state, &filtered, P1);
        assert!(view.can_submit);
        assert_eq!(view.opportunities.len(), 1);
        view.opportunities.pop().unwrap()
    };
    let choose = |runner: &mut GameRunner, action: GameAction| {
        let offered = opportunity(runner.state());
        let choices = match offered.response {
            InteractionOpportunityResponse::ExactChoices { choices } => choices,
            InteractionOpportunityResponse::Schema { candidates, .. } => candidates,
        };
        let id = interaction_action_id(&action);
        let choice = choices
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(surface, InteractionPresentationSurface::Action {
                        action_id: Some(candidate), ..
                    } if *candidate == id)
                })
            })
            .unwrap_or_else(|| panic!("missing typed choice for {action:?}"));
        submit_interaction(
            runner.state_mut(),
            P1,
            InteractionSubmission {
                interaction_id: offered.interaction_id,
                response: InteractionResponse::Choose {
                    choice_id: choice.id.clone(),
                },
            },
        )
        .unwrap_or_else(|error| panic!("submit {action:?}: {error:?}"));
    };

    for seats in [2u8, 3, 4] {
        let context = format!("{seats} seats, Bane of the Living with only floating mana");
        let (mut runner, chain) = setup_bane_board(seats, false, "precast-bane");
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, P1);
        let bane = battlefield_object_named(&runner, P1, "Bane of the Living");
        assert_eq!(untapped_swamps_of(runner.state(), P1), 0);
        assert!(runner.state().players[1].hand.is_empty());
        let shorten = shorten_action(epoch, breakpoint);
        assert!(projection_offers_shorten(runner.state(), P1));
        assert!(
            engine::ai_support::legal_actions_for_viewer(runner.state(), P1)
                .0
                .contains(&shorten)
        );
        choose(&mut runner, shorten);
        settle_later_responders(&mut runner, epoch, P1, &context);
        let flip = GameAction::TurnFaceUp {
            object_id: bane,
            x: None,
        };
        let passes = runner.state().priority_passes.clone();
        for cancel in [true, false] {
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            );
            assert_eq!(runner.state().priority_passes, passes);
            assert!(runner.act(GameAction::PassPriority).is_err(), "{context}");
            let (flat, _, grouped) =
                engine::ai_support::legal_actions_for_viewer(runner.state(), P1);
            assert!(!flat.contains(&GameAction::PassPriority));
            assert!(flat.contains(&flip) && grouped[&bane].contains(&flip));
            assert!(engine::ai_support::has_different_priority_choice(
                runner.state(),
                P1
            ));
            choose(&mut runner, flip.clone());
            assert_eq!(runner.state().priority_player, P1);
            assert_eq!(runner.state().priority_passes, passes);
            assert!(runner.state().objects[&bane].face_down);
            assert_eq!(pool_total_of(runner.state(), P1), 3);
            assert_eq!(runner.state().stack.len(), 2);
            let prompt = opportunity(runner.state());
            assert!(matches!(
                prompt.response,
                InteractionOpportunityResponse::Schema {
                    spec: InteractionResponseSpec::Number { min: 0, max: 1, .. },
                    ..
                }
            ));
            for viewer in (0..seats).map(PlayerId).filter(|seat| *seat != P1) {
                let state = runner.state();
                let filtered = filter_state_for_viewer(state, viewer);
                assert_eq!(filtered.waiting_for, WaitingFor::Priority { player: P1 });
                let view = derive_viewer_interaction(state, &filtered, viewer);
                assert!(!view.can_submit && view.opportunities.is_empty());
                let (flat, _, grouped) =
                    engine::ai_support::legal_actions_for_viewer(state, viewer);
                assert!(flat.is_empty() && grouped.is_empty());
            }
            if cancel {
                choose(&mut runner, GameAction::CancelCast);
                assert!(runner.state().objects[&bane].face_down);
                assert_eq!(pool_total_of(runner.state(), P1), 3);
                continue;
            }
            let answer = |value| InteractionSubmission {
                interaction_id: prompt.interaction_id.clone(),
                response: InteractionResponse::Number { value },
            };
            assert!(submit_interaction(runner.state_mut(), P1, answer(2)).is_err());
            assert!(runner
                .act(GameAction::SubmitPayAmount { amount: 2 })
                .is_err());
            assert!(runner.state().objects[&bane].face_down);
            assert_eq!(pool_total_of(runner.state(), P1), 3);
            submit_interaction(runner.state_mut(), P1, answer(1)).expect("announce X = 1");
        }
        assert_eq!(pool_total_of(runner.state(), P1), 0);
        assert!(!runner.state().objects[&bane].face_down);
        assert_eq!(
            runner.state().stack.len(),
            3,
            "Bane triggered above magecraft"
        );
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        );
        // CR 117.3c + CR 117.4: the flip is an action, so the prefix's passes no longer count.
        assert!(runner.state().priority_passes.is_empty(), "{seats} seats");
        runner
            .act(GameAction::PassPriority)
            .expect("the flip discharged the requirement");
        assert_eq!(
            runner.state().stack.len(),
            3,
            "{seats} seats: one pass resolves nothing"
        );
        pass_until(&mut runner, |state| state.stack.len() == 2);
        let object = &runner.state().objects[&bane];
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(3), Some(2))
        );
        let apprentice = battlefield_object_named(&runner, P0, "Witherbloom Apprentice");
        let object = &runner.state().objects[&apprentice];
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(1), Some(1))
        );
    }
}

/// CR 118.3: even X = 0 requires both black mana. Compare with the paid
/// board above and keep the independent land response available beside it.
#[test]
fn precast_shorten_refuses_an_unpayable_x_morph_and_allows_a_land_beside_a_payable_one() {
    for seats in [2u8, 3, 4] {
        let (mut runner, chain) = setup_stash(
            seats,
            P1,
            Stash {
                card: Some(("Bane of the Living", Zone::Battlefield)),
                ..NO_STASH
            },
            "precast-bane-refused",
        );
        let bane = battlefield_object_named(&runner, P1, "Bane of the Living");
        turn_face_down(&mut runner, bane);
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, P1);
        assert_eq!(pool_total_of(runner.state(), P1), 0);
        let shorten = shorten_action(epoch, breakpoint);
        assert!(!projection_offers_shorten(runner.state(), P1));
        assert!(
            !engine::ai_support::legal_actions_for_viewer(runner.state(), P1)
                .0
                .contains(&shorten)
        );
        assert_refused_for_no_different_choice(runner.act(shorten), "unpayable Bane");
        runner
            .act(accept_action(epoch))
            .expect("Accept stays available");

        // ADMITTED: Dark Ritual resolved and one Swamp is still untapped.
        let context = format!("{seats} seats, Bane of the Living with floating mana and a Swamp");
        let (mut runner, chain) = setup_bane_board(seats, true, "precast-bane-admitted");
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, P1);
        assert_eq!(
            untapped_swamps_of(runner.state(), P1),
            1,
            "{context}: reach guard: one untapped land"
        );
        assert!(
            projection_offers_shorten(runner.state(), P1),
            "{context}: the projection offers the Shorten"
        );
        runner
            .act(shorten_action(epoch, breakpoint))
            .unwrap_or_else(|error| panic!("{context}: a land's mana ability: {error:?}"));
        settle_later_responders(&mut runner, epoch, P1, &context);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 },
            "{context}"
        );
        assert!(
            runner.act(GameAction::PassPriority).is_err(),
            "{context}: CR 732.2c withholds the pass before a different choice"
        );
        let land = tap_an_untapped_land(&mut runner);
        assert!(runner.state().objects[&land].tapped, "{context}");
        runner
            .act(GameAction::PassPriority)
            .expect("the tap discharged the requirement, so the pass is accepted");
    }
}

/// A hidden hand card can decide admission. A payable face-down Bane of the Living
/// ("Morph {X}{B}{B}") now suffices with or without a spare Swamp. None of the
/// responder's choices is exposed through another seat's view of the window.
#[test]
fn precast_a_hidden_off_battlefield_mana_ability_is_not_visible_to_any_other_seat() {
    for seats in [2u8, 3, 4] {
        let responder = P1;
        let window = |runner: &mut GameRunner, chain: ObjectId| {
            let epoch = cast_to_offer(runner, chain);
            respond_up_to(runner, epoch, responder);
        };

        let (mut guide, chain) = setup_stash(
            seats,
            responder,
            Stash {
                card: Some(("Elvish Spirit Guide", Zone::Hand)),
                ..NO_STASH
            },
            "precast-privacy-guide",
        );
        window(&mut guide, chain);
        let (mut empty, chain) = setup_stash(seats, responder, NO_STASH, "precast-privacy-guide");
        window(&mut empty, chain);
        assert!(
            projection_offers_shorten(guide.state(), responder),
            "{seats} seats"
        );
        assert!(
            !projection_offers_shorten(empty.state(), responder),
            "{seats} seats"
        );
        assert_other_seats_see_the_same_window(&guide, &empty, seats, responder);

        let (mut land, chain) = setup_bane_board(seats, true, "precast-privacy-bane");
        window(&mut land, chain);
        let (mut no_land, chain) = setup_bane_board(seats, false, "precast-privacy-bane");
        window(&mut no_land, chain);
        assert!(
            projection_offers_shorten(land.state(), responder),
            "{seats} seats"
        );
        assert!(
            projection_offers_shorten(no_land.state(), responder),
            "{seats} seats"
        );
        assert_other_seats_see_the_same_window(&land, &no_land, seats, responder);
    }
}

/// The two-seat response window of the Chain of Smog / Witherbloom Apprentice proposal at which P1
/// holds `hand`, authority bound, with the work counter reset before the cast.
fn counted_window(hand: Hand, session: &str) -> (GameRunner, u64, u64) {
    let (mut runner, chain) =
        setup_shortcut_holding(2, |seat| if seat == P1 { hand } else { NOTHING });
    bind_authority(&mut runner, session);
    engine::game::perf_counters::reset_precast_admission_computations();
    let epoch = cast_to_offer(&mut runner, chain);
    let breakpoint = respond_up_to(&mut runner, epoch, P1);
    (runner, epoch, breakpoint)
}

/// CR 732.2b: the responder's admission verdict is computed once per rules-state revision and
/// shared by every reader of the live state. P1's only land is a tapped Mountain ("({T}: Add
/// {R}.)"), so the Shorten is refused. The typed projection, flat list, and raw
/// submissions all reuse one verdict across refusals, including when the first
/// submission computed it.
#[test]
fn precast_admission_is_computed_once_per_revision_for_every_live_reader() {
    use engine::game::perf_counters::precast_admission_computations as computed;

    for projection_first in [true, false] {
        let (mut runner, epoch, breakpoint) = counted_window(TAPPED_MOUNTAIN_ONLY, "precast-reuse");
        let revision = runner.state().state_revision;
        assert_eq!(computed(), 0, "the response window has not asked the gate");
        let shorten = shorten_action(epoch, breakpoint);
        if projection_first {
            assert!(!projection_offers_shorten(runner.state(), P1));
            let (flat, _, _) = engine::ai_support::legal_actions_for_viewer(runner.state(), P1);
            assert!(flat.contains(&accept_action(epoch)));
            assert!(!flat.contains(&shorten));
            assert_eq!(computed(), 1, "projection and flat list share a verdict");
        }
        for _ in 0..2 {
            assert_refused_for_no_different_choice(
                apply(runner.state_mut(), P1, shorten.clone()),
                "the raw reducer's Shorten arm",
            );
            assert_eq!(runner.state().state_revision, revision);
            assert_eq!(computed(), 1, "the refused submission keeps the verdict");
        }
        assert!(!projection_offers_shorten(runner.state(), P1));
        assert_eq!(computed(), 1, "the next projection reuses the verdict");
    }
}

/// A verdict is never served across a change that changes the answer. The responder's only land is
/// a tapped Mountain, so the Shorten is refused and that verdict is remembered. The Mountain then
/// untaps and the state's revision is bumped, as every applied action boundary does: the next ask
/// computes afresh and admits, and the asks after it reuse that verdict. Removing `state_revision`
/// from the key serves the stale refusal.
#[test]
fn precast_admission_is_recomputed_after_the_revision_changes_the_answer() {
    use engine::game::perf_counters::precast_admission_computations as computed;

    let (mut runner, _, _) = counted_window(TAPPED_MOUNTAIN_ONLY, "precast-invalidate");
    assert!(!projection_offers_shorten(runner.state(), P1));
    let refused_at = computed();
    assert!(!projection_offers_shorten(runner.state(), P1));
    assert_eq!(computed(), refused_at, "reach guard: the refusal is reused");

    let mountain = mountain_of(&runner, P1);
    {
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&mountain)
            .expect("the Mountain exists")
            .tapped = false;
        engine::game::public_state::bump_state_revision(state);
    }
    assert!(
        projection_offers_shorten(runner.state(), P1),
        "the untapped Mountain admits the Shorten: the refusal is not served stale"
    );
    assert_eq!(computed(), refused_at + 1, "one fresh computation");
    assert!(projection_offers_shorten(runner.state(), P1));
    assert_eq!(computed(), refused_at + 1, "the new verdict is reused");
}

/// A copy of a state never inherits a verdict. The live state's refusal (a tapped Mountain) is
/// remembered, then a clone has the Mountain untapped WITHOUT a revision bump, the case a
/// determinized sample or an edited test copy is in: the clone computes its own verdict and admits,
/// and the live state still answers its remembered refusal. A memo that a clone shares or deep-copies
/// answers the clone with the live refusal.
#[test]
fn precast_a_clone_starts_without_the_live_verdict_and_leaves_it_alone() {
    use engine::game::perf_counters::precast_admission_computations as computed;

    let (runner, _, _) = counted_window(TAPPED_MOUNTAIN_ONLY, "precast-clone-cold");
    assert!(!projection_offers_shorten(runner.state(), P1));
    let live_computed = computed();

    let mut copy = runner.state().clone();
    copy.objects
        .get_mut(&mountain_of(&runner, P1))
        .expect("the Mountain exists")
        .tapped = false;
    assert_eq!(copy.state_revision, runner.state().state_revision);
    assert!(
        projection_offers_shorten(&copy, P1),
        "the clone answers for its own board, not with the live refusal"
    );
    assert_eq!(
        computed(),
        live_computed + 1,
        "the clone computed its own verdict"
    );

    assert!(!projection_offers_shorten(runner.state(), P1));
    assert_eq!(
        computed(),
        live_computed + 1,
        "the live state still answers from its own remembered refusal"
    );
}

/// CR 732.2b: Accept never asks admission. The responder is the last seat to answer, so its Accept
/// takes the route and opens no later window. With the state's revision set below the breakpoint's
/// (a stale breakpoint, which makes admission fail with an error rather than a refusal), a Shorten
/// is refused as a mismatch, not as no-different-choice, and an Accept still succeeds having
/// computed nothing. An error is not remembered: each ask of it computes again, through the typed
/// projection and through the reducer. Routing Accept through admission fails the last assertion;
/// remembering an error fails the counts.
#[test]
fn precast_accept_asks_no_admission_and_an_admission_error_is_never_remembered() {
    use engine::game::perf_counters::precast_admission_computations as computed;

    for seats in [2u8, 3, 4] {
        let responder = PlayerId(seats - 1);
        let (mut runner, chain) = setup_shortcut_holding(seats, |seat| {
            if seat == responder {
                MOUNTAIN_ONLY
            } else {
                NOTHING
            }
        });
        bind_authority(&mut runner, "precast-accept");
        let epoch = cast_to_offer(&mut runner, chain);
        let breakpoint = respond_up_to(&mut runner, epoch, responder);
        runner.state_mut().state_revision = 0;

        let start = computed();
        assert!(
            !projection_offers_shorten(runner.state(), responder),
            "{seats} seats: a stale breakpoint is not offered"
        );
        assert_eq!(computed(), start + 1, "{seats} seats");
        assert!(!projection_offers_shorten(runner.state(), responder));
        assert_eq!(
            computed(),
            start + 2,
            "{seats} seats: an error is recomputed, never remembered"
        );
        match runner.act(shorten_action(epoch, breakpoint)) {
            Err(EngineError::InvalidAction(message)) => assert!(
                !message.contains(ShortenRefusal::NoDifferentChoice.reason()),
                "{seats} seats: refused as a stale breakpoint, not as no-different-choice: {message}"
            ),
            Err(other) => panic!("{seats} seats: wrong error: {other:?}"),
            Ok(_) => panic!("{seats} seats: a stale breakpoint was accepted"),
        }
        assert_eq!(
            computed(),
            start + 3,
            "{seats} seats: the reducer asked again"
        );

        let before = computed();
        runner
            .act(accept_action(epoch))
            .expect("Accept needs no admission verdict");
        assert_eq!(computed(), before, "{seats} seats: Accept computed nothing");
    }
}

/// The remembered verdict is not part of any serialized state: the trusted envelope's bytes carry no
/// trace of it and are identical for a state holding a warm verdict and for a copy of it with none.
/// `capture` clones the runtime and a clone starts with no verdict, so this pins that the envelope
/// carries no memo field and serializes a warm state and its cold copy identically; it does not by
/// itself detect a codec that would carry a memo. A projection that computes nothing shows the live
/// state is warm; the cold copy is a clone that has not been asked.
#[test]
fn precast_the_trusted_envelope_is_identical_with_a_warm_or_a_cold_verdict() {
    use engine::game::perf_counters::precast_admission_computations as computed;

    let (mut runner, _, _) = counted_window(MOUNTAIN_ONLY, "precast-envelope");
    assert!(projection_offers_shorten(runner.state(), P1));
    let cold = runner.state().clone();
    let warm = std::mem::replace(runner.state_mut(), GameState::new_two_player(0));
    let before = computed();
    assert!(projection_offers_shorten(&warm, P1));
    assert_eq!(computed(), before, "reach guard: the moved state is warm");
    assert!(projection_offers_shorten(&cold.clone(), P1));
    assert_eq!(computed(), before + 1, "reach guard: the copy is cold");

    let warm_bytes = serde_json::to_string(&TrustedGameStateEnvelope::capture(warm))
        .expect("the warm envelope serializes");
    let cold_bytes = serde_json::to_string(&TrustedGameStateEnvelope::capture(cold))
        .expect("the cold envelope serializes");
    assert_eq!(warm_bytes, cold_bytes);
    assert!(
        !warm_bytes.contains("admission"),
        "the verdict memo is not serialized"
    );
}

/// One scripted play from the response window: the outcome of every action and the final state.
/// `warm` first asks the typed projection (which remembers the verdict) twice.
fn scripted_precast_responder(
    hand: Hand,
    warm: bool,
) -> (Vec<Result<serde_json::Value, String>>, GameState) {
    let (mut runner, chain) =
        setup_shortcut_holding(2, |seat| if seat == P1 { hand } else { NOTHING });
    bind_authority(&mut runner, "precast-determinism");
    let epoch = cast_to_offer(&mut runner, chain);
    let breakpoint = respond_up_to(&mut runner, epoch, P1);
    if warm {
        for _ in 0..2 {
            projection_offers_shorten(runner.state(), P1);
        }
    }
    let mut outcomes = Vec::new();
    macro_rules! step {
        ($action:expr) => {
            outcomes.push(
                $action
                    .map(|result| serde_json::to_value(&result.events).expect("events serialize"))
                    .map_err(|error| format!("{error:?}")),
            )
        };
    }
    step!(runner.act(shorten_action(epoch, breakpoint)));
    if hand.tapped {
        step!(runner.act(accept_action(epoch)));
    } else {
        step!(runner.act(GameAction::PassPriority));
        outcomes.push(
            tap_mountain(&mut runner, P1)
                .map(|()| serde_json::Value::Null)
                .map_err(|error| format!("{error:?}")),
        );
        step!(runner.act(GameAction::PassPriority));
    }
    (outcomes, runner.state().clone())
}

/// The remembered verdict never changes an outcome: the same public sequence from the same seed gives
/// identical results (events, and error text for a refusal) and an identical final state whether the
/// verdict was warmed first or computed on demand, for an admitted board (an untapped Mountain,
/// "({T}: Add {R}.)": shorten, refused pass, tap, pass) and a refused one (a tapped Mountain: refused
/// Shorten, accept).
#[test]
fn precast_a_warm_verdict_and_a_cold_one_play_identically() {
    for (label, hand) in [
        ("admitted", MOUNTAIN_ONLY),
        ("refused", TAPPED_MOUNTAIN_ONLY),
    ] {
        let (cold_outcomes, cold_state) = scripted_precast_responder(hand, false);
        let (warm_outcomes, warm_state) = scripted_precast_responder(hand, true);
        assert_eq!(cold_outcomes, warm_outcomes, "{label}: results");
        assert!(cold_state == warm_state, "{label}: final state");
        assert!(
            cold_outcomes.iter().any(Result::is_ok) && cold_outcomes.len() >= 2,
            "{label}: reach guard: the script ran"
        );
    }
}

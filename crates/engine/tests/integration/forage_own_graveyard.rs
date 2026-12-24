use std::path::Path;
use std::sync::OnceLock;

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{GameAction, ResolutionOptionalPaymentChoice};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    GameState, PersistedGameState, PersistedRestoreError, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn sentries_db() -> &'static CardDatabase {
    static DB: OnceLock<CardDatabase> = OnceLock::new();
    DB.get_or_init(|| {
        CardDatabase::from_mtgjson(
            &Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/treetop_sentries_atomic.json"),
        )
        .expect("parse the printed Treetop Sentries from the raw MTGJSON fixture")
    })
}

fn sentries_board(mut scenario: GameScenario) -> (GameScenario, ObjectId, ObjectId) {
    scenario.at_phase(Phase::PreCombatMain);
    let sentries = scenario.add_real_card(P0, "Treetop Sentries", Zone::Hand, sentries_db());
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]); 4],
    );
    let draw = scenario.add_card_to_library_top(P0, "Forage draw");
    (scenario, sentries, draw)
}

fn cast_sentries(runner: &mut GameRunner, sentries: ObjectId) {
    runner.cast(sentries).commit();
    for _ in 0..4 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        if matches!(
            runner.state().stack.last().map(|entry| &entry.kind),
            Some(StackEntryKind::TriggeredAbility { source_id, .. }) if *source_id == sentries
        ) {
            assert_eq!(runner.state().objects[&sentries].zone, Zone::Battlefield);
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("resolve the creature spell");
    }
    panic!("Treetop Sentries did not put its ETB trigger on the stack");
}

fn resolve_sentries_trigger(runner: &mut GameRunner) {
    assert!(!runner.state().stack.is_empty());
    for _ in 0..4 {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the forage trigger");
            }
            WaitingFor::Priority { .. }
            | WaitingFor::ResolutionOptionalPaymentChoice { player: P0, .. } => return,
            ref other => panic!("unexpected forage prompt: {other:?}"),
        }
    }
    panic!("Treetop Sentries trigger did not settle");
}

fn assert_forage_branches(runner: &GameRunner, offered: &[usize]) {
    let WaitingFor::ResolutionOptionalPaymentChoice {
        player: P0, costs, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's forage choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        costs.iter().map(|option| option.index).collect::<Vec<_>>(),
        offered
    );
}

fn choose_forage_branch(runner: &mut GameRunner, offered: &[usize], index: usize) {
    assert_forage_branches(runner, offered);
    runner
        .act(GameAction::ChooseResolutionOptionalPaymentBranch {
            choice: ResolutionOptionalPaymentChoice::Pay { index },
        })
        .expect("choose the offered forage payment");
}

fn pay_exile_forage(runner: &mut GameRunner, legal: [ObjectId; 3]) {
    let WaitingFor::EffectZoneChoice {
        player: P0,
        zone: Zone::Graveyard,
        destination: Some(Zone::Exile),
        count: 3,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected an exact exile-three choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let mut offered = cards.clone();
    offered.sort_unstable();
    let mut expected = legal;
    expected.sort_unstable();
    assert_eq!(offered, expected);
    runner
        .act(GameAction::SelectCards {
            cards: legal.to_vec(),
        })
        .expect("exile the three selected graveyard cards");
    for id in legal {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
}

fn assert_finished(runner: &GameRunner) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

fn assert_drew_one(runner: &GameRunner, draw: ObjectId) {
    assert_finished(runner);
    assert_eq!(runner.state().objects[&draw].zone, Zone::Hand);
    let hand: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    assert_eq!(hand, [draw]);
    assert!(runner.state().players[1].hand.is_empty());
}

fn saved_forage_game(state: &GameState, trusted: bool) -> PersistedGameState {
    let saved = if trusted {
        PersistedGameState::capture(state.clone())
    } else {
        PersistedGameState::Raw(Box::new(state.clone()))
    };
    serde_json::from_slice(&serde_json::to_vec(&saved).expect("encode the paused game"))
        .expect("decode the saved game")
}

#[test]
fn forage_own_graveyard_refuses_a_legacy_menu_with_an_unpayable_branch() {
    // Exported by the v0.145.0 CI WASM at ea4a34554e (run 49101510367,
    // artifact 16673522336). P0 resolved two Opts, P1 resolved one, then P0
    // resolved Treetop Sentries and saved before selecting a payment.
    let fixture = include_bytes!("../fixtures/forage_legacy_optional_payment_menu_v0_145.json.gz");
    let saved: PersistedGameState =
        serde_json::from_reader(flate2::read::GzDecoder::new(&fixture[..]))
            .expect("decode the original legacy save");
    let PersistedGameState::Trusted(envelope) = &saved else {
        panic!("the old writer exported a trusted save");
    };
    let recorded = envelope.as_ref().clone().into_game_state();
    assert_eq!(recorded.graveyard_of(P0).len(), 2);
    assert_eq!(recorded.graveyard_of(P1).len(), 1);
    let WaitingFor::ResolutionOptionalPaymentChoice {
        player: P0,
        source_id,
        costs,
    } = &recorded.waiting_for
    else {
        panic!("the legacy save opened the Forage payment menu");
    };
    assert_eq!(recorded.objects[source_id].name, "Treetop Sentries");
    assert_eq!(
        costs.iter().map(|option| option.index).collect::<Vec<_>>(),
        [0]
    );

    for saved in [saved, saved_forage_game(&recorded, false)] {
        let Err(error) = saved.into_game_state() else {
            panic!("checked restore accepted the legacy menu with an unpayable branch");
        };
        assert!(matches!(
            error,
            PersistedRestoreError::LegacyOptionalPaymentChoiceNotRestorable
        ));
        assert!(
            error
                .to_string()
                .starts_with("RESTORE_INCOMPATIBLE_OPTIONAL_PAYMENT_CHOICE:"),
            "{error}"
        );
    }
}

fn forage_exile_picker() -> (GameRunner, [ObjectId; 3], ObjectId, ObjectId) {
    let (mut scenario, sentries, draw) = sentries_board(GameScenario::new());
    let own = ["Own first", "Own second", "Own third"]
        .map(|name| scenario.add_land_to_graveyard(P0, name).id());
    let opposing = scenario.add_land_to_graveyard(P1, "Opposing card").id();
    let mut runner = scenario.build();
    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    choose_forage_branch(&mut runner, &[0], 0);
    (runner, own, opposing, draw)
}

#[test]
fn forage_own_graveyard_refuses_saved_pickers_offering_an_opposing_card() {
    let (mut runner, own, opposing, _) = forage_exile_picker();
    let WaitingFor::EffectZoneChoice { cards, .. } = &mut runner.state_mut().waiting_for else {
        panic!("expected a graveyard payment choice");
    };
    // The old engine wrote the same pending payment with the other pile's
    // eligible cards appended. Keep the rest of the real paused game intact.
    assert_eq!(cards.as_slice(), own);
    cards.push(opposing);

    for trusted in [false, true] {
        let Err(error) = saved_forage_game(runner.state(), trusted).into_game_state() else {
            panic!("checked restore accepted the old forage picker (trusted: {trusted})");
        };
        assert!(matches!(
            error,
            PersistedRestoreError::LegacyGraveyardCostChoiceNotRestorable
        ));
        assert!(
            error
                .to_string()
                .starts_with("RESTORE_INCOMPATIBLE_GRAVEYARD_COST_CHOICE:"),
            "{error}"
        );
    }
}

#[test]
fn forage_own_graveyard_restores_a_legal_picker_and_finishes_the_payment() {
    let (runner, own, opposing, draw) = forage_exile_picker();
    for trusted in [false, true] {
        let state = saved_forage_game(runner.state(), trusted)
            .into_game_state()
            .expect("restore a legal forage picker");
        let mut restored = GameRunner::from_state(state);
        pay_exile_forage(&mut restored, own);
        assert_eq!(restored.state().objects[&opposing].zone, Zone::Graveyard);
        assert_drew_one(&restored, draw);
    }
}

#[test]
fn forage_own_graveyard_excludes_opposing_cards_and_draws_after_payment() {
    let (mut scenario, sentries, draw) = sentries_board(GameScenario::new());
    let own = ["Own first", "Own second", "Own third"]
        .map(|name| scenario.add_land_to_graveyard(P0, name).id());
    let opposing = scenario.add_land_to_graveyard(P1, "Opposing card").id();
    let mut runner = scenario.build();
    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    choose_forage_branch(&mut runner, &[0], 0);
    assert_eq!(runner.state().objects[&draw].zone, Zone::Library);
    let waiting = runner.state().waiting_for.clone();
    let error = runner
        .act(GameAction::SelectCards {
            cards: vec![own[0], own[1], opposing],
        })
        .expect_err("reject a card from the opposing graveyard");
    assert_eq!(
        error.to_string(),
        "Invalid action: Selected card not in eligible set"
    );
    assert_eq!(runner.state().waiting_for, waiting);
    assert!(runner.state().exile.is_empty());

    pay_exile_forage(&mut runner, own);
    assert_eq!(runner.state().objects[&opposing].zone, Zone::Graveyard);
    assert_drew_one(&runner, draw);
}

#[test]
fn forage_own_graveyard_cannot_make_up_a_shortfall_with_the_opposing_graveyard() {
    let (mut scenario, sentries, draw) = sentries_board(GameScenario::new());
    scenario.with_graveyard(P0, &["Own first", "Own second"]);
    scenario.with_graveyard(P1, &["Opposing first", "Opposing second", "Opposing third"]);
    let mut runner = scenario.build();
    let own_graveyard = runner.state().graveyard_of(P0).clone();
    let opposing_graveyard = runner.state().graveyard_of(P1).clone();
    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    assert_finished(&runner);
    assert!(runner.state().exile.is_empty());
    assert_eq!(runner.state().graveyard_of(P0), &own_graveyard);
    assert_eq!(runner.state().graveyard_of(P1), &opposing_graveyard);
    assert_eq!(runner.state().objects[&draw].zone, Zone::Library);
    assert!(runner.state().players[0].hand.is_empty());
}

#[test]
fn forage_own_graveyard_food_still_pays_when_own_graveyard_is_short() {
    let (mut scenario, sentries, draw) = sentries_board(GameScenario::new());
    scenario.with_graveyard(P0, &["Own first", "Own second"]);
    scenario.with_graveyard(P1, &["Opposing card"]);
    let food = scenario.add_real_card(
        P0,
        "Gingerbrute",
        Zone::Battlefield,
        shared_card_db().expect("integration card fixture"),
    );
    let mut runner = scenario.build();
    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    for trusted in [false, true] {
        let state = saved_forage_game(runner.state(), trusted)
            .into_game_state()
            .expect("restore the payable Food branch");
        let mut restored = GameRunner::from_state(state);
        choose_forage_branch(&mut restored, &[1], 1);
        let WaitingFor::PayCost {
            player: P0,
            choices,
            count: 1,
            ..
        } = &restored.state().waiting_for
        else {
            panic!(
                "expected the Food sacrifice choice, got {:?}",
                restored.state().waiting_for
            );
        };
        assert_eq!(choices.as_slice(), &[food]);
        restored
            .act(GameAction::SelectCards { cards: vec![food] })
            .expect("sacrifice the Food");
        assert_eq!(restored.state().objects[&food].zone, Zone::Graveyard);
        assert!(restored.state().exile.is_empty());
        assert_drew_one(&restored, draw);
    }
}

// CR 104.3a + CR 800.4a: P1 can concede during P0's choice. The Food
// leaves with its owner even though P0 controls it.
fn forage_after_food_owner_concedes(
    scenario: GameScenario,
    before: &[usize],
    after: &[usize],
) -> (GameRunner, ObjectId, ObjectId) {
    let (mut scenario, sentries, draw) = sentries_board(scenario);
    let db = shared_card_db().expect("integration card fixture");
    let seize = scenario.add_real_card(P0, "Word of Seizing", Zone::Hand, db);
    let food = scenario.add_real_card(P1, "Gingerbrute", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 5],
    );
    let mut runner = scenario.build();
    runner.cast(seize).target_object(food).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&food].controller, P0);
    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    assert_forage_branches(&runner, before);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes with two other players still in the game");
    assert!(!runner.state().battlefield.contains(&food));
    assert_forage_branches(&runner, after);
    (runner, seize, draw)
}

#[test]
fn forage_own_graveyard_keeps_exile_after_the_food_owner_concedes() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    let db = shared_card_db().expect("integration card fixture");
    let first = scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
    let second = scenario.add_real_card(P0, "Opt", Zone::Graveyard, db);
    let (runner, seize, draw) = forage_after_food_owner_concedes(scenario, &[0, 1], &[0]);
    for trusted in [false, true] {
        let state = saved_forage_game(runner.state(), trusted)
            .into_game_state()
            .expect("restore the remaining exile branch");
        let mut restored = GameRunner::from_state(state);
        choose_forage_branch(&mut restored, &[0], 0);
        pay_exile_forage(&mut restored, [first, second, seize]);
        assert_drew_one(&restored, draw);
    }
}

#[test]
fn forage_own_graveyard_can_decline_after_the_only_food_leaves() {
    let (runner, seize, draw) =
        forage_after_food_owner_concedes(GameScenario::new_n_player(3, 42), &[1], &[]);
    for trusted in [false, true] {
        let state = saved_forage_game(runner.state(), trusted)
            .into_game_state()
            .expect("restore the decline-only choice");
        let mut restored = GameRunner::from_state(state);
        assert_forage_branches(&restored, &[]);
        restored
            .act(GameAction::ChooseResolutionOptionalPaymentBranch {
                choice: ResolutionOptionalPaymentChoice::Decline,
            })
            .expect("decline forage");
        assert_finished(&restored);
        assert_eq!(restored.state().objects[&seize].zone, Zone::Graveyard);
        assert_eq!(restored.state().objects[&draw].zone, Zone::Library);
        assert!(restored.state().players[0].hand.is_empty());
    }
}

// CR 109.5 + CR 113.8: the controller of the trigger still pays and draws
// when the creature changes controller before its trigger resolves.
#[test]
fn forage_own_graveyard_follows_the_trigger_controller_after_a_steal() {
    let (mut scenario, sentries, draw) = sentries_board(GameScenario::new());
    let own = ["Own first", "Own second", "Own third"]
        .map(|name| scenario.add_land_to_graveyard(P0, name).id());
    let seize = scenario.add_real_card(
        P1,
        "Word of Seizing",
        Zone::Hand,
        shared_card_db().expect("integration card fixture"),
    );
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 5],
    );
    let mut runner = scenario.build();
    cast_sentries(&mut runner, sentries);
    runner
        .act(GameAction::PassPriority)
        .expect("give P1 priority");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    runner.cast(seize).target_object(sentries).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&sentries].controller, P1);

    resolve_sentries_trigger(&mut runner);
    choose_forage_branch(&mut runner, &[0], 0);
    pay_exile_forage(&mut runner, own);
    assert_eq!(runner.state().objects[&seize].zone, Zone::Graveyard);
    assert_drew_one(&runner, draw);
}

// Dandân maps both players to one graveyard. A card owned by the other
// player in that shared pile is still in the paying player's graveyard.
#[test]
fn forage_own_graveyard_includes_the_shared_pile_in_dandan() {
    let (mut scenario, sentries, draw) =
        sentries_board(GameScenario::new_with_format(FormatConfig::dandan(), 2, 42));
    let first = scenario.add_land_to_graveyard(P0, "Forest").id();
    let second = scenario.add_land_to_graveyard(P0, "Island").id();
    let other_owner = scenario.add_land_to_graveyard(P1, "Plains").id();
    let shared = [first, second, other_owner];
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().graveyard_of(P0),
        runner.state().graveyard_of(P1)
    );
    let pile: Vec<_> = runner.state().graveyard_of(P0).iter().copied().collect();
    assert_eq!(pile, shared);
    assert_eq!(runner.state().objects[&first].owner, P0);
    assert_eq!(runner.state().objects[&second].owner, P0);
    assert_eq!(runner.state().objects[&other_owner].owner, P1);

    cast_sentries(&mut runner, sentries);
    resolve_sentries_trigger(&mut runner);
    choose_forage_branch(&mut runner, &[0], 0);
    let state = saved_forage_game(runner.state(), false)
        .into_game_state()
        .expect("restore a picker for the shared graveyard");
    let mut restored = GameRunner::from_state(state);
    pay_exile_forage(&mut restored, shared);
    assert_drew_one(&restored, draw);
}

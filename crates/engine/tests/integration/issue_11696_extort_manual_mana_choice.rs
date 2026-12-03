//! CR 605.3a + CR 608.2d + CR 702.101a: mana abilities function while a spell
//! or ability is resolving, so the payer may build their pool before answering
//! an optional "you may pay {cost}" offer. Extort's "you may pay {W/B}" must
//! therefore keep the board's mana sources activatable at its
//! `OptionalEffectChoice` prompt: the tap is the player's choice, the prompt
//! survives it, and accepting spends the pool they built instead of
//! auto-selecting mana.
//!
//! https://github.com/phase-rs/phase/issues/11696

use crate::support::shared_card_db;
use engine::ai_support::{flat_priority_actions, legal_actions_full};
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::GameRunner;
use engine::game::scenario::GameScenario;
use engine::game::scenario::P0;
use engine::game::scenario::P1;
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::CastPaymentMode;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

struct ExtortBoard {
    runner: GameRunner,
    blind_obedience: ObjectId,
    plains: ObjectId,
    mountain: ObjectId,
    growth: ObjectId,
    bears: ObjectId,
}

/// Blind Obedience (Extort), a Forest for Giant Growth's {G}, a Plains that
/// can pay {W/B}, a Mountain that cannot, a vanilla creature for Giant Growth
/// to target, and Giant Growth in hand.
fn extort_board() -> ExtortBoard {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blind_obedience = scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    ExtortBoard {
        runner,
        blind_obedience,
        plains,
        mountain,
        growth,
        bears,
    }
}

/// Cast Giant Growth at the board's vanilla creature with automatic payment,
/// which taps the Forest for {G} and nothing else.
fn cast_growth(board: &mut ExtortBoard) {
    let card_id = board.runner.state().objects[&board.growth].card_id;
    board
        .runner
        .act(GameAction::CastSpell {
            object_id: board.growth,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is offered");
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        board
            .runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(board.bears)),
            })
            .expect("the vanilla creature is a legal target");
    }
}

/// Pass priority until Extort's "you may pay {W/B}" offer opens.
fn pass_until_extort_offer(runner: &mut GameRunner) {
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { .. } => return,
            other => panic!("extort offer never opened, got {other:?}"),
        }
    }
    panic!("priority passing never settled on the extort offer");
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

fn pool_total(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].mana_pool.total()
}

/// The engine-authored land tap the grouped (board) map offers for `land`.
fn offered_tap(runner: &GameRunner, land: ObjectId) -> Option<GameAction> {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped.get(&land).into_iter().flatten().find_map(|action| {
        matches!(action, GameAction::TapLandForMana { .. }).then(|| action.clone())
    })
}

fn assert_extort_offer(runner: &GameRunner, blind_obedience: ObjectId) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { source_id, .. } => {
            assert_eq!(
                *source_id, blind_obedience,
                "the offer is Blind Obedience's extort"
            );
        }
        other => panic!("extort offer expected, got {other:?}"),
    }
}

/// CR 605.3a + CR 608.2d: at Extort's offer the payer taps the Plains they
/// choose, the prompt survives the tap, and accepting spends the built pool —
/// the Mountain is never auto-selected.
#[test]
fn extort_lets_the_payer_tap_the_land_they_choose_and_spends_that_pool() {
    let mut board = extort_board();
    cast_growth(&mut board);
    pass_until_extort_offer(&mut board.runner);
    assert_extort_offer(&board.runner, board.blind_obedience);

    // The grouped (board) map offers the Plains' tap; the AI's flat candidate
    // list does not (mana taps stay out of it, as at UnlessPayment).
    let tap = offered_tap(&board.runner, board.plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    assert!(
        !flat_priority_actions(board.runner.state())
            .iter()
            .any(|action| matches!(action, GameAction::TapLandForMana { .. })),
        "mana taps stay out of the AI's flat candidate list"
    );

    // Tap the Plains; the prompt survives with the mana in the pool.
    board
        .runner
        .act(tap.clone())
        .expect("the Plains taps at the extort offer");
    assert_extort_offer(&board.runner, board.blind_obedience);
    assert!(tapped(&board.runner, board.plains));
    assert_eq!(pool_total(&board.runner), 1, "the W pip is in the pool");

    // The undo reverses the tap and the prompt survives the undo too.
    board
        .runner
        .act(GameAction::UntapLandForMana {
            object_id: board.plains,
        })
        .expect("the built mana can be undone at the extort offer");
    assert_extort_offer(&board.runner, board.blind_obedience);
    assert!(!tapped(&board.runner, board.plains));
    assert_eq!(pool_total(&board.runner), 0);
    board
        .runner
        .act(tap)
        .expect("the Plains taps again after the undo");

    // Accepting spends the pool they built: the Mountain is never touched.
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert!(!tapped(&board.runner, board.mountain), "no auto-selection");
    assert_eq!(pool_total(&board.runner), 0, "the built W pip was spent");
    assert_eq!(life(&board.runner, P1), 19, "each opponent loses 1 life");
    assert_eq!(life(&board.runner, P0), 21, "and you gain that much life");
}

/// CR 605.3a + CR 608.2d: declining the payment drains nothing; the built mana
/// stays in the pool and no one's life changes.
#[test]
fn extort_decline_leaves_the_built_pool_and_the_opponent_unharmed() {
    let mut board = extort_board();
    cast_growth(&mut board);
    pass_until_extort_offer(&mut board.runner);
    let tap = offered_tap(&board.runner, board.plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    board.runner.act(tap).expect("the Plains taps");
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("the extort payment is declined");
    assert_eq!(life(&board.runner, P1), 20);
    assert_eq!(life(&board.runner, P0), 20);
    assert_eq!(
        pool_total(&board.runner),
        1,
        "declining spends none of the built mana"
    );
    assert!(tapped(&board.runner, board.plains));
}

/// The pre-fix behavior is preserved: accepting with an empty pool still pays
/// by auto-selecting a mana source.
#[test]
fn extort_accept_without_a_built_pool_still_pays_automatically() {
    let mut board = extort_board();
    cast_growth(&mut board);
    pass_until_extort_offer(&mut board.runner);
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert_eq!(life(&board.runner, P1), 19);
    assert_eq!(life(&board.runner, P0), 21);
}

/// CR 605.3a: an optional offer whose "may" pays no mana (Wicked Guardian's
/// "you may have it deal 2 damage to another creature you control") offers and
/// accepts no mana abilities.
#[test]
fn a_manaless_optional_offer_refuses_mana_abilities() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Another creature, so the guardian's "may" is feasible and its offer opens.
    scenario.add_vanilla(P0, 2, 2);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    let guardian = scenario.add_real_card(P0, "Wicked Guardian", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&guardian].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: guardian,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is offered");
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { .. } => break,
            other => panic!("the guardian offer never opened, got {other:?}"),
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "Wicked Guardian offers its may, got {:?}",
        runner.state().waiting_for
    );
    let (_, _, grouped) = legal_actions_full(runner.state());
    assert!(
        grouped
            .values()
            .flatten()
            .all(|action| !action.is_mana_ability()),
        "a manaless may offers no mana actions"
    );
    assert_eq!(life(&runner, P0), 20);
}

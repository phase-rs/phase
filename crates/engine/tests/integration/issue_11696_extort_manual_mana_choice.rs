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
    /// A second Plains: another usable {W/B} source the offer must expose and
    /// that no auto-selection may touch.
    second_plains: ObjectId,
    mountain: ObjectId,
    growth: ObjectId,
    bears: ObjectId,
}

/// Blind Obedience (Extort), a Forest for Giant Growth's {G}, two Plains that
/// can pay {W/B}, a Mountain that cannot, a vanilla creature for Giant Growth
/// to target, and Giant Growth in hand.
fn extort_board() -> ExtortBoard {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blind_obedience = scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let second_plains = scenario.add_basic_land(P0, ManaColor::White);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    ExtortBoard {
        runner,
        blind_obedience,
        plains,
        second_plains,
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
    // list does not (mana taps stay out of it, as at UnlessPayment). The
    // second Plains is a second usable source, offered just the same.
    let tap = offered_tap(&board.runner, board.plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    offered_tap(&board.runner, board.second_plains)
        .expect("the engine offers the second Plains' mana ability at the extort offer");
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

    // Accepting spends the pool they built: the Mountain is never touched,
    // and the second usable Plains stays untapped — only the chosen Plains
    // paid.
    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert!(!tapped(&board.runner, board.mountain), "no auto-selection");
    assert!(
        !tapped(&board.runner, board.second_plains),
        "the second usable land stays untapped"
    );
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
/// accepts no mana abilities. The fifth Swamp is left untapped by the cast and
/// its mana ability is legal at priority, so the manaless suppression is real:
/// its tap is offered nowhere, and submitting the priority-captured tap is
/// refused by the same authority that gates the grouped map.
#[test]
fn a_manaless_optional_offer_refuses_mana_abilities() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Another creature, so the guardian's "may" is feasible and its offer opens.
    scenario.add_vanilla(P0, 2, 2);
    let mut swamps = Vec::new();
    for _ in 0..5 {
        swamps.push(scenario.add_basic_land(P0, ManaColor::Black));
    }
    // A non-land mana source: its activation is the dispatch arm the manaless
    // offer must refuse directly (the land tap is already gated by the action
    // preflight).
    let signet = scenario.add_real_card(P0, "Orzhov Signet", Zone::Battlefield, db);
    let guardian = scenario.add_real_card(P0, "Wicked Guardian", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    // Reach guard: the fifth Swamp's mana ability is legal at priority, so the
    // suppression below is not a vacuous absence. Its captured tap action is
    // what the manaless offer must refuse.
    let held_swamp = *swamps.last().expect("the fifth Swamp exists");
    let (_, _, grouped_at_priority) = legal_actions_full(runner.state());
    let held_tap = grouped_at_priority
        .get(&held_swamp)
        .into_iter()
        .flatten()
        .find_map(|action| {
            matches!(action, GameAction::TapLandForMana { .. }).then(|| action.clone())
        })
        .expect("the fifth Swamp's tap is offered at priority");
    // The Signet's activation is likewise legal at priority; the manual
    // payment mode is the player's directing the {1} themselves.
    let signet_activation = match offered_activation(&runner, signet)
        .expect("the Signet's mana ability is offered at priority")
    {
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Manual,
        },
        other => panic!("expected a mana-ability activation, got {other:?}"),
    };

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
    // The cast paid {3}{B} from four Swamps; the fifth is still untapped, so
    // the manaless offer's silence about it is a suppression, not a tautology.
    assert!(
        !tapped(&runner, held_swamp),
        "the fifth Swamp is untapped at the manaless offer"
    );
    let (_, _, grouped) = legal_actions_full(runner.state());
    assert!(
        !bucket_offers_mana_actions(&grouped, held_swamp),
        "a manaless may offers no mana actions"
    );
    assert!(
        grouped
            .values()
            .flatten()
            .all(|action| !action.is_mana_ability()),
        "a manaless may offers no mana actions anywhere"
    );
    // And the same authority refuses the submitted actions.
    runner
        .act(held_tap)
        .expect_err("the manaless offer refuses the Swamp's mana ability");
    runner
        .act(signet_activation)
        .expect_err("the manaless offer refuses the Signet's activation");
    assert!(!tapped(&runner, held_swamp));
    assert_eq!(life(&runner, P0), 20);
}

/// Whether `object_id`'s grouped bucket holds any mana action.
fn bucket_offers_mana_actions(
    grouped: &std::collections::HashMap<ObjectId, Vec<GameAction>>,
    object_id: ObjectId,
) -> bool {
    grouped
        .get(&object_id)
        .is_some_and(|actions| actions.iter().any(GameAction::is_mana_ability))
}

/// The engine-offered mana-ability activation for `source` at the live prompt.
fn offered_activation(runner: &GameRunner, source: ObjectId) -> Option<GameAction> {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&source)
        .into_iter()
        .flatten()
        .find_map(|action| {
            matches!(action, GameAction::ActivateAbility { .. }).then(|| action.clone())
        })
}

/// Every floating mana unit's pip id for `player`.
fn pool_pips(runner: &GameRunner, player: PlayerId) -> Vec<engine::types::mana::ManaPipId> {
    runner.state().players[player.0 as usize]
        .mana_pool
        .units()
        .map(|unit| unit.pip_id)
        .collect()
}

/// A raw and a trusted save at the live pause reload into the same pause, so
/// the completed mana ability can finish after a restore exactly as before it.
fn save_and_reload(runner: &mut GameRunner) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    for trusted in [false, true] {
        let persisted = if trusted {
            engine::types::game_state::PersistedGameState::capture(runner.state().clone())
        } else {
            engine::types::game_state::PersistedGameState::Raw(Box::new(runner.state().clone()))
        };
        let json = serde_json::to_string(&persisted).expect("the pause serializes");
        let state = serde_json::from_str::<engine::types::game_state::PersistedGameState>(&json)
            .expect("the save decodes")
            .prepare_for_restore(
                engine::types::game_state::PersistedRestoreFinalization::DeferUntilRehydrated,
            )
            .expect("the paused save is admissible")
            .finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db(state, db);
                Ok(())
            })
            .expect("the rehydrated save is publishable");
        *runner = GameRunner::from_state(state);
    }
}

/// CR 605.3a + CR 608.2d: Birds of Paradise's "{T}: Add one mana of any color"
/// asks its own question at the extort offer. The offer's frame waits on that
/// color choice instead of owning a prompt while it is live, the choice
/// survives a save and reload, and the picked mana returns to the offer to be
/// spent on accepting.
#[test]
fn a_color_choice_mana_ability_at_extort_returns_to_the_offer() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blind_obedience = scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::White);
    let birds = scenario.add_real_card(P0, "Birds of Paradise", Zone::Battlefield, db);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&growth].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: growth,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is offered");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            })
            .expect("the vanilla creature is a legal target");
    }
    pass_until_extort_offer(&mut runner);
    assert_extort_offer(&runner, blind_obedience);

    // The Birds' mana ability is offered and legal here; activating it asks
    // for the produced color, so the offer's frame must wait on that question.
    let activation = offered_activation(&runner, birds)
        .expect("the engine offers the Birds' mana ability at the extort offer");
    let waiting = runner
        .act(activation)
        .expect("the Birds' mana ability activates at the extort offer");
    assert!(
        matches!(waiting.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "the activation asks its own color question, got {:?}",
        waiting.waiting_for
    );

    // The color choice survives a save and a reload.
    save_and_reload(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "the restored game still asks for the color"
    );

    // Picking white completes the ability and returns to the exact offer.
    runner
        .act(GameAction::ChooseManaColor {
            choice: engine::types::game_state::ManaChoice::SingleColor(
                engine::types::mana::ManaType::White,
            ),
            count: 1,
        })
        .expect("white is a legal answer");
    assert_extort_offer(&runner, blind_obedience);
    assert!(tapped(&runner, birds));
    assert_eq!(pool_total(&runner), 1, "the produced W is in the pool");

    // Accepting spends the produced mana.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert_eq!(life(&runner, P1), 19, "the opponent loses 1 life");
    assert_eq!(life(&runner, P0), 21, "and extort's controller gains it");
    assert_eq!(pool_total(&runner), 0, "the produced W paid the extort");
}

/// CR 605.3a + CR 608.2d + CR 601.2g: Orzhov Signet's "{1}, {T}: Add {W}{B}"
/// paid manually stops in its own `ManaAbilityManaPayment` window at the
/// extort offer. The window survives a save and reload, its payment and
/// production complete back into the offer, and accepting spends the built
/// pool.
#[test]
fn a_signet_paid_manually_at_extort_returns_to_the_offer() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blind_obedience = scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let signet = scenario.add_real_card(P0, "Orzhov Signet", Zone::Battlefield, db);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    let card_id = runner.state().objects[&growth].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: growth,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is offered");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            })
            .expect("the vanilla creature is a legal target");
    }
    pass_until_extort_offer(&mut runner);
    assert_extort_offer(&runner, blind_obedience);

    // Build the {1} the Signet's own cost will need: tap the Plains at the offer.
    let tap = offered_tap(&runner, plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    runner
        .act(tap)
        .expect("the Plains taps at the extort offer");
    assert_extort_offer(&runner, blind_obedience);

    // The Signet's mana ability is offered; manual payment stops in its own window.
    let activation = offered_activation(&runner, signet)
        .expect("the engine offers the Signet's mana ability at the extort offer");
    // The player directs the {1}'s payment (manual mana mode): the offered
    // action's payment mode is replaced, the activation itself is unchanged.
    let activation = match activation {
        GameAction::ActivateAbility {
            source_id,
            ability_index,
            ..
        } => GameAction::ActivateAbility {
            source_id,
            ability_index,
            payment_mode: CastPaymentMode::Manual,
        },
        other => panic!("expected a mana-ability activation, got {other:?}"),
    };
    let waiting = runner
        .act(activation)
        .expect("the Signet's mana ability activates at the extort offer");
    assert!(
        matches!(&waiting.waiting_for, WaitingFor::ManaAbilityManaPayment { player, .. } if *player == P0),
        "the manual activation stops in its own payment window, got {:?}",
        waiting.waiting_for
    );

    // The window survives a save and a reload.
    save_and_reload(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { .. }
        ),
        "the restored game still waits in the Signet's payment window"
    );

    // Pin the built W to pay the {1}, then confirm.
    let pip = pool_pips(&runner, P0)[0];
    runner
        .act(GameAction::SpendPoolMana { pip_id: pip })
        .expect("the pinned unit pays the {1}");
    runner
        .act(GameAction::PassPriority)
        .expect("the payment is confirmed");
    assert_extort_offer(&runner, blind_obedience);
    assert!(tapped(&runner, signet), "the Signet paid its tap cost");
    assert_eq!(
        pool_total(&runner),
        2,
        "the Signet's W and B are in the pool"
    );

    // Accepting spends one of the built units.
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert_eq!(life(&runner, P1), 19, "the opponent loses 1 life");
    assert_eq!(life(&runner, P0), 21, "and extort's controller gains it");
    assert_eq!(pool_total(&runner), 1, "one built unit paid the extort");
}

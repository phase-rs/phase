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
        WaitingFor::OptionalEffectChoice {
            source_id,
            source_display_name,
            ..
        } => {
            assert_eq!(
                *source_id, blind_obedience,
                "the offer is Blind Obedience's extort"
            );
            assert_eq!(
                source_display_name.get().as_deref(),
                Some("Blind Obedience"),
                "the restored offer keeps the captured source name"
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
    let signet_offered = offered_activation(&runner, signet)
        .expect("the Signet's mana ability is offered at priority");
    // Both are offered through the typed interaction at priority too, so its
    // silence at the offer below is a suppression.
    assert!(
        interaction_submission_for(&mut runner, P0, &held_tap).is_some(),
        "the typed interaction offers the fifth Swamp's tap at priority"
    );
    assert!(
        interaction_submission_for(&mut runner, P0, &signet_offered).is_some(),
        "the typed interaction offers the Signet's activation at priority"
    );
    let signet_activation = match signet_offered.clone() {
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

    // Pay the guardian's {3}{B} from four Swamps tapped by hand: an automatic
    // payment would tap the Signet (it nets a mana), leaving nothing for the
    // Signet assertions below to suppress.
    for &swamp in &swamps[..4] {
        let tap = offered_tap(&runner, swamp).expect("each Swamp's tap is offered at priority");
        runner.act(tap).expect("the Swamp taps at priority");
    }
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
    // The cast paid {3}{B} from four Swamps; the fifth and the Signet are
    // still untapped, so the manaless offer's silence about them is a
    // suppression, not a tautology.
    assert!(
        !tapped(&runner, held_swamp),
        "the fifth Swamp is untapped at the manaless offer"
    );
    assert!(
        !tapped(&runner, signet),
        "the Signet is untapped at the manaless offer"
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
    // `is_mana_ability` covers land taps only; the Signet's activation is an
    // `ActivateAbility`, so its own bucket is checked against the activation
    // captured at priority.
    assert!(
        !grouped
            .get(&signet)
            .is_some_and(|actions| actions.contains(&signet_offered)),
        "a manaless may does not offer the Signet's activation"
    );
    // The typed interaction offers neither either.
    assert!(
        interaction_submission_for(&mut runner, P0, &held_tap).is_none(),
        "the typed interaction offers no land tap at a manaless may"
    );
    assert!(
        interaction_submission_for(&mut runner, P0, &signet_offered).is_none(),
        "the typed interaction offers no Signet activation at a manaless may"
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

/// The typed interaction a human seat is shown — the authority bound, the
/// state filtered for `viewer`, the projection derived from that copy — and
/// the submission that picks `action` from it: the exact choice whose action
/// surface names `action`, under its opportunity's ID. `None` when the
/// projection does not offer `action`.
fn interaction_submission_for(
    runner: &mut GameRunner,
    viewer: PlayerId,
    action: &GameAction,
) -> Option<engine::types::interaction::InteractionSubmission> {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, interaction_action_id,
    };
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionPresentationSurface, InteractionResponse,
        InteractionSessionId, InteractionSubmission,
    };
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("issue-11696".to_string()),
    )
    .expect("the interaction authority binds");
    let state = runner.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
    let view = derive_viewer_interaction(state, &filtered, viewer);
    let wanted = interaction_action_id(action);
    view.opportunities.iter().find_map(|opportunity| {
        let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
            return None;
        };
        choices
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(
                        surface,
                        InteractionPresentationSurface::Action { action_id: Some(id), .. }
                            if *id == wanted
                    )
                })
            })
            .map(|choice| InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response: InteractionResponse::Choose {
                    choice_id: choice.id.clone(),
                },
            })
    })
}

/// Submit `action` through the typed interaction `viewer` is shown.
fn submit_through_interaction(runner: &mut GameRunner, viewer: PlayerId, action: &GameAction) {
    let submission = interaction_submission_for(runner, viewer, action)
        .unwrap_or_else(|| panic!("the typed interaction offers {action:?}"));
    let applied =
        engine::game::interaction::submit_interaction(runner.state_mut(), viewer, submission)
            .expect("the published choice is accepted");
    assert_eq!(
        &applied.action, action,
        "the published choice materializes the offered action"
    );
}

/// The engine-published undo affordance `viewer` receives
/// (`DerivedViews::undoable_mana_taps`), derived the way every transport
/// derives it: from the state filtered for that viewer.
fn published_undos(runner: &GameRunner, viewer: PlayerId) -> Vec<ObjectId> {
    let state = runner.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
    engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
        .undoable_mana_taps
}

/// CR 605.3a + CR 608.2g: a client using the typed interaction contract can
/// choose which land pays Extort. The Plains' tap is published as an exact
/// choice at the offer, submitting its ID taps that Plains and returns to the
/// same offer, and accepting spends the white mana it made — the second usable
/// Plains is never touched.
#[test]
fn a_typed_interaction_client_chooses_the_land_that_pays_extort() {
    let mut board = extort_board();
    cast_growth(&mut board);
    pass_until_extort_offer(&mut board.runner);
    assert_extort_offer(&board.runner, board.blind_obedience);

    let tap = offered_tap(&board.runner, board.plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    submit_through_interaction(&mut board.runner, P0, &tap);
    assert_extort_offer(&board.runner, board.blind_obedience);
    assert!(tapped(&board.runner, board.plains));
    assert_eq!(pool_total(&board.runner), 1, "the W pip is in the pool");

    // The undo is published through the same projection.
    let undo = GameAction::UntapLandForMana {
        object_id: board.plains,
    };
    assert!(
        interaction_submission_for(&mut board.runner, P0, &undo).is_some(),
        "the typed interaction offers the undo of the fresh tap"
    );

    board
        .runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("the extort payment is accepted");
    assert!(
        !tapped(&board.runner, board.second_plains),
        "the second usable Plains stays untapped"
    );
    assert!(!tapped(&board.runner, board.mountain), "no auto-selection");
    assert_eq!(pool_total(&board.runner), 0, "the chosen Plains' W paid");
    assert_eq!(life(&board.runner, P1), 19);
    assert_eq!(life(&board.runner, P0), 21);
}

/// CR 605.3a + CR 118.12: the typed projection's mana gate is the one the
/// board map shares, so the sibling payment prompt — Censor's "Counter target
/// spell unless its controller pays {1}" — publishes the payer's land taps
/// too: a typed client chooses the Plains, returns to the same unless payment,
/// and pays it from that mana while the second Plains stays untapped.
#[test]
fn a_typed_interaction_client_chooses_the_land_that_pays_an_unless_cost() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::Green);
    let plains = scenario.add_basic_land(P0, ManaColor::White);
    let second_plains = scenario.add_basic_land(P0, ManaColor::White);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let censor = scenario.add_real_card(P1, "Censor", Zone::Hand, db);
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
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes with Giant Growth on the stack");
    let card_id = runner.state().objects[&censor].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: censor,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Censor");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(growth)),
            })
            .expect("Giant Growth is a legal target");
    }
    for _ in 0..6 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::UnlessPayment { player, .. } => {
                assert_eq!(player, P0, "Giant Growth's controller is asked to pay");
                break;
            }
            other => panic!("Censor's unless payment never opened, got {other:?}"),
        }
    }

    let tap = offered_tap(&runner, plains)
        .expect("the engine offers the Plains' mana ability at the unless payment");
    submit_through_interaction(&mut runner, P0, &tap);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ),
        "the tap returns to the same unless payment, got {:?}",
        runner.state().waiting_for
    );
    assert!(tapped(&runner, plains));
    assert_eq!(pool_total(&runner), 1, "the W pip is in the pool");

    runner
        .act(GameAction::PayUnlessCost { pay: true })
        .expect("the unless cost is paid");
    assert!(
        !tapped(&runner, second_plains),
        "the second Plains stays untapped"
    );
    assert_eq!(
        pool_total(&runner),
        0,
        "the chosen Plains' W paid the {{1}}"
    );
    assert_eq!(
        runner.state().objects[&growth].zone,
        Zone::Stack,
        "the paid unless cost keeps Giant Growth on the stack"
    );
}

/// CR 605.3b: the board's undo affordance is the reducer's own check. The
/// Plains tapped at Extort's offer is published for undo at once; while the
/// Signet's own payment window asks its question, nothing is (that prompt
/// accepts no undo); and after the Plains' W paid the Signet's {1}, the
/// Plains is still on the tap record but no longer published — and the
/// reducer refuses its undo, so the board offers nothing that fails.
#[test]
fn the_undo_affordance_drops_a_land_whose_mana_paid_for_the_signet() {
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
    assert!(
        published_undos(&runner, P0).is_empty(),
        "nothing is tapped yet"
    );

    let tap = offered_tap(&runner, plains)
        .expect("the engine offers the Plains' mana ability at the extort offer");
    runner
        .act(tap)
        .expect("the Plains taps at the extort offer");
    assert_eq!(
        published_undos(&runner, P0),
        vec![plains],
        "the fresh tap is published for undo"
    );
    assert!(
        published_undos(&runner, P1).is_empty(),
        "the affordance is the viewer's own"
    );

    let activation = match offered_activation(&runner, signet)
        .expect("the engine offers the Signet's mana ability at the extort offer")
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
    runner
        .act(activation)
        .expect("the Signet's mana ability activates at the extort offer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaAbilityManaPayment { .. }
        ),
        "the manual activation stops in its own payment window"
    );
    assert!(
        published_undos(&runner, P0).is_empty(),
        "the Signet's payment window accepts no undo, so none is published"
    );

    let pip = pool_pips(&runner, P0)[0];
    runner
        .act(GameAction::SpendPoolMana { pip_id: pip })
        .expect("the pinned unit pays the {1}");
    runner
        .act(GameAction::PassPriority)
        .expect("the payment is confirmed");
    assert_extort_offer(&runner, blind_obedience);

    // Reach: the Plains is still on the tap record, so the absence below is
    // the spent-mana check, not a missing record.
    assert!(
        runner
            .state()
            .lands_tapped_for_mana
            .get(&P0)
            .is_some_and(|ids| ids.contains(&plains)),
        "the Plains' tap stays on record after its mana paid the Signet"
    );
    assert!(
        published_undos(&runner, P0).is_empty(),
        "a land whose mana was spent is not published for undo"
    );
    let undo = GameAction::UntapLandForMana { object_id: plains };
    assert!(
        interaction_submission_for(&mut runner, P0, &undo).is_none(),
        "nor offered through the typed interaction"
    );
    runner
        .act(undo)
        .expect_err("the reducer refuses the same undo");
    assert!(tapped(&runner, plains));
}

/// CR 800.4f + CR 605.3a: in a three-player game, Smothering Tithe ("Whenever
/// an opponent draws a card, that player may pay {2}. If the player doesn't,
/// you create a Treasure token.") asks P1 after their Reach Through Mists
/// draw. P1 activates Birds of Paradise at the offer and concedes at its color
/// choice. The cost is not paid: the Tithe's controller gets exactly one
/// Treasure, the offer's frame is gone, and the surviving players play on.
#[test]
fn conceding_at_a_mana_abilitys_own_question_declines_the_offer() {
    let (mut runner, birds) = smothering_tithe_offer(|scenario| {
        let db = shared_card_db().expect("the checked-in fixture contains Birds of Paradise");
        scenario.add_real_card(P1, "Birds of Paradise", Zone::Battlefield, db)
    });
    let activation = offered_activation(&runner, birds)
        .expect("the engine offers the Birds' mana ability at the Tithe offer");
    runner
        .act(activation)
        .expect("the Birds' mana ability activates at the Tithe offer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "the Birds ask their own color question, got {:?}",
        runner.state().waiting_for
    );

    concede_at_tithe_offer_and_assert_decline(&mut runner);
}

/// CR 104.3a + CR 800.4f: P1 can concede while choosing the recipient of
/// Victory Chimes' mana. The Tithe payment goes unpaid and P0 gets a Treasure.
#[test]
fn conceding_at_mana_recipient_choice_declines_tithe_offer() {
    let (mut runner, chimes) = smothering_tithe_offer(|scenario| {
        scenario
            .add_artifact_from_oracle(
                P1,
                "Victory Chimes",
                "Untap this artifact during each other player's untap step.\n{T}: A player of your choice adds {C}.",
            )
            .id()
    });
    let activation = offered_activation(&runner, chimes)
        .expect("the engine offers Victory Chimes at the Tithe offer");
    runner
        .act(activation)
        .expect("Victory Chimes activates at the Tithe offer");
    let prompt = &runner.state().waiting_for;
    let WaitingFor::NamedChoice {
        player: P1,
        options,
        source: Some(_),
        ..
    } = prompt
    else {
        panic!("P1 must be choosing the mana recipient, got {prompt:?}");
    };
    assert!(
        prompt.is_mana_ability_continuation(),
        "the mana activation owns the recipient prompt"
    );
    assert_eq!(options, &["0", "1", "2"]);

    concede_at_tithe_offer_and_assert_decline(&mut runner);
}

fn smothering_tithe_offer(
    add_mana_source: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Smothering Tithe", Zone::Battlefield, db);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let plains = scenario.add_basic_land(P1, ManaColor::White);
    let second_plains = scenario.add_basic_land(P1, ManaColor::White);
    let source = add_mana_source(&mut scenario);
    let mists = scenario.add_real_card(P1, "Reach Through Mists", Zone::Hand, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    // P0 passes; P1 casts the draw during P0's turn.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let card_id = runner.state().objects[&mists].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mists,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Reach Through Mists");
    let mut offered = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P1, "the drawing opponent is asked to pay");
                offered = true;
                break;
            }
            other => panic!("Smothering Tithe's offer never opened, got {other:?}"),
        }
    }
    assert!(offered, "Smothering Tithe's offer opens");
    assert!(
        !tapped(&runner, plains) && !tapped(&runner, second_plains),
        "two usable Plains are untapped at the offer"
    );

    (runner, source)
}

fn concede_at_tithe_offer_and_assert_decline(runner: &mut GameRunner) {
    assert!(runner.state().active_optional_effect_frame().is_some());
    let treasures_before = treasures(runner, P0);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the mana ability's prompt");

    assert_eq!(
        treasures(runner, P0),
        treasures_before + 1,
        "the unpaid cost gives the Tithe's controller exactly one Treasure"
    );
    assert!(
        runner.state().active_optional_effect_frame().is_none(),
        "the offer's frame is settled, not stranded"
    );
    match runner.state().waiting_for.clone() {
        WaitingFor::Priority { player } => assert_ne!(player, P1, "a surviving player acts"),
        other => panic!("the survivors return to priority, got {other:?}"),
    }
    // The survivors play on: the stack drains through ordinary passes.
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("a surviving player passes priority");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the survivors keep playing, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 104.3a + CR 800.4f: in a duel, the payer conceding at a mana ability's
/// own question at Extort ends the game cleanly — the offer's frame waiting on
/// that question does not wedge the finished game.
#[test]
fn conceding_a_duel_at_a_mana_abilitys_own_question_ends_the_game() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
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
    let activation = offered_activation(&runner, birds)
        .expect("the engine offers the Birds' mana ability at the extort offer");
    runner
        .act(activation)
        .expect("the Birds' mana ability activates at the extort offer");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseManaColor { .. }
    ));

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes at the color choice");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P1) }
        ),
        "the duel ends with the other player winning, got {:?}",
        runner.state().waiting_for
    );
}

/// Treasure tokens `player` controls on the battlefield.
fn treasures(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.controller == player && object.name == "Treasure"
        })
        .count()
}

/// P0 passes; P1 taps `island` and casts Reach Through Mists ("Draw a card.")
/// with its {U} during P0's turn, and the game passes priority until
/// Smothering Tithe asks P1 whether to pay {2}. Tapping the Island by hand
/// keeps the automatic payment off every other mana source.
fn open_tithe_offer(runner: &mut GameRunner, island: ObjectId, mists: ObjectId) {
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let tap = offered_tap(runner, island).expect("P1 can tap the Island at priority");
    runner.act(tap).expect("P1 taps the Island");
    let card_id = runner.state().objects[&mists].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: mists,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 casts Reach Through Mists");
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P1, "the drawing opponent is asked to pay");
                return;
            }
            other => panic!("Smothering Tithe's offer never opened, got {other:?}"),
        }
    }
    panic!("priority passing never settled on Smothering Tithe's offer");
}

/// Whether the trusted save of the live state carries `key` with a value: the
/// engine's private continuations are serialized only there.
fn trusted_save_carries(runner: &GameRunner, key: &str) -> bool {
    fn find(value: &serde_json::Value, key: &str) -> bool {
        match value {
            serde_json::Value::Object(map) => map
                .iter()
                .any(|(name, inner)| (name == key && !inner.is_null()) || find(inner, key)),
            serde_json::Value::Array(items) => items.iter().any(|inner| find(inner, key)),
            _ => false,
        }
    }
    let persisted = engine::types::game_state::PersistedGameState::capture(runner.state().clone());
    find(
        &serde_json::to_value(&persisted).expect("the trusted save serializes"),
        key,
    )
}

/// After P1 concedes at a nested question of the mana ability they activated
/// at Smothering Tithe's offer: the unpaid cost gives P0 exactly one Treasure
/// (CR 800.4f), the offer's frame and `parked_key`'s continuation are gone,
/// and a surviving player takes a legal action.
fn assert_tithe_declined_after_concession(
    runner: &mut GameRunner,
    treasures_before: usize,
    parked_key: &str,
) {
    assert_eq!(
        treasures(runner, P0),
        treasures_before + 1,
        "the unpaid cost gives the Tithe's controller exactly one Treasure"
    );
    assert!(
        runner.state().active_optional_effect_frame().is_none(),
        "the offer's frame is settled, not stranded"
    );
    assert!(
        !trusted_save_carries(runner, parked_key),
        "the retired activation's {parked_key} continuation is cleared"
    );
    match runner.state().waiting_for.clone() {
        WaitingFor::Priority { player } => assert_ne!(player, P1, "a surviving player acts"),
        other => panic!("the survivors return to priority, got {other:?}"),
    }
    runner
        .act(GameAction::PassPriority)
        .expect("a surviving player passes priority");
}

/// CR 800.4f + CR 605.4a: in a three-player game P1 activates Gyre Engineer
/// ("{T}: Add {G}{U}.") at Smothering Tithe's offer. Kinnan, Bonder Prodigy
/// ("Whenever you tap a nonland permanent for mana, add one mana of any type
/// that permanent produced.") then asks P1 to choose green or blue — a
/// triggered mana ability paused inside the activation, which itself has
/// finished. P1 concedes at that choice: the cost is not paid, P0 gets exactly
/// one Treasure, the paused trigger and the offer are both settled, and the
/// survivors play on.
#[test]
fn conceding_at_a_triggered_mana_abilitys_question_declines_the_offer() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Smothering Tithe", Zone::Battlefield, db);
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_real_card(P1, "Kinnan, Bonder Prodigy", Zone::Battlefield, db);
    let gyre = scenario.add_real_card(P1, "Gyre Engineer", Zone::Battlefield, db);
    let mists = scenario.add_real_card(P1, "Reach Through Mists", Zone::Hand, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    open_tithe_offer(&mut runner, island, mists);
    assert!(
        !tapped(&runner, gyre),
        "Gyre Engineer is untapped at the offer"
    );
    let activation = offered_activation(&runner, gyre)
        .expect("the engine offers Gyre Engineer's mana ability at the Tithe offer");
    runner
        .act(activation)
        .expect("Gyre Engineer's mana ability activates at the Tithe offer");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { .. }
        ),
        "Kinnan asks which type to add, got {:?}",
        runner.state().waiting_for
    );
    // Reach: the question belongs to the triggered mana ability's carrier, not
    // to the (finished) Gyre Engineer activation.
    assert!(
        trusted_save_carries(&runner, "pending_triggered_mana_resume"),
        "Kinnan's trigger is paused in its own carrier"
    );

    let treasures_before = treasures(&runner, P0);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at Kinnan's choice");
    assert_tithe_declined_after_concession(
        &mut runner,
        treasures_before,
        "pending_triggered_mana_resume",
    );
}

/// CR 800.4f + CR 616.1: in a three-player game P1 activates Phyrexian Altar
/// ("Sacrifice a creature: Add one mana of any color.") at Smothering Tithe's
/// offer and sacrifices Darksteel Colossus under Rest in Peace, so the
/// sacrifice pauses at P1's choice of replacement. P1 concedes at that choice:
/// the cost is not paid, P0 gets exactly one Treasure, the paused sacrifice and
/// the offer are both settled, and the survivors play on.
#[test]
fn conceding_at_a_mana_abilitys_cost_replacement_choice_declines_the_offer() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Smothering Tithe", Zone::Battlefield, db);
    let island = scenario.add_basic_land(P1, ManaColor::Blue);
    // Two Plains make the {2} payable, so the offer is a real choice.
    scenario.add_basic_land(P1, ManaColor::White);
    scenario.add_basic_land(P1, ManaColor::White);
    let altar = scenario.add_real_card(P1, "Phyrexian Altar", Zone::Battlefield, db);
    let colossus = scenario.add_real_card(P1, "Darksteel Colossus", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Rest in Peace", Zone::Battlefield, db);
    let mists = scenario.add_real_card(P1, "Reach Through Mists", Zone::Hand, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    open_tithe_offer(&mut runner, island, mists);
    let activation = match offered_activation(&runner, altar)
        .expect("the engine offers Phyrexian Altar's mana ability at the Tithe offer")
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
    runner
        .act(activation)
        .expect("Phyrexian Altar's mana ability activates at the Tithe offer");
    if !matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ) {
        runner
            .act(GameAction::SelectCards {
                cards: vec![colossus],
            })
            .expect("Darksteel Colossus is sacrificed to the Altar");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Rest in Peace and Darksteel Colossus compete for the sacrifice, got {:?}",
        runner.state().waiting_for
    );
    // Reach: the question belongs to the Altar's parked sacrifice.
    assert!(
        trusted_save_carries(&runner, "pending_cost_move_resume"),
        "the Altar's paused sacrifice is parked in its mana-ability root"
    );

    let treasures_before = treasures(&runner, P0);
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at the replacement choice");
    assert_tithe_declined_after_concession(
        &mut runner,
        treasures_before,
        "pending_cost_move_resume",
    );
}

/// Pass priority (declaring no attackers or blockers) until `player`'s
/// precombat main phase gives priority.
fn advance_to_main_phase_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..80 {
        let state = runner.state();
        if state.active_player == player
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
            && state.stack.is_empty()
        {
            return;
        }
        let action = match state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            ref other => panic!("unexpected prompt while advancing turns: {other:?}"),
        };
        runner.act(action).expect("the turn advances");
    }
    panic!("never reached {player:?}'s precombat main phase");
}

/// CR 723.5 + CR 605.3b: P0 activates Mindslaver ("{4}, {T}, Sacrifice
/// Mindslaver: You control target player during that player's next turn.")
/// targeting P1. During P1's controlled turn P0 casts Giant Growth for P1, who
/// controls Blind Obedience (Extort), and taps P1's Plains at the offer. The
/// tap is booked to P1, and only P0 can submit its undo, so only P0's board
/// receives the undo affordance; P1's submission is refused, and P0's untaps
/// the Plains and restores the same offer.
#[test]
fn the_undo_affordance_goes_to_the_player_controlling_the_payer() {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mindslaver = scenario.add_real_card(P0, "Mindslaver", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let blind_obedience = scenario.add_real_card(P1, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P1, ManaColor::Green);
    let plains = scenario.add_basic_land(P1, ManaColor::White);
    let bears = scenario.add_vanilla(P1, 2, 2);
    let growth = scenario.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    for seat in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(seat, "Grizzly Bears", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);

    runner
        .act(GameAction::ActivateAbility {
            source_id: mindslaver,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 activates Mindslaver");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("P1 is a legal target");
    }
    advance_to_main_phase_of(&mut runner, P1);
    assert_eq!(
        runner.state().turn_decision_controller,
        Some(P0),
        "P0 controls P1's turn"
    );

    let card_id = runner.state().objects[&growth].card_id;
    engine::game::engine::apply(
        runner.state_mut(),
        P0,
        GameAction::CastSpell {
            object_id: growth,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("P0 casts Giant Growth for P1");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        engine::game::engine::apply(
            runner.state_mut(),
            P0,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
        )
        .expect("the vanilla creature is a legal target");
    }
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P1, "the controlled player is the one asked to pay");
                break;
            }
            other => panic!("extort offer never opened, got {other:?}"),
        }
    }
    assert_extort_offer(&runner, blind_obedience);

    let tap =
        offered_tap(&runner, plains).expect("the engine offers P1's Plains at the extort offer");
    engine::game::engine::apply(runner.state_mut(), P0, tap)
        .expect("P0 taps P1's Plains at the extort offer");
    assert!(tapped(&runner, plains));
    assert_eq!(
        published_undos(&runner, P0),
        vec![plains],
        "the controlling player's board receives the undo"
    );
    assert!(
        published_undos(&runner, P1).is_empty(),
        "the controlled player's board offers no undo they cannot submit"
    );
    let undo = GameAction::UntapLandForMana { object_id: plains };
    assert!(
        interaction_submission_for(&mut runner, P0, &undo).is_some(),
        "the typed interaction offers the controller the same undo"
    );

    engine::game::engine::apply(runner.state_mut(), P1, undo.clone())
        .expect_err("the controlled player cannot submit the undo");
    assert!(tapped(&runner, plains));
    engine::game::engine::apply(runner.state_mut(), P0, undo)
        .expect("the controlling player undoes the tap");
    assert!(!tapped(&runner, plains), "the Plains untaps");
    assert_extort_offer(&runner, blind_obedience);
    assert!(
        published_undos(&runner, P0).is_empty(),
        "nothing is left to undo"
    );
}

/// CR 605.3a + CR 702.101a: Birds of Paradise activated at Blind Obedience's extort offer takes
/// the offer's prompt for its own color question, and that activation's journal slice replays
/// the hand-off: the replayed offer frame's owner, the prompt and the resolution stack equal the
/// live ones.
#[test]
fn the_offer_prompt_handed_to_a_mana_ability_replays_from_the_journal() {
    use engine::types::resolution::OptionalEffectPromptOwner;
    let owner = |state: &engine::types::game_state::GameState| {
        state
            .active_optional_effect_frame()
            .map(|frame| frame.prompt_owner)
    };
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let blind_obedience = scenario.add_real_card(P0, "Blind Obedience", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::White);
    let birds = scenario.add_real_card(P0, "Birds of Paradise", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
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
            .expect("Grizzly Bears is a legal target");
    }
    pass_until_extort_offer(&mut runner);
    assert_extort_offer(&runner, blind_obedience);
    let before = runner.state().clone();
    assert_eq!(owner(&before), Some(OptionalEffectPromptOwner::Frame));

    let activation = offered_activation(&runner, birds)
        .expect("the engine offers the Birds' mana ability at the extort offer");
    runner
        .act(activation)
        .expect("the Birds' mana ability activates at the extort offer");
    let live = runner.state();
    assert!(
        matches!(live.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "the activation asks its own color question, got {:?}",
        live.waiting_for
    );
    assert_eq!(owner(live), Some(OptionalEffectPromptOwner::ManaAbility));

    let slice = engine::analysis::repetition_delta::slice_between(&before, live).expect("one turn");
    let mut replay = before.clone();
    engine::game::period_batch::apply_slice(&mut replay, &slice).expect("the slice replays");
    assert_eq!(owner(&replay), Some(OptionalEffectPromptOwner::ManaAbility));
    assert_eq!(replay.waiting_for, live.waiting_for);
    assert_eq!(replay.resolution_stack, live.resolution_stack);
}

/// CR 708.5: a face-down extort source is named only in the controller's
/// projections; the parked mana-color resume must not leak it to opponents, and
/// answering the color choice restores the named offer for its controller.
#[test]
fn a_face_down_extort_source_is_redacted_from_the_parked_color_prompt() {
    use engine::game::visibility::filter_state_for_viewer;
    use engine::types::game_state::ManaChoice;
    use engine::types::mana::ManaType;

    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 5]);
    scenario.with_library_top(P1, &["Island"; 5]);
    let parasite = scenario.add_real_card(P0, "Thrull Parasite", Zone::Battlefield, db);
    let birds = scenario.add_real_card(P0, "Birds of Paradise", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::White);
    let bears = scenario.add_vanilla(P0, 2, 2);
    let growth = scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_basic_land(P1, ManaColor::Blue);
    let cyber = scenario.add_real_card(P1, "Cyber Conversion", Zone::Hand, db);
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

    // While extort is on the stack, the opponent turns the source face down.
    let mut cast_cyber = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { player } if player == P1 && !cast_cyber => {
                runner.cast(cyber).target_object(parasite).commit();
                cast_cyber = true;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            _ => break,
        }
        if cast_cyber && !runner.state().stack.iter().any(|entry| entry.id == cyber) {
            break;
        }
    }
    assert!(cast_cyber, "the opponent casts the answer");
    assert!(runner.state().objects[&parasite].face_down);

    pass_until_extort_offer(&mut runner);
    let opponent_offer =
        serde_json::to_value(&filter_state_for_viewer(runner.state(), P1).waiting_for)
            .expect("the offer serializes");
    assert!(
        !opponent_offer.to_string().contains("Thrull Parasite"),
        "the active offer must not name a face-down source: {opponent_offer}"
    );

    let activation =
        offered_activation(&runner, birds).expect("the Birds' mana ability is offered");
    let waiting = runner
        .act(activation)
        .expect("the Birds' mana ability activates at the extort offer");
    assert!(
        matches!(waiting.waiting_for, WaitingFor::ChooseManaColor { .. }),
        "the activation asks its own color question, got {:?}",
        waiting.waiting_for
    );

    let opponent = serde_json::to_value(&filter_state_for_viewer(runner.state(), P1).waiting_for)
        .expect("the parked color prompt serializes");
    assert!(
        !opponent.to_string().contains("Thrull Parasite"),
        "CR 708.5: the parked color prompt must not leak the face-down source: {opponent}"
    );
    let controller = serde_json::to_value(&filter_state_for_viewer(runner.state(), P0).waiting_for)
        .expect("the controller projection serializes");
    assert!(
        controller.to_string().contains("Thrull Parasite"),
        "the controller keeps the captured name: {controller}"
    );

    // Answering the color choice returns to the extort offer, still named for
    // the controller.
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("white is a legal answer");
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice {
            source_id,
            source_display_name,
            ..
        } => {
            assert_eq!(*source_id, parasite);
            assert_eq!(
                source_display_name.get().as_deref(),
                Some("Thrull Parasite"),
                "the restored offer keeps the captured name for its controller"
            );
        }
        other => panic!("extort offer expected, got {other:?}"),
    }
}

/// Blind Obedience, Wild Cantor, Opt and Disperse, verbatim Oracle text.
const BLIND_OBEDIENCE: &str = "Extort (Whenever you cast a spell, you may pay {W/B}. If you \
    do, each opponent loses 1 life and you gain that much life.)\n\
    Artifacts and creatures your opponents control enter tapped.";
const WILD_CANTOR: &str = "({R/G} can be paid with either {R} or {G}.)\n\
    Sacrifice this creature: Add one mana of any color.";
const OPT: &str = "Scry 1. (Look at the top card of your library. You may put that card on the \
    bottom.)\nDraw a card.";
const DISPERSE: &str = "Return target nonland permanent to its owner's hand.";

/// CR 113.7a + CR 400.2 + CR 405.1 + CR 608.2n: Disperse returns Blind
/// Obedience to its owner's hand while its extort trigger waits on the stack.
/// The trigger resolves and offers the payment; Wild Cantor's mana ability,
/// activated at the offer, parks it behind a color choice. The hand is hidden
/// from Player 1, but the extort ability is still on the public stack, so the
/// parked offer keeps the name it was put on the stack with.
#[test]
fn a_bounced_extort_source_keeps_its_name_on_the_parked_color_prompt() {
    use engine::game::visibility::{filter_state_for_viewer, HIDDEN_CARD_NAME};
    use engine::types::game_state::{ManaAbilityResume, ManaChoiceContext};
    use engine::types::mana::ManaCost;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 5]);
    scenario.with_library_top(P1, &["Island"; 5]);
    let blind_obedience = scenario
        .add_enchantment_from_oracle(P0, "Blind Obedience", "")
        .from_oracle_text_with_keywords(&["Extort"], BLIND_OBEDIENCE)
        .id();
    let cantor = scenario
        .add_creature_from_oracle(P0, "Wild Cantor", 1, 1, WILD_CANTOR)
        .with_subtypes(vec!["Human", "Druid"])
        .id();
    let opt = scenario
        .add_spell_to_hand_from_oracle(P0, "Opt", true, OPT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let disperse = scenario
        .add_spell_to_hand_from_oracle(P1, "Disperse", true, DISPERSE)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();

    runner.cast(opt).commit();
    let mut cast_disperse = false;
    for _ in 0..20 {
        let WaitingFor::Priority { player } = runner.state().waiting_for else {
            break;
        };
        if player == P1 && !cast_disperse {
            runner
                .cast(disperse)
                .target_object(blind_obedience)
                .commit();
            runner.resolve_top();
            cast_disperse = true;
        } else {
            runner
                .act(GameAction::PassPriority)
                .expect("priority pass is accepted");
        }
    }
    assert!(cast_disperse, "the opponent casts Disperse");
    assert_eq!(
        runner.state().objects[&blind_obedience].zone,
        Zone::Hand,
        "reach guard: Disperse returned Blind Obedience to its owner's hand"
    );
    assert_extort_offer(&runner, blind_obedience);

    let activation =
        offered_activation(&runner, cantor).expect("Wild Cantor's mana ability is offered");
    runner
        .act(activation)
        .expect("Wild Cantor's mana ability activates at the extort offer");
    let state = runner.state();
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::ChooseManaColor {
                context: ManaChoiceContext::ManaAbility(pending),
                ..
            } if matches!(
                pending.resume,
                ManaAbilityResume::OptionalEffectPayment { source_id, .. }
                    if source_id == blind_obedience
            )
        ),
        "reach guard: the color choice parks the extort offer, got {:?}",
        state.waiting_for
    );

    let opponent = filter_state_for_viewer(state, P1);
    assert_eq!(
        opponent.objects[&blind_obedience].name, HIDDEN_CARD_NAME,
        "CR 400.2: the card in its owner's hand is hidden from Player 1"
    );
    let WaitingFor::ChooseManaColor {
        context: ManaChoiceContext::ManaAbility(pending),
        ..
    } = &opponent.waiting_for
    else {
        panic!(
            "the projection keeps the color choice, got {:?}",
            opponent.waiting_for
        );
    };
    let ManaAbilityResume::OptionalEffectPayment {
        source_display_name,
        ..
    } = &pending.resume
    else {
        panic!(
            "the projection keeps the parked offer, got {:?}",
            pending.resume
        );
    };
    assert_eq!(
        source_display_name.get().as_deref(),
        Some("Blind Obedience"),
        "the extort ability is still on the stack, so its name stays public"
    );
}

//! Issue #9760: CR 733.1 — cancelling a cast reverses the whole action and
//! cancels any payments already made. Toxic Deluge's X life announced as an
//! additional cost must remain unpaid when the cast is cancelled at mana payment.
//! No abilities trigger from the undone action, and any announcement triggers
//! staged during cost payment must not survive the cancellation.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const TOXIC_DELUGE: &str =
    "As an additional cost to cast this spell, pay X life.\nAll creatures get -X/-X until end of turn.";
const VILIS_NAME: &str = "Vilis, Broker of Blood";
const VILIS: &str =
    "Flying\n{B}, Pay 2 life: Target creature gets -1/-1 until end of turn.\nWhenever you lose life, draw that many cards. (Damage causes loss of life.)";

#[test]
fn cancel_at_mana_payment_leaves_announced_x_life_unpaid() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let deluge = s
        .add_spell_to_hand_from_oracle(P0, "Toxic Deluge", false, TOXIC_DELUGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    s.add_vanilla(P1, 3, 3);
    for _ in 0..3 {
        s.add_basic_land(P0, ManaColor::Black);
    }
    s.with_life(P0, 10);
    let mut r = s.build();
    let card_id = r.state().objects[&deluge].card_id;
    r.act(GameAction::CastSpell {
        object_id: deluge,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    })
    .expect("cast begins");
    for _ in 0..6 {
        match r.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                r.act(GameAction::ChooseX { value: 3 }).expect("announce X");
            }
            WaitingFor::ManaPayment { .. } => break,
            other => panic!("unexpected prompt before ManaPayment: {other:?}"),
        }
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    assert_eq!(r.life(P0), 10, "X life is still owed at mana payment");
    r.act(GameAction::CancelCast)
        .expect("cancel at ManaPayment");
    assert_eq!(r.state().objects[&deluge].zone, Zone::Hand);
    // CR 733.1: "any payments already made are canceled".
    assert_eq!(r.life(P0), 10, "life remains at 10");
    assert!(r.state().stack.is_empty(), "no trigger survives the cancel");
    assert!(r.state().pending_trigger.is_none());
    assert_eq!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "settled return to priority"
    );
}

/// CR 733.1: "No abilities trigger and no effects apply as a result of an undone action."
/// Uses printed card witness Vilis, Broker of Blood ("Whenever you lose life, draw that many cards").
/// The life-loss trigger waits for payment. The completed-cast control below
/// checks the same trigger fires when the payment commits.
#[test]
fn cancel_at_mana_payment_prevents_life_loss_triggers_from_unpaid_cost() {
    let mut s = GameScenario::new();
    let vilis = s.add_creature_from_oracle(P0, VILIS_NAME, 8, 8, VILIS).id();
    s.at_phase(Phase::PreCombatMain);
    let deluge = s
        .add_spell_to_hand_from_oracle(P0, "Toxic Deluge", false, TOXIC_DELUGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    s.add_vanilla(P1, 3, 3);
    for _ in 0..3 {
        s.add_basic_land(P0, ManaColor::Black);
    }
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Swamp");
    }
    s.with_life(P0, 10);
    let mut r = s.build();
    let initial_hand = r.state().players[0].hand.len();

    let card_id = r.state().objects[&deluge].card_id;
    r.act(GameAction::CastSpell {
        object_id: deluge,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Manual,
    })
    .expect("cast begins");

    for _ in 0..6 {
        match r.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                r.act(GameAction::ChooseX { value: 3 }).expect("announce X");
            }
            WaitingFor::ManaPayment { .. } => break,
            other => panic!("unexpected prompt before ManaPayment: {other:?}"),
        }
    }
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::ManaPayment { .. }
    ));
    assert_eq!(r.life(P0), 10, "X life is still owed at mana payment");

    let pending = r.state().pending_cast.as_ref().expect("pending cast");
    assert_eq!(pending.unpaid_spell_costs.len(), 1);
    assert!(!r.state().stack.iter().any(|entry| entry.source_id == vilis));

    // Cancel the cast at ManaPayment
    r.act(GameAction::CancelCast)
        .expect("cancel at ManaPayment");

    // CR 733.1: Action is reversed, payments are refunded, no abilities trigger.
    assert_eq!(r.state().objects[&deluge].zone, Zone::Hand);
    assert_eq!(r.life(P0), 10, "no life paid before cancel");
    assert!(r.state().stack.is_empty(), "no trigger survives on stack");
    assert!(r.state().pending_trigger.is_none(), "no pending trigger");
    assert_eq!(
        r.state().players[0].hand.len(),
        initial_hand,
        "Vilis drew no cards from the cancelled payment"
    );
    assert_eq!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "settled return to priority"
    );
}

/// Positive control: completing the cast commits the life payment and places
/// Vilis, Broker of Blood's trigger on the stack, drawing cards on resolution.
#[test]
fn completed_cast_with_life_payment_triggers_vilis() {
    let mut s = GameScenario::new();
    let vilis = s.add_creature_from_oracle(P0, VILIS_NAME, 8, 8, VILIS).id();
    s.at_phase(Phase::PreCombatMain);
    let deluge = s
        .add_spell_to_hand_from_oracle(P0, "Toxic Deluge", false, TOXIC_DELUGE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 2,
        })
        .id();
    s.add_vanilla(P1, 3, 3);
    for _ in 0..3 {
        s.add_basic_land(P0, ManaColor::Black);
    }
    for _ in 0..10 {
        s.add_card_to_library_top(P0, "Swamp");
    }
    s.with_life(P0, 10);
    let mut r = s.build();
    let initial_hand = r.state().players[0].hand.len();

    let card_id = r.state().objects[&deluge].card_id;
    r.act(GameAction::CastSpell {
        object_id: deluge,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("cast begins");

    for _ in 0..6 {
        match r.state().waiting_for.clone() {
            WaitingFor::ChooseXValue { .. } => {
                r.act(GameAction::ChooseX { value: 3 }).expect("announce X");
            }
            WaitingFor::Priority { player } if player == P0 => break,
            other => panic!("unexpected prompt during Auto cast: {other:?}"),
        }
    }

    assert_eq!(r.life(P0), 7, "3 life paid for X = 3");
    // Cast completed: Toxic Deluge is on the stack, and Vilis's trigger is on the stack
    assert!(
        r.state().stack.iter().any(|e| e.source_id == vilis),
        "Vilis trigger must be placed on the stack after cast completes"
    );

    // Resolve Vilis's draw trigger: both players pass priority
    r.act(GameAction::PassPriority).expect("P0 passes");
    r.act(GameAction::PassPriority).expect("P1 passes");

    // Vilis drew 3 cards for 3 life lost
    // initial_hand had Toxic Deluge which was cast (-1), plus 3 drawn = initial_hand + 2
    assert_eq!(
        r.state().players[0].hand.len(),
        initial_hand - 1 + 3,
        "Vilis draws 3 cards for the 3 life lost"
    );
}

// CR 603.2 + CR 733.1: Force pays life before the pitch selection.
// Cancel must discard the actual collected trigger and refund the payment.
#[test]
fn cancelling_paid_force_removes_collected_vilis_trigger() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::CostResume;
    let db = crate::support::shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let vilis = s.add_creature_from_oracle(P0, VILIS_NAME, 8, 8, VILIS).id();
    let target = s.add_real_card(P0, "Memnite", Zone::Hand, db);
    let force = s.add_real_card(P0, "Force of Will", Zone::Hand, db);
    let pitch = s.add_real_card(P0, "Opt", Zone::Hand, db);
    s.add_real_card(P0, "Island", Zone::Library, db);
    let mut r = s.build();
    for id in [target, force] {
        r.act(GameAction::CastSpell {
            object_id: id,
            card_id: r.state().objects[&id].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    }
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalCostChoice { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalCost { index: 0 }).unwrap();
    let WaitingFor::PayCost {
        player: P0,
        choices,
        resume: CostResume::SpellCost { spell, .. },
        ..
    } = &r.state().waiting_for
    else {
        panic!("expected pitch selection")
    };
    assert_eq!(choices, &[pitch]);
    assert_eq!(r.life(P0), 19);
    let pending = serde_json::to_value(spell).unwrap();
    let contexts = pending["activation_trigger_collection"]["pending_contexts"]
        .as_array()
        .unwrap();
    assert_eq!(contexts.len(), 1);
    assert_eq!(
        contexts[0]["pending"]["source_id"],
        serde_json::json!(vilis)
    );
    r.act(GameAction::CancelCast).unwrap();
    assert_eq!(r.life(P0), 20);
    assert_eq!(r.state().objects[&force].zone, Zone::Hand);
    assert_eq!(r.state().objects[&pitch].zone, Zone::Hand);
    assert!(r.state().pending_cast.is_none() && r.state().pending_trigger.is_none());
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, target);
    r.advance_until_stack_empty();
    assert_eq!(r.state().players[0].library.len(), 1);
}

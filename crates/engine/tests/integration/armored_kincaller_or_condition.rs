//! Armored Kincaller — `Or`-wrapped performed-gate on an optional ETB trigger.
//!
//! Oracle: "When this creature enters, you may reveal a Dinosaur card from your
//! hand. If you do or if you control another Dinosaur, you gain 3 life."
//!
//! The ETB trigger is `optional` ("you may reveal"); its `GainLife` sub-ability
//! carries the composite condition `Or { [IfYouDo, QuantityCheck(control
//! another Dinosaur)] }`. When the controller DECLINES the optional reveal but
//! controls another Dinosaur, the `Or`'s second disjunct is satisfied, so they
//! must still gain 3 life.
//!
//! Before the fix, `should_resolve_subability_on_optional_decline` classified
//! every `Or`/`And` condition as "not a decline branch" — so on decline the
//! `GainLife` sub-ability was dropped entirely and the player never gained
//! life, even though `QuantityCheck` was true.
//!
//! This drives the real cast -> stack -> ETB trigger -> `OptionalEffectChoice`
//! -> decline pipeline. With no Dinosaur card in hand the reveal is impossible,
//! so no offer is made (CR 608.2d), and the same life totals follow.
//!
//! CR references (verified against docs/MagicCompRules.txt):
//!   - CR 603.3: once an ability triggers, its controller puts it on the stack.
//!   - CR 608.2c: "the controller follows the ability's instructions in the
//!     order written"; a condition that gates an instruction is evaluated as
//!     the ability resolves.
//!   - CR 608.2d: an effect offering a choice (here the optional "you may
//!     reveal") has the player announce it while applying the effect.

use engine::game::scenario::{GameScenario, P0};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::phase::Phase;

/// Armored Kincaller's printed Oracle text — byte-identical to
/// `client/public/card-data.json`.
const ARMORED_KINCALLER: &str = "When this creature enters, you may reveal a \
Dinosaur card from your hand. If you do or if you control another Dinosaur, \
you gain 3 life.";

/// Cast Armored Kincaller and decline any offer. Returns whether the reveal was
/// offered and how much life the controller gained.
fn cast_and_decline(dinosaur_in_hand: bool, another_dinosaur: bool) -> (bool, i32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);

    // Another Dinosaur already on the battlefield satisfies the `QuantityCheck`
    // disjunct of the `Or` condition.
    if another_dinosaur {
        scenario
            .add_creature(P0, "Ranging Raptors", 2, 4)
            .with_subtypes(vec!["Dinosaur"]);
    }
    let kincaller = scenario
        .add_creature_to_hand_from_oracle(P0, "Armored Kincaller", 1, 5, ARMORED_KINCALLER)
        .with_subtypes(vec!["Dinosaur"])
        .id();
    if dinosaur_in_hand {
        scenario
            .add_creature_to_hand(P0, "Raptor", 3, 3)
            .with_subtypes(vec!["Dinosaur"]);
    }

    let mut runner = scenario.build();
    let card_id = runner.state().objects[&kincaller].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: kincaller,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Armored Kincaller");

    let mut offered = false;
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                offered = true;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the offer");
            }
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert!(runner.state().stack.is_empty(), "the trigger resolved");
    (offered, runner.life(P0) - 20)
}

/// Core fix: decline the optional reveal, but control another Dinosaur — the
/// `Or` condition's `QuantityCheck` disjunct is true, so the controller gains
/// 3 life.
#[test]
fn declined_reveal_still_gains_life_when_controlling_another_dinosaur() {
    assert_eq!(cast_and_decline(true, true), (true, 3));
}

/// Control check: decline the optional reveal with NO other Dinosaur on the
/// battlefield — both `Or` disjuncts are false, so no life is gained.
#[test]
fn declined_reveal_no_dinosaur_gains_no_life() {
    assert_eq!(cast_and_decline(true, false), (true, 0));
}

#[test]
fn no_dinosaur_card_means_no_offer_and_another_dinosaur_still_gains_life() {
    assert_eq!(cast_and_decline(false, true), (false, 3));
}

#[test]
fn no_dinosaur_card_and_no_other_dinosaur_means_no_offer_and_no_life() {
    assert_eq!(cast_and_decline(false, false), (false, 0));
}

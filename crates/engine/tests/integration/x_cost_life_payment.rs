//! CR 107.4f + CR 119.4 + CR 601.2b: a mana symbol the player may pay with 2 life takes no
//! mana away from X, whichever route announces X: a spell, an activated ability or a
//! turn-face-up cost. `suspend_begin_to_cast` covers suspending.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ShardChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::parse_mtgjson_mana_cost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const KRRIK: &str = "K'rrik, Son of Yawgmoth";
const CORROSIVE_GALE: &str = "({G/P} can be paid with either {G} or 2 life.)\nCorrosive Gale deals X damage to each creature with flying.";
const DEATH_CLOUD: &str = "Each player loses X life, discards X cards, sacrifices X creatures of their choice, then sacrifices X lands of their choice.";
const DRANA: &str = "Flying\n{X}{B}{B}: Target creature gets -0/-X until end of turn and Drana gets +X/+0 until end of turn.";

/// `P0` at `life` with two Wastes and the other `permanents`, plus what `setup` adds.
fn board(
    permanents: &[&str],
    life: i32,
    setup: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_life(P0, life);
    for name in ["Wastes", "Wastes"].iter().chain(permanents) {
        s.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let object = setup(&mut s);
    (s.build(), object)
}

fn highest_x(r: &GameRunner) -> u32 {
    match r.state().waiting_for {
        WaitingFor::ChooseXValue {
            player: P0, max, ..
        } => max,
        ref other => panic!("expected the X choice, got {other:?}"),
    }
}

fn cast(r: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode,
    })
    .expect("the spell is announced");
}

fn confirm_mana_payment(r: &mut GameRunner) {
    if matches!(r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        r.act(GameAction::PassPriority).expect("pay the cost");
    }
}

/// Corrosive Gale costs {X}{G/P}, and Death Cloud {X}{B}{B}{B} with K'rrik. Two Wastes pay
/// X = 2 only when life pays every symbol.
#[test]
fn a_spell_may_pay_its_symbols_with_life_and_its_x_with_mana() {
    for (name, mana, text, permanents, symbols) in [
        ("Corrosive Gale", "{X}{G/P}", CORROSIVE_GALE, vec![], 1),
        ("Death Cloud", "{X}{B}{B}{B}", DEATH_CLOUD, vec![KRRIK], 3),
    ] {
        for payment_mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
            let context = format!("{name}, {payment_mode:?}");
            let (mut r, spell) = board(&permanents, 20, |s| {
                s.add_spell_to_hand_from_oracle(P0, name, false, text)
                    .with_mana_cost(parse_mtgjson_mana_cost(mana))
                    .id()
            });
            cast(&mut r, spell, payment_mode);
            assert_eq!(highest_x(&r), 2, "{context}");
            r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
            confirm_mana_payment(&mut r);
            assert!(
                matches!(
                    r.state().waiting_for,
                    WaitingFor::PhyrexianPayment { ref shards, .. } if shards.len() == symbols
                ),
                "{context}: {:?}",
                r.state().waiting_for
            );
            r.act(GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife; symbols],
            })
            .expect("life pays the symbols");
            assert_eq!(r.state().objects[&spell].zone, Zone::Stack, "{context}");
            assert_eq!(
                r.state().players[0].life,
                20 - 2 * symbols as i32,
                "{context}"
            );
        }
    }
}

/// CR 119.4 + CR 119.8: only life the player can pay counts. With 1 life, or under Platinum
/// Emperion ("Your life total can't change."), Corrosive Gale's {G/P} needs mana.
#[test]
fn a_symbol_whose_life_cannot_be_paid_takes_mana() {
    for (permanents, life) in [
        (vec!["Forest"], 1),
        (vec!["Forest", "Platinum Emperion"], 20),
    ] {
        let (mut r, spell) = board(&permanents, life, |s| {
            s.add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, CORROSIVE_GALE)
                .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
                .id()
        });
        cast(&mut r, spell, CastPaymentMode::Auto);
        assert_eq!(highest_x(&r), 2, "{permanents:?} at {life} life");
        r.act(GameAction::ChooseX { value: 2 }).expect("X is 2");
        confirm_mana_payment(&mut r);
        assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
        assert_eq!(r.state().players[0].life, life);
    }
}

/// Drana's ability costs {X}{B}{B}: with K'rrik, two Wastes and 4 life pay for X = 2.
#[test]
fn an_activated_ability_may_pay_its_colored_symbols_with_life() {
    for payment_mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        for (life, permanents, highest) in [(20, vec![KRRIK], 2), (3, vec![KRRIK, "Swamp"], 2)] {
            let (mut r, drana) = board(&permanents, life, |s| {
                s.add_creature(P1, "Target Wall", 0, 9);
                s.add_creature_from_oracle(P0, "Drana, Kalastria Bloodchief", 4, 4, DRANA)
                    .id()
            });
            r.act(GameAction::ActivateAbility {
                source_id: drana,
                ability_index: 0,
                payment_mode,
            })
            .expect("the ability is announced");
            assert_eq!(highest_x(&r), highest, "{payment_mode:?} at {life} life");
        }
    }
}

/// CR 119.4 + CR 601.2g: with a manual payment, only a Pristine Talisman that can still be
/// tapped ("{T}: Add {C}. You gain 1 life.") adds its life, for a printed Phyrexian symbol and
/// for one under K'rrik, on a spell and on an ability.
#[test]
fn a_tapped_life_gaining_mana_source_adds_no_life() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    // Tapped: {X} gets the mana left after the symbols that life can't pay.
    // Untapped: one more mana, and life for one more symbol.
    for (name, permanents, life, tapped_max, untapped_max) in [
        ("Corrosive Gale", vec!["Forest"], 1, 2, 4),
        ("Hex Parasite", vec!["Swamp"], 1, 2, 4),
        ("Drana, Kalastria Bloodchief", vec!["Swamp", KRRIK], 3, 2, 4),
    ] {
        for (tapped, highest) in [(true, tapped_max), (false, untapped_max)] {
            let context = format!("{name}, tapped: {tapped}");
            let mut talisman = None;
            let (mut r, object) = board(&permanents, life, |s| {
                talisman = Some(s.add_real_card(P0, "Pristine Talisman", Zone::Battlefield, db));
                s.add_creature(P1, "Target Wall", 0, 9);
                match name {
                    "Corrosive Gale" => s
                        .add_spell_to_hand_from_oracle(P0, name, false, CORROSIVE_GALE)
                        .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
                        .id(),
                    "Hex Parasite" => s.add_real_card(P0, name, Zone::Battlefield, db),
                    _ => s.add_creature_from_oracle(P0, name, 4, 4, DRANA).id(),
                }
            });
            let talisman = talisman.expect("the Talisman");
            r.state_mut().objects.get_mut(&talisman).unwrap().tapped = tapped;
            if name == "Corrosive Gale" {
                cast(&mut r, object, CastPaymentMode::Manual);
            } else {
                r.act(GameAction::ActivateAbility {
                    source_id: object,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Manual,
                })
                .expect("the ability is announced");
            }
            assert_eq!(highest_x(&r), highest, "{context}");
        }
    }
}

/// Bane of the Living's Morph {X}{B}{B}: with K'rrik, X counts every Wastes.
#[test]
fn a_turn_face_up_cost_may_pay_its_colored_symbols_with_life() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let (mut r, bane) = board(&[KRRIK, "Wastes", "Wastes", "Wastes"], 20, |s| {
        s.add_real_card(P0, "Bane of the Living", Zone::Hand, db)
    });
    let card_id = r.state().objects[&bane].card_id;
    r.act(GameAction::PlayFaceDown {
        object_id: bane,
        card_id,
    })
    .expect("{3} casts it face down");
    r.advance_until_stack_empty();
    assert!(r.state().objects[&bane].face_down);

    r.act(GameAction::TurnFaceUp {
        object_id: bane,
        x: None,
    })
    .expect("the morph cost can be paid");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::PayAmountChoice {
                player: P0,
                max: 2,
                ..
            }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SubmitPayAmount { amount: 2 })
        .expect("two Wastes and 4 life pay {2}{B}{B}");
    assert!(!r.state().objects[&bane].face_down);
    assert_eq!(r.state().players[0].life, 16);
}

/// Tainted Remedy turns Pristine Talisman's life gain into life loss, so the
/// life budget for Phyrexian symbols does not increase from tapping it.
/// CR 119.4 + CR 614.12: the replacement effect applies as the life gain would
/// happen, so the net life change is negative and cannot fund life payments.
#[test]
fn tainted_remedy_reduces_life_budget_from_pristine_talisman() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    // Board: 2 Wastes (from board) + Forest + Wastes (from permanents) + Talisman = 5 mana sources
    // Without Tainted Remedy: Tap all 5, Talisman gains 1 life (2→3), pay {G/P} with 2 life (3→1),
    // Forest's {G} + 3 Wastes + Talisman = 5 mana for X = 5.
    // With Tainted Remedy: Talisman loses 1 life (2→1), can't pay {G/P} with life (need 2, have 1),
    // must use Forest's {G} for {G/P}, remaining 3 Wastes + Talisman = 4 mana for X = 4.
    for (has_remedy, expected_max) in [(false, 5), (true, 4)] {
        let mut talisman = None;
        let mut remedy = None;
        let (mut r, gale) = board(&["Forest", "Wastes"], 2, |s| {
            talisman = Some(s.add_real_card(P0, "Pristine Talisman", Zone::Battlefield, db));
            if has_remedy {
                remedy = Some(s.add_real_card(P1, "Tainted Remedy", Zone::Battlefield, db));
            }
            s.add_creature(P1, "Target Wall", 0, 9);
            s.add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, CORROSIVE_GALE)
                .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
                .id()
        });
        let talisman = talisman.expect("the Talisman");
        assert!(!r.state().objects[&talisman].tapped);
        if has_remedy {
            assert!(remedy.is_some());
        }
        cast(&mut r, gale, CastPaymentMode::Manual);
        assert_eq!(
            highest_x(&r),
            expected_max,
            "Tainted Remedy: {has_remedy}"
        );
    }
}

//! CR 107.4f + CR 119.4 + CR 601.2b: a mana symbol the player may pay with 2 life takes no
//! mana away from X, whichever route announces X: a spell, an activated ability or a
//! turn-face-up cost. `suspend_begin_to_cast` covers suspending.
//!
//! CR 601.2g-h: using a mana source can also change the life that pays a cost (Mana
//! Confluence, Pristine Talisman), so the highest X counts the mana and the life that the
//! same use of the sources leaves.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, ManaChoice, ManaChoicePrompt, ShardChoice, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const KRRIK: &str = "K'rrik, Son of Yawgmoth";
const CORROSIVE_GALE: &str = "({G/P} can be paid with either {G} or 2 life.)\nCorrosive Gale deals X damage to each creature with flying.";
const MIND_TWIST: &str = "Target player discards X cards at random.";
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

/// Corrosive Gale costs {X}{G/P}, and Mind Twist {X}{B}. Two Wastes pay
/// X = 2 only when life pays {B}.
#[test]
fn a_spell_may_pay_its_symbols_with_life_and_its_x_with_mana() {
    for (name, mana, text, permanents, symbols) in [
        ("Corrosive Gale", "{X}{G/P}", CORROSIVE_GALE, vec![], 1),
        ("Mind Twist", "{X}{B}", MIND_TWIST, vec![KRRIK], 1),
    ] {
        for payment_mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
            let context = format!("{name}, {payment_mode:?}");
            let (mut r, spell) = board(&permanents, 20, |s| {
                s.add_spell_to_hand_from_oracle(P0, name, false, text)
                    .with_mana_cost(parse_mtgjson_mana_cost(mana))
                    .id()
            });
            cast(&mut r, spell, payment_mode);
            // Mind Twist targets a player: choose one so the cast reaches the X choice.
            if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
                r.act(GameAction::ChooseTarget {
                    target: Some(engine::types::ability::TargetRef::Player(P1)),
                })
                .expect("the target is chosen");
            }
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

/// How X is announced.
#[derive(Clone, Copy, Debug)]
enum Payment {
    /// Corrosive Gale, a spell for {X}{G/P}.
    Gale,
    /// Bond of Agony, a spell for {X}{B} and X life.
    Bond,
    /// Drana's {X}{B}{B} ability.
    Drana,
    /// Hex Parasite's {X}{B/P} ability.
    Parasite,
    /// Krumar Initiate's ability for {X}{B}, {T} and X life.
    Krumar,
    /// Suspending Roiling Horror for {X}{B}{B}{B}.
    Horror,
}

/// `P0` at `life` with `permanents`, and `opposing` for `P1`: announces `payment` and stops
/// at the X choice.
fn announce(
    payment: Payment,
    permanents: &[&str],
    opposing: &[&str],
    life: i32,
    payment_mode: CastPaymentMode,
) -> (GameRunner, ObjectId) {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_life(P0, life);
    for name in permanents {
        s.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for name in opposing {
        s.add_real_card(P1, name, Zone::Battlefield, db);
    }
    s.add_creature(P1, "Target Wall", 0, 9);
    let object = match payment {
        Payment::Gale => s
            .add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, CORROSIVE_GALE)
            .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
            .id(),
        Payment::Bond => s.add_real_card(P0, "Bond of Agony", Zone::Hand, db),
        Payment::Drana => s
            .add_creature_from_oracle(P0, "Drana, Kalastria Bloodchief", 4, 4, DRANA)
            .id(),
        Payment::Parasite => s.add_real_card(P0, "Hex Parasite", Zone::Battlefield, db),
        Payment::Krumar => s.add_real_card(P0, "Krumar Initiate", Zone::Battlefield, db),
        Payment::Horror => s.add_real_card(P0, "Roiling Horror", Zone::Hand, db),
    };
    let mut r = s.build();
    match payment {
        Payment::Gale | Payment::Bond => cast(&mut r, object, payment_mode),
        Payment::Drana | Payment::Parasite | Payment::Krumar | Payment::Horror => {
            let ability_index = r.state().objects[&object]
                .abilities
                .iter()
                .position(|ability| {
                    ability
                        .cost
                        .as_ref()
                        .is_some_and(|cost| format!("{cost:?}").contains("X"))
                })
                .expect("the ability with {X}");
            r.act(GameAction::ActivateAbility {
                source_id: object,
                ability_index,
                payment_mode,
            })
            .expect("the ability is announced");
        }
    }
    (r, object)
}

/// Activates a mana ability of an untapped `name`, one that adds `color` when it's given.
fn tap_for_mana(r: &mut GameRunner, name: &str, color: Option<ManaType>) {
    let source = r
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| r.state().objects[id].name == name && !r.state().objects[id].tapped)
        .unwrap_or_else(|| panic!("no untapped {name}"));
    let (_, _, mut grouped) = engine::ai_support::legal_actions_for_viewer(r.state(), P0);
    let action = grouped
        .remove(&source)
        .unwrap_or_default()
        .into_iter()
        .find(|action| match action {
            GameAction::ActivateAbility { source_id, .. } => *source_id == source,
            GameAction::TapLandForMana { selection, .. }
            | GameAction::ActivateManaSource { selection } => {
                selection.source.object_id == source
                    && color.is_none_or(|color| selection.mana_type == color)
            }
            _ => false,
        })
        .unwrap_or_else(|| panic!("no mana action for {name}: {:?}", r.state().waiting_for));
    r.act(action).expect("the source adds mana");
    if let WaitingFor::ChooseManaColor {
        choice: ManaChoicePrompt::SingleColor { .. },
        ..
    } = &r.state().waiting_for
    {
        r.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color.expect("a color to add")),
            count: 1,
        })
        .expect("the color is chosen");
    }
}

/// Chooses `x`, then pays: by hand with `taps`, or automatically. `symbols` answers the
/// Phyrexian choice, if there is one.
fn pay(r: &mut GameRunner, x: u32, taps: &[(&str, Option<ManaType>)], symbols: &[ShardChoice]) {
    r.act(GameAction::ChooseX { value: x })
        .expect("X is chosen");
    for _ in 0..6 {
        match &r.state().waiting_for {
            WaitingFor::ManaPayment { player: P0, .. } => {
                for (name, color) in taps {
                    tap_for_mana(r, name, *color);
                }
                let pool = r.state().players[0].mana_pool.clone();
                r.act(GameAction::PassPriority)
                    .unwrap_or_else(|error| panic!("{x} with {taps:?} and {pool:?}: {error:?}"));
            }
            WaitingFor::PhyrexianPayment {
                player: P0, shards, ..
            } => {
                assert_eq!(shards.len(), symbols.len());
                r.act(GameAction::SubmitPhyrexianChoices {
                    choices: symbols.to_vec(),
                })
                .expect("the symbols are paid");
            }
            WaitingFor::TargetSelection { .. } => {
                let wall = r
                    .state()
                    .battlefield
                    .iter()
                    .copied()
                    .find(|id| r.state().objects[id].name == "Target Wall")
                    .expect("the Wall");
                r.act(GameAction::ChooseTarget {
                    target: Some(engine::types::ability::TargetRef::Object(wall)),
                })
                .expect("the target is chosen");
            }
            _ => return,
        }
    }
}

fn is_paid(r: &GameRunner, payment: Payment, object: ObjectId) -> bool {
    match payment {
        Payment::Gale | Payment::Bond => r.state().objects[&object].zone == Zone::Stack,
        Payment::Horror => r.state().objects[&object].zone == Zone::Exile,
        Payment::Drana | Payment::Parasite | Payment::Krumar => r.state().stack.len() == 1,
    }
}

const GREEN: Option<ManaType> = Some(ManaType::Green);
const BLACK: Option<ManaType> = Some(ManaType::Black);
const LIFE: ShardChoice = ShardChoice::PayLife;
const MANA: ShardChoice = ShardChoice::PayMana;

/// Tainted Remedy turns Pristine Talisman's life gain into a loss, so tapping it leaves too
/// little life for {G/P}.
/// CR 119.4 + CR 614.6: the life gain never happens and the loss that replaces it does.
#[test]
fn tainted_remedy_reduces_life_budget_from_pristine_talisman() {
    let sources = ["Forest", "Wastes", "Pristine Talisman"];
    let taps = sources.map(|name| (name, None));
    // {G/P} is paid with {G} at 1 life, and without the Remedy with 2 of the 3 life.
    for (opposing, highest, symbol) in [(vec!["Tainted Remedy"], 2, MANA), (vec![], 3, LIFE)] {
        let context = format!("against {opposing:?}");
        let (mut r, gale) = announce(
            Payment::Gale,
            &sources,
            &opposing,
            2,
            CastPaymentMode::Manual,
        );
        assert_eq!(highest_x(&r), highest, "{context}");
        pay(&mut r, highest, &taps, &[symbol]);
        assert!(is_paid(&r, Payment::Gale, gale), "{context}");
        assert_eq!(r.state().players[0].life, 1, "{context}");
        assert_eq!(r.state().players[0].mana_pool.total(), 0, "{context}");
    }
}

/// CR 119.4 + CR 601.2g-h: the highest X can be paid. Life that a source costs, or that the
/// rest of the cost takes, isn't there for a symbol as well, however X is announced.
#[test]
fn the_highest_x_is_paid_by_one_use_of_the_sources() {
    use CastPaymentMode::{Auto, Manual};
    let confluence = "Mana Confluence";
    for (payment, permanents, life, payment_mode, highest, taps, symbols, life_left) in [
        // Two lands and 1 life left: the Confluence pays {G/P}.
        (
            Payment::Gale,
            vec!["Wastes", confluence],
            2,
            Manual,
            1,
            vec![("Wastes", None), (confluence, GREEN)],
            vec![MANA],
            1,
        ),
        (
            Payment::Gale,
            vec!["Wastes", confluence],
            2,
            Auto,
            1,
            vec![],
            vec![MANA],
            1,
        ),
        // Enough life for both.
        (
            Payment::Gale,
            vec!["Wastes", confluence],
            4,
            Manual,
            2,
            vec![("Wastes", None), (confluence, GREEN)],
            vec![LIFE],
            1,
        ),
        // The Talisman's life makes up for the Confluence's.
        (
            Payment::Gale,
            vec!["Wastes", confluence, "Pristine Talisman"],
            3,
            Manual,
            3,
            vec![
                ("Wastes", None),
                ("Pristine Talisman", None),
                (confluence, GREEN),
            ],
            vec![LIFE],
            1,
        ),
        // Damage is lost life too: Ancient Tomb leaves 1.
        (
            Payment::Gale,
            vec!["Forest", "Ancient Tomb"],
            3,
            Manual,
            2,
            vec![("Forest", None), ("Ancient Tomb", None)],
            vec![MANA],
            1,
        ),
        // Shivan Reef's {C} costs no life.
        (
            Payment::Gale,
            vec!["Forest", "Shivan Reef"],
            3,
            Auto,
            2,
            vec![],
            vec![LIFE],
            1,
        ),
        (
            Payment::Drana,
            vec![KRRIK, "Swamp", confluence],
            4,
            Manual,
            1,
            vec![("Swamp", None), (confluence, BLACK)],
            vec![MANA, LIFE],
            1,
        ),
        (
            Payment::Parasite,
            vec!["Swamp", confluence],
            2,
            Manual,
            1,
            vec![("Swamp", None), (confluence, BLACK)],
            vec![MANA],
            1,
        ),
        (
            Payment::Horror,
            vec![KRRIK, "Swamp", "Swamp", confluence],
            6,
            Manual,
            2,
            vec![("Swamp", None), ("Swamp", None), (confluence, BLACK)],
            vec![MANA, LIFE, LIFE],
            1,
        ),
        (
            Payment::Horror,
            vec![KRRIK, "Swamp", "Swamp", confluence],
            6,
            Auto,
            2,
            vec![],
            vec![MANA, LIFE, LIFE],
            1,
        ),
        // X life and the Confluence's life come out of the same total.
        (
            Payment::Krumar,
            vec!["Swamp", confluence, confluence],
            3,
            Manual,
            1,
            vec![("Swamp", None), (confluence, BLACK)],
            vec![],
            1,
        ),
        (
            Payment::Bond,
            vec!["Swamp", confluence, confluence],
            3,
            Manual,
            1,
            vec![("Swamp", None), (confluence, BLACK)],
            vec![],
            1,
        ),
        // So do X life and the 2 life for {B}: X = 3 would take 5.
        (
            Payment::Bond,
            vec![KRRIK, "Swamp", "Wastes", "Wastes"],
            4,
            Manual,
            2,
            vec![("Swamp", None), ("Wastes", None), ("Wastes", None)],
            vec![MANA],
            2,
        ),
    ] {
        let context = format!("{payment:?} with {permanents:?} at {life} life, {payment_mode:?}");
        let (mut r, object) = announce(payment, &permanents, &[], life, payment_mode);
        assert_eq!(highest_x(&r), highest, "{context}");
        pay(&mut r, highest, &taps, &symbols);
        assert!(
            is_paid(&r, payment, object),
            "{context}: {:?}",
            r.state().waiting_for
        );
        assert_eq!(r.state().players[0].life, life_left, "{context}");
    }
}

/// CR 119.4: with no symbol to pay with life, the sources' own payments still share one life
/// total. Four Mana Confluences at 3 life add three mana.
#[test]
fn sources_that_cost_life_share_one_life_total() {
    for (life, highest) in [(3, 2), (4, 3), (20, 3)] {
        let (mut r, spell) = {
            let db = crate::support::shared_card_db().expect("card fixture database");
            let mut s = GameScenario::new();
            s.at_phase(Phase::PreCombatMain);
            s.with_life(P0, life);
            for _ in 0..4 {
                s.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db);
            }
            let spell = s
                .add_spell_to_hand_from_oracle(P0, "Mind Twist", false, MIND_TWIST)
                .with_mana_cost(parse_mtgjson_mana_cost("{X}{B}"))
                .id();
            (s.build(), spell)
        };
        cast(&mut r, spell, CastPaymentMode::Manual);
        // Mind Twist targets a player: choose one so the cast reaches the X choice.
        if matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }) {
            r.act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(P1)),
            })
            .expect("the target is chosen");
        }
        assert_eq!(highest_x(&r), highest, "at {life} life");
    }
}

/// Turning Bane of the Living up for {X}{B}{B} with K'rrik: at 4 life, using the Confluence
/// leaves life for one {B}, so X is 1 either way.
#[test]
fn a_turn_face_up_cost_counts_the_life_its_lands_cost() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let (mut r, bane) = board(&[KRRIK, "Wastes", "Swamp", "Mana Confluence"], 4, |s| {
        s.add_real_card(P0, "Bane of the Living", Zone::Hand, db)
    });
    let card_id = r.state().objects[&bane].card_id;
    r.act(GameAction::PlayFaceDown {
        object_id: bane,
        card_id,
    })
    .expect("{3} casts it face down");
    r.advance_until_stack_empty();
    let state = r.state_mut();
    state.players[0].life = 4;
    let lands: Vec<_> = state.battlefield.iter().copied().collect();
    for id in lands {
        let object = state.objects.get_mut(&id).unwrap();
        object.tapped = object.name == "Wastes";
    }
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
                max: 1,
                ..
            }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SubmitPayAmount { amount: 1 })
        .expect("X = 1 can be paid");
    assert!(!r.state().objects[&bane].face_down);
}

/// CR 601.2g: an automatic payment counts the mana and the life the same use of
/// the sources leaves. The Great Henge ("{T}: Add {G}{G}. You gain 2 life.") and
/// Boseiju, Who Shelters All ("{T}, Pay 2 life: Add {C}.") share one life total:
/// at 3 life they leave 3 life and 3 mana, so Corrosive Gale "{X}{G/P}" offers
/// X = 3 — {X} paid with the mana, {G/P} with 2 life — ending at 1 life.
#[test]
fn automatic_payment_counts_gain_and_loss_from_one_life_total() {
    let db = crate::support::shared_card_db().expect("card fixture database");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.with_life(P0, 3);
    s.add_real_card(P0, "The Great Henge", Zone::Battlefield, db);
    let boseiju = s.add_real_card(P0, "Boseiju, Who Shelters All", Zone::Battlefield, db);
    let spell = s
        .add_spell_to_hand_from_oracle(P0, "Corrosive Gale", false, CORROSIVE_GALE)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{G/P}"))
        .id();
    let mut r = s.build();
    r.state_mut().objects.get_mut(&boseiju).unwrap().tapped = false;
    cast(&mut r, spell, CastPaymentMode::Auto);
    assert_eq!(highest_x(&r), 3);
    r.act(GameAction::ChooseX { value: 3 }).expect("X is 3");
    confirm_mana_payment(&mut r);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::PhyrexianPayment { ref shards, .. } if shards.len() == 1
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayLife],
    })
    .expect("life pays the symbol");
    assert_eq!(r.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(r.state().players[0].life, 1);
}

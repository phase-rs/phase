//! phase-rs/phase#10306: a spell-face or casting-variant election must never
//! wedge the game in a prompt with no answer the player can complete.
//!
//! The reported game: As Foretold with two time counters, Coward // Killer in
//! hand, no mana. `CastSpell` was listed, the cast opened the CR 709.3 face
//! election, and the offer seam rejected both faces — Coward because the
//! pre-target payment check ignored the As Foretold {0} still to be offered
//! after targets, Killer because its mana value is over X. Three seams:
//!
//! - the face election opens only when some face is castable now, in every
//!   zone (CR 709.3a / CR 712.11c);
//! - an alternative cost the cast will still be offered is a pre-target
//!   obligation axis (CR 118.9 + CR 601.2b), and never one the cast already
//!   elected (CR 118.9a);
//! - the targeted-cast completion witness reads the announced spell from the
//!   prompt an election answers, so a face chosen through `ChooseModalFace`,
//!   `ChooseAdventureFace` or `ChooseCastingVariant` is payable through a mana
//!   ability the Auto payer does not activate (CR 601.2g + CR 605.3a).
//!
//! Oracle text of every printed card used here:
//!
//! - Coward // Killer — Coward {1}{R} Sorcery: "Target creature can't block this
//!   turn and becomes a Coward in addition to its other types until end of
//!   turn.\nTime travel." Killer {2}{R}{R} Sorcery: "Killer deals 3 damage to
//!   target creature and each other creature that shares a creature type with
//!   it." The committed card fixture parses Killer as `Effect::Unimplemented`
//!   with no target, so the engine casts it with no target; rows that need
//!   both halves to target use Dead // Gone.
//! - Dead // Gone — Dead {R} Instant: "Dead deals 2 damage to target
//!   creature." Gone {2}{R} Instant: "Return target creature you don't control
//!   to its owner's hand."
//! - As Foretold {2}{U} Enchantment: "At the beginning of your upkeep, put a
//!   time counter on this enchantment.\nOnce each turn, you may pay {0} rather
//!   than pay the mana cost for a spell you cast with mana value X or less,
//!   where X is the number of time counters on this enchantment."
//! - Turn // Burn — Turn {2}{U} Instant: "Until end of turn, target creature
//!   loses all abilities and becomes a red Weird with base power and toughness
//!   0/1.\nFuse (You may cast one or both halves of this card from your hand.)"
//!   Burn {1}{R} Instant: "Burn deals 2 damage to any target.\nFuse (You may
//!   cast one or both halves of this card from your hand.)"
//! - Bonecrusher Giant {2}{R} Creature — Giant: "Whenever this creature becomes
//!   the target of a spell, this creature deals 2 damage to that spell's
//!   controller." // Stomp {1}{R} Instant — Adventure: "Damage can't be
//!   prevented this turn. Stomp deals 2 damage to any target."
//! - Esika, God of the Tree {1}{G}{G}: "Vigilance\n{T}: Add one mana of any
//!   color.\nOther legendary creatures you control have vigilance and \"{T}: Add
//!   one mana of any color.\"" // The Prismatic Bridge {W}{U}{B}{R}{G}: "At the
//!   beginning of your upkeep, reveal cards from the top of your library until
//!   you reveal a creature or planeswalker card. Put that card onto the
//!   battlefield and the rest on the bottom of your library in a random order."
//! - Toralf, God of Fury {2}{R}{R}: "Trample\nWhenever a creature or
//!   planeswalker an opponent controls is dealt excess noncombat damage, Toralf
//!   deals damage equal to the excess to any target other than that
//!   permanent." // Toralf's Hammer {1}{R}: "Equipped creature has \"{1}{R},
//!   {T}, Unattach Toralf's Hammer: It deals 3 damage to any target. Return
//!   Toralf's Hammer to its owner's hand.\"\nEquipped creature gets +3/+0 as
//!   long as it's legendary.\nEquip {1}{R}"
//! - Treasonous Ogre {3}{R}: "Dethrone (Whenever this creature attacks the
//!   player with the most life or tied for most life, put a +1/+1 counter on
//!   it.)\nPay 3 life: Add {R}."
//! - Grizzly Bears {1}{G} 2/2 (no rules text).
//!
//! CR 709.3 + CR 709.3a: a split card's player chooses the half to cast, and
//! only that half is evaluated to see whether it can be cast.
//! CR 712.11b + CR 712.11c: the same for a modal double-faced card's face.
//! CR 715.3 + CR 715.3a: an adventurer card is cast normally or as an
//! Adventure, and only the chosen characteristics are evaluated.
//! CR 118.9 + CR 118.9a: an alternative cost is paid rather than the mana
//! cost; only one alternative cost can be applied.
//! CR 601.2g + CR 605.3a: mana abilities are activated while paying.

use engine::ai_support::{
    legal_actions, witness_targeted_cast_offer, TargetedCastVerdict,
    TARGETED_CAST_OFFER_MAX_REDUCER_ATTEMPTS,
};
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AdditionalCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, CastingVariantFace, ManaChoice, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn build(scenario: GameScenario, db: &CardDatabase) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
}

fn pool(scenario: &mut GameScenario, mana: &[ManaType]) {
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|m| ManaUnit::new(*m, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn as_foretold(scenario: &mut GameScenario, db: &CardDatabase, time_counters: u32) -> ObjectId {
    let id = scenario.add_real_card(P0, "As Foretold", Zone::Battlefield, db);
    scenario.with_counter(id, CounterType::Time, time_counters);
    id
}

fn cast_action(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn cast_listed(runner: &GameRunner, object_id: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id: id, .. } if *id == object_id),
    )
}

fn act(runner: &mut GameRunner, action: GameAction) -> WaitingFor {
    runner
        .act(action.clone())
        .unwrap_or_else(|e| panic!("{action:?} must be accepted: {e:?}"))
        .waiting_for
}

/// The `ChooseModalFace.back_face` values the prompt offers, sorted.
fn offered_modal_faces(runner: &GameRunner) -> Vec<bool> {
    let mut faces: Vec<bool> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseModalFace { back_face } => Some(back_face),
            _ => None,
        })
        .collect();
    faces.sort();
    faces
}

/// The `ChooseAdventureFace.creature` values the prompt offers, sorted.
fn offered_adventure_faces(runner: &GameRunner) -> Vec<bool> {
    let mut faces: Vec<bool> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseAdventureFace { creature } => Some(creature),
            _ => None,
        })
        .collect();
    faces.sort();
    faces
}

/// Each offered `ChooseCastingVariant { index }` mapped through the prompt's
/// `options[index]`.
fn offered_variants(runner: &GameRunner) -> Vec<(CastingVariant, CastingVariantFace)> {
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a casting-variant prompt: {:?}",
            runner.state().waiting_for
        );
    };
    legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseCastingVariant { index } => {
                Some((options[index].variant, options[index].face))
            }
            _ => None,
        })
        .collect()
}

/// The index of the `(Normal, face)` option on the current variant prompt.
fn variant_index(runner: &GameRunner, face: CastingVariantFace) -> usize {
    let WaitingFor::CastingVariantChoice { options, .. } = &runner.state().waiting_for else {
        panic!(
            "expected a casting-variant prompt: {:?}",
            runner.state().waiting_for
        );
    };
    options
        .iter()
        .position(|option| option.variant == CastingVariant::Normal && option.face == face)
        .unwrap_or_else(|| panic!("no (Normal, {face:?}) option in {options:?}"))
}

/// Submit P0's Auto `CastSpell` for `object_id` and return the next prompt.
fn cast(runner: &mut GameRunner, object_id: ObjectId) -> WaitingFor {
    let action = cast_action(runner, object_id);
    act(runner, action)
}

fn select_targets(runner: &mut GameRunner, targets: Vec<TargetRef>) -> WaitingFor {
    act(runner, GameAction::SelectTargets { targets })
}

/// CR 118.9: the alternative-cost election offers As Foretold's {0} first;
/// accept it.
fn accept_free_alternative(runner: &mut GameRunner) -> WaitingFor {
    let WaitingFor::OptionalCostChoice { cost, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the As Foretold alternative-cost election: {:?}",
            runner.state().waiting_for
        );
    };
    let AdditionalCost::Choice(costs) = cost else {
        panic!("expected AdditionalCost::Choice(alt, printed), got {cost:?}");
    };
    assert_eq!(
        costs[0],
        AbilityCost::Mana {
            cost: ManaCost::zero()
        },
        "the alternative cost is {{0}}"
    );
    act(runner, GameAction::DecideOptionalCost { index: 0 })
}

/// CR 601.2g + CR 605.3a: activate Treasonous Ogre's "Pay 3 life: Add {R}"
/// `activations` times while paying (answering a colour prompt with red), then
/// pass to pay the total cost.
fn pay_with_ogre(runner: &mut GameRunner, ogre: ObjectId, activations: usize) {
    for _ in 0..activations {
        act(
            runner,
            GameAction::ActivateAbility {
                source_id: ogre,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        for _ in 0..4 {
            match runner.state().waiting_for.clone() {
                WaitingFor::PayCost { choices, .. } => {
                    act(
                        runner,
                        GameAction::SelectCards {
                            cards: vec![choices[0]],
                        },
                    );
                }
                WaitingFor::ChooseManaColor { .. } => {
                    act(
                        runner,
                        GameAction::ChooseManaColor {
                            choice: ManaChoice::SingleColor(ManaType::Red),
                            count: 1,
                        },
                    );
                }
                _ => break,
            }
        }
    }
    act(runner, GameAction::PassPriority);
}

fn stack_top_name(runner: &GameRunner) -> String {
    let entry = runner
        .state()
        .stack
        .last()
        .expect("CR 601.2i: a spell became cast");
    runner.state().objects[&entry.id].name.clone()
}

fn stack_variant(runner: &GameRunner, object_id: ObjectId) -> Option<CastingVariant> {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == object_id)
        .and_then(|entry| match entry.kind {
            StackEntryKind::Spell {
                casting_variant, ..
            } => Some(casting_variant),
            _ => None,
        })
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast is complete: {:?}",
        runner.state().waiting_for
    );
}

/// A forged `CastSpell` is refused and leaves the card in hand, unelected.
fn assert_forged_cast_refused(runner: &mut GameRunner, object_id: ObjectId, name: &str) {
    let forged = cast_action(runner, object_id);
    assert!(
        runner.act(forged).is_err(),
        "CR 709.3a / CR 712.11c: with no castable face the election must not open"
    );
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "{:?}",
        state.waiting_for
    );
    let object = &state.objects[&object_id];
    assert_eq!(object.zone, Zone::Hand);
    assert_eq!(object.name, name);
    assert!(!object.cast_face_committed);
}

// ---------------------------------------------------------------------------
// U1: the face election opens only when some face is castable
// ---------------------------------------------------------------------------

/// A1: no creature anywhere, so neither half of Dead // Gone has a target
/// (CR 601.2c). Control: one P1 creature lists the cast and opens the
/// election.
#[test]
fn split_card_with_no_castable_half_refuses_the_election() {
    let Some(db) = load_db() else {
        return;
    };
    let mana = [
        ManaType::Red,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
    ];
    let mut sc = scenario();
    let dead = sc.add_real_card(P0, "Dead", Zone::Hand, db);
    pool(&mut sc, &mana);
    let mut runner = build(sc, db);
    assert!(!cast_listed(&runner, dead));
    assert_forged_cast_refused(&mut runner, dead, "Dead");

    let mut sc = scenario();
    let dead = sc.add_real_card(P0, "Dead", Zone::Hand, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    pool(&mut sc, &mana);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, dead), "reach: a half has a target");
    let waiting = cast(&mut runner, dead);
    assert!(
        matches!(waiting, WaitingFor::ModalFaceChoice { .. }),
        "{waiting:?}"
    );
}

/// A3: Esika // The Prismatic Bridge with no mana. Control: {G}{G}{G} lists the
/// cast and opens the election.
#[test]
fn modal_dfc_with_no_castable_face_refuses_the_election() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let esika = sc.add_real_card(P0, "Esika, God of the Tree", Zone::Hand, db);
    let mut runner = build(sc, db);
    assert!(!cast_listed(&runner, esika));
    assert_forged_cast_refused(&mut runner, esika, "Esika, God of the Tree");

    let mut sc = scenario();
    let esika = sc.add_real_card(P0, "Esika, God of the Tree", Zone::Hand, db);
    pool(
        &mut sc,
        &[ManaType::Green, ManaType::Green, ManaType::Green],
    );
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, esika), "reach: Esika is castable");
    let waiting = cast(&mut runner, esika);
    assert!(
        matches!(waiting, WaitingFor::ModalFaceChoice { .. }),
        "{waiting:?}"
    );
}

/// A5: both halves castable — both offered, and the back half casts.
#[test]
fn split_card_with_both_halves_castable_offers_both_and_casts_the_back_half() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let dead = sc.add_real_card(P0, "Dead", Zone::Hand, db);
    let bear = sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    pool(&mut sc, &[ManaType::Red, ManaType::Red, ManaType::Red]);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, dead));
    let waiting = cast(&mut runner, dead);
    assert!(
        matches!(waiting, WaitingFor::ModalFaceChoice { .. }),
        "{waiting:?}"
    );
    assert_eq!(offered_modal_faces(&runner), vec![false, true]);
    let waiting = act(&mut runner, GameAction::ChooseModalFace { back_face: true });
    let WaitingFor::TargetSelection { .. } = waiting else {
        panic!("expected target selection: {waiting:?}");
    };
    select_targets(&mut runner, vec![TargetRef::Object(bear)]);
    assert_eq!(stack_top_name(&runner), "Gone");
    assert_priority(&runner);
    assert!(runner.state().players[0].mana_pool.is_empty());
}

/// A7: outside the library the election keeps a face castable only through
/// repeated activations of one mana-ability permanent. Toralf {2}{R}{R} is
/// paid by the Island and three Treasonous Ogre activations (CR 605.3a), which
/// the per-face castability test does not credit (#1234).
///
/// The cast is announced with `CastPaymentMode::Manual`. Under Auto, the
/// payment router's manual-feasibility probe credits the same one activation
/// per permanent, so the reducer itself refuses the Auto cast of Toralf
/// ("Cannot pay mana cost") whatever the election offers — #1234 again, and
/// outside #10306. Manual opens the mana-payment step (CR 601.2g), so only the
/// election's face filter decides whether Toralf is offered.
#[test]
fn hand_election_keeps_a_face_payable_through_repeated_mana_ability_activations() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let toralf = sc.add_real_card(P0, "Toralf, God of Fury", Zone::Hand, db);
    let ogre = sc.add_real_card(P0, "Treasonous Ogre", Zone::Battlefield, db);
    let island = sc.add_basic_land(P0, ManaColor::Blue);
    let mut runner = build(sc, db);
    assert_eq!(runner.state().players[0].life, 20);
    assert!(cast_listed(&runner, toralf));
    let card_id = runner.state().objects[&toralf].card_id;
    let waiting = act(
        &mut runner,
        GameAction::CastSpell {
            object_id: toralf,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    let WaitingFor::ModalFaceChoice { .. } = waiting else {
        panic!("expected the face election: {waiting:?}");
    };
    assert_eq!(offered_modal_faces(&runner), vec![false, true]);
    let waiting = act(
        &mut runner,
        GameAction::ChooseModalFace { back_face: false },
    );
    let WaitingFor::ManaPayment { .. } = waiting else {
        panic!("expected the mana-payment step: {waiting:?}");
    };
    pay_with_ogre(&mut runner, ogre, 3);
    assert_eq!(stack_top_name(&runner), "Toralf, God of Fury");
    assert_priority(&runner);
    let state = runner.state();
    assert_eq!(state.players[0].life, 11, "three Ogre activations");
    assert!(state.objects[&island].tapped, "the Island paid one generic");
}

// ---------------------------------------------------------------------------
// U2: an alternative cost still to be offered is a pre-target axis
// ---------------------------------------------------------------------------

/// B1 — the reported game: As Foretold (X = 2) casts Coward for {0}.
#[test]
fn as_foretold_free_cast_of_the_castable_half_completes() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let foretold = as_foretold(&mut sc, db, 2);
    let coward = sc.add_real_card(P0, "Coward", Zone::Hand, db);
    let bear = sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, coward));
    let waiting = cast(&mut runner, coward);
    let WaitingFor::ModalFaceChoice { .. } = waiting else {
        panic!("expected the face election: {waiting:?}");
    };
    assert_eq!(
        offered_modal_faces(&runner),
        vec![false],
        "Coward (MV 2) is castable for {{0}}; Killer (MV 4) is not"
    );
    let waiting = act(
        &mut runner,
        GameAction::ChooseModalFace { back_face: false },
    );
    let WaitingFor::TargetSelection { .. } = waiting else {
        panic!("expected target selection: {waiting:?}");
    };
    select_targets(&mut runner, vec![TargetRef::Object(bear)]);
    accept_free_alternative(&mut runner);
    assert_eq!(stack_top_name(&runner), "Coward");
    assert_priority(&runner);
    let state = runner.state();
    assert!(state.alt_cost_grant_permissions_used.contains(&foretold));
    assert!(state.players[0].mana_pool.is_empty());
}

/// B2: Dead // Gone with X = 3. CR 709.4b: the card's combined mana value is
/// 4, but the gate reads the elected half's (CR 709.3a; As Foretold ruling):
/// both halves are offered, and Gone (MV 3) casts for {0}.
#[test]
fn as_foretold_reads_the_elected_half_mana_value() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let foretold = as_foretold(&mut sc, db, 3);
    let dead = sc.add_real_card(P0, "Dead", Zone::Hand, db);
    let bear = sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, dead));
    let waiting = cast(&mut runner, dead);
    let WaitingFor::ModalFaceChoice { .. } = waiting else {
        panic!("expected the face election: {waiting:?}");
    };
    assert_eq!(offered_modal_faces(&runner), vec![false, true]);
    let waiting = act(&mut runner, GameAction::ChooseModalFace { back_face: true });
    let WaitingFor::TargetSelection { .. } = waiting else {
        panic!("expected target selection: {waiting:?}");
    };
    select_targets(&mut runner, vec![TargetRef::Object(bear)]);
    accept_free_alternative(&mut runner);
    assert_eq!(stack_top_name(&runner), "Gone");
    assert_priority(&runner);
    let state = runner.state();
    assert!(state.alt_cost_grant_permissions_used.contains(&foretold));
    assert!(state.players[0].mana_pool.is_empty());
}

/// B3: As Foretold's once-per-turn slot is spent, so no face is castable: the
/// cast is not listed and a forged one is refused.
#[test]
fn as_foretold_spent_slot_lists_nothing_and_refuses_the_forged_cast() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let foretold = as_foretold(&mut sc, db, 2);
    let coward = sc.add_real_card(P0, "Coward", Zone::Hand, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = build(sc, db);
    runner
        .state_mut()
        .alt_cost_grant_permissions_used
        .insert(foretold);
    assert!(!cast_listed(&runner, coward));
    assert_forged_cast_refused(&mut runner, coward, "Coward");
}

/// B4: the Adventure sibling — Stomp (MV 2) casts for {0}; Bonecrusher Giant
/// (MV 3) is not offered. Casting as an Adventure is not an alternative cost,
/// so As Foretold can apply to it.
#[test]
fn as_foretold_free_cast_of_an_adventure_completes() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let foretold = as_foretold(&mut sc, db, 2);
    let giant = sc.add_real_card(P0, "Bonecrusher Giant", Zone::Hand, db);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, giant));
    let waiting = cast(&mut runner, giant);
    let WaitingFor::CastOffer {
        kind: CastOfferKind::Adventure { .. },
        ..
    } = waiting
    else {
        panic!("expected the Adventure offer: {waiting:?}");
    };
    assert_eq!(offered_adventure_faces(&runner), vec![false]);
    act(
        &mut runner,
        GameAction::ChooseAdventureFace { creature: false },
    );
    select_targets(&mut runner, vec![TargetRef::Player(P1)]);
    accept_free_alternative(&mut runner);
    assert_eq!(
        stack_variant(&runner, giant),
        Some(CastingVariant::Adventure)
    );
    assert!(runner
        .state()
        .alt_cost_grant_permissions_used
        .contains(&foretold));
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[1].life, 18);
}

/// B6: the casting-variant election under As Foretold (X = 3). Turn (MV 3) and
/// Burn (MV 2) are offered; fused (MV 5) is not. Burn casts for {0}.
#[test]
fn as_foretold_free_cast_through_the_casting_variant_election_completes() {
    let Some(db) = load_db() else {
        return;
    };
    let mut sc = scenario();
    let foretold = as_foretold(&mut sc, db, 3);
    let turn = sc.add_real_card(P0, "Turn", Zone::Hand, db);
    sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = build(sc, db);
    assert!(cast_listed(&runner, turn));
    let waiting = cast(&mut runner, turn);
    let WaitingFor::CastingVariantChoice { options, .. } = &waiting else {
        panic!("expected the casting-variant election: {waiting:?}");
    };
    assert!(
        options
            .iter()
            .all(|option| option.variant != CastingVariant::Fuse),
        "fused MV 5 is over X = 3 and no mana is available: {options:?}"
    );
    let offered = offered_variants(&runner);
    assert_eq!(offered.len(), 2, "{offered:?}");
    assert!(offered.contains(&(CastingVariant::Normal, CastingVariantFace::Left)));
    assert!(offered.contains(&(CastingVariant::Normal, CastingVariantFace::Right)));
    let burn = variant_index(&runner, CastingVariantFace::Right);
    act(
        &mut runner,
        GameAction::ChooseCastingVariant { index: burn },
    );
    select_targets(&mut runner, vec![TargetRef::Player(P1)]);
    accept_free_alternative(&mut runner);
    assert_eq!(stack_top_name(&runner), "Burn");
    assert_priority(&runner);
    let state = runner.state();
    assert!(state.players[0].mana_pool.is_empty());
    assert!(state.alt_cost_grant_permissions_used.contains(&foretold));
}

// ---------------------------------------------------------------------------
// U3: the completion witness covers face and variant elections
// ---------------------------------------------------------------------------

struct OgreBoard {
    runner: GameRunner,
    card: ObjectId,
    ogre: ObjectId,
    island: ObjectId,
    bear: ObjectId,
}

/// P0 at 20 life with Treasonous Ogre, `islands` Islands and `card` in hand;
/// P1 has Grizzly Bears.
fn ogre_board(db: &CardDatabase, card: &str, islands: usize) -> OgreBoard {
    let mut sc = scenario();
    let card = sc.add_real_card(P0, card, Zone::Hand, db);
    let ogre = sc.add_real_card(P0, "Treasonous Ogre", Zone::Battlefield, db);
    let island = sc.add_basic_land(P0, ManaColor::Blue);
    for _ in 1..islands {
        sc.add_basic_land(P0, ManaColor::Blue);
    }
    let bear = sc.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let runner = build(sc, db);
    assert_eq!(runner.state().players[0].life, 20);
    OgreBoard {
        runner,
        card,
        ogre,
        island,
        bear,
    }
}

/// B5: Coward payable with the Island and one Ogre activation.
#[test]
fn modal_face_election_offers_a_face_payable_through_an_unactivated_mana_ability() {
    let Some(db) = load_db() else {
        return;
    };
    let mut b = ogre_board(db, "Coward", 1);
    assert!(cast_listed(&b.runner, b.card));
    let waiting = cast(&mut b.runner, b.card);
    let WaitingFor::ModalFaceChoice { .. } = waiting else {
        panic!("expected the face election: {waiting:?}");
    };
    assert!(
        offered_modal_faces(&b.runner).contains(&false),
        "CR 601.2g + CR 605.3a: Island + Ogre {{R}} pays Coward {{1}}{{R}}"
    );
    act(
        &mut b.runner,
        GameAction::ChooseModalFace { back_face: false },
    );
    let waiting = select_targets(&mut b.runner, vec![TargetRef::Object(b.bear)]);
    let WaitingFor::ManaPayment { .. } = waiting else {
        panic!("expected the mana-payment step: {waiting:?}");
    };
    pay_with_ogre(&mut b.runner, b.ogre, 1);
    assert_eq!(stack_top_name(&b.runner), "Coward");
    assert_priority(&b.runner);
    let state = b.runner.state();
    assert_eq!(state.players[0].life, 17);
    assert!(state.objects[&b.island].tapped);
}

/// B5b: Stomp payable with the Island and one Ogre activation.
#[test]
fn adventure_election_offers_a_face_payable_through_an_unactivated_mana_ability() {
    let Some(db) = load_db() else {
        return;
    };
    let mut b = ogre_board(db, "Bonecrusher Giant", 1);
    let waiting = cast(&mut b.runner, b.card);
    let WaitingFor::CastOffer {
        kind: CastOfferKind::Adventure { .. },
        ..
    } = waiting
    else {
        panic!("expected the Adventure offer: {waiting:?}");
    };
    assert!(
        offered_adventure_faces(&b.runner).contains(&false),
        "Island + Ogre {{R}} pays Stomp {{1}}{{R}}"
    );
    act(
        &mut b.runner,
        GameAction::ChooseAdventureFace { creature: false },
    );
    let waiting = select_targets(&mut b.runner, vec![TargetRef::Player(P1)]);
    let WaitingFor::ManaPayment { .. } = waiting else {
        panic!("expected the mana-payment step: {waiting:?}");
    };
    pay_with_ogre(&mut b.runner, b.ogre, 1);
    assert_eq!(
        stack_variant(&b.runner, b.card),
        Some(CastingVariant::Adventure)
    );
    assert_eq!(b.runner.state().players[0].life, 17);
}

/// B5c: Burn payable with an Island and one Ogre activation, chosen through
/// the casting-variant election.
#[test]
fn casting_variant_election_offers_a_half_payable_through_an_unactivated_mana_ability() {
    let Some(db) = load_db() else {
        return;
    };
    let mut b = ogre_board(db, "Turn", 2);
    assert!(cast_listed(&b.runner, b.card));
    let waiting = cast(&mut b.runner, b.card);
    let WaitingFor::CastingVariantChoice { .. } = waiting else {
        panic!("expected the casting-variant election: {waiting:?}");
    };
    let offered = offered_variants(&b.runner);
    assert!(
        offered.contains(&(CastingVariant::Normal, CastingVariantFace::Right)),
        "Burn: {offered:?}"
    );
    assert!(
        offered.contains(&(CastingVariant::Normal, CastingVariantFace::Left)),
        "Turn: {offered:?}"
    );
    let burn = variant_index(&b.runner, CastingVariantFace::Right);
    act(
        &mut b.runner,
        GameAction::ChooseCastingVariant { index: burn },
    );
    let waiting = select_targets(&mut b.runner, vec![TargetRef::Player(P1)]);
    let WaitingFor::ManaPayment { .. } = waiting else {
        panic!("expected the mana-payment step: {waiting:?}");
    };
    pay_with_ogre(&mut b.runner, b.ogre, 1);
    assert_eq!(stack_top_name(&b.runner), "Burn");
    assert_eq!(b.runner.state().players[0].life, 17);
}

/// B5d: the witness reads the announced spell from the prompt being answered.
#[test]
fn witness_reads_the_announced_spell_from_the_answered_prompt() {
    let Some(db) = load_db() else {
        return;
    };
    let mut b = ogre_board(db, "Coward", 1);
    let waiting = cast(&mut b.runner, b.card);
    let WaitingFor::ModalFaceChoice { .. } = waiting else {
        panic!("expected the face election: {waiting:?}");
    };
    let witness = |action: GameAction| {
        witness_targeted_cast_offer(
            b.runner.state(),
            P0,
            P0,
            &action,
            TARGETED_CAST_OFFER_MAX_REDUCER_ATTEMPTS,
        )
        .verdict
    };
    assert_eq!(
        witness(GameAction::ChooseModalFace { back_face: false }),
        TargetedCastVerdict::Completed
    );
    // Sanity only: this action kind does not answer a face election.
    assert_eq!(
        witness(GameAction::ChooseAdventureFace { creature: false }),
        TargetedCastVerdict::Indeterminate
    );
}

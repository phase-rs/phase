//! Runtime regression for PR #11519 — Titan of Littjara must draw a card for
//! each other creature its controller controls that shares a creature type
//! with it, on both the enters and attacks legs.
//!
//! https://github.com/phase-rs/phase/pull/11519
//!
//! Oracle (verbatim, MTGJSON 5.3.0+20261124):
//!   "As this creature enters, choose a creature type.
//!    This creature is the chosen type in addition to its other types.
//!    Whenever this creature enters or attacks, you may draw a card for each
//!    other creature you control that shares a creature type with it. If you
//!    do, discard a card."
//!
//! Root cause: the trigger body's shares-"it" bound to `ParentTarget`, but the
//! ability declares no target, so `parent_target_shared_quality_values`
//! resolved to nothing and the count was always zero. The fix binds a
//! self-trigger shares-"it" with no declared target to `TriggeringSource`
//! (the firing incarnation, read live else via its exit LKI, CR 608.2h).
//! Every accept-path count below flips to zero when the fix is reverted.
//!
//! The file also covers the per-attacker fan-out of the attack leg of
//! `EntersOrAttacks` (maintainer finding F1, CR 508.3a + CR 603.2c): one
//! declaration naming several attackers fires once per admitted attacker,
//! each firing narrowed to that attacker, so Titan's shares-"it" binds Titan
//! when another creature attacks beside it, and a non-self subject fires once
//! per qualifying attacker. The non-self class member is Kindred Discovery
//! (verbatim, MTGJSON 5.3.0+20261124):
//!   "As this enchantment enters, choose a creature type.
//!    Whenever a creature you control of the chosen type enters or attacks,
//!    draw a card."

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count]
}

fn hand_size(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].hand.len()
}

fn library_len(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].library.len()
}

/// `GameScenario` leaves the creature-type vocabulary empty; seed the types
/// this board needs (choice list + changeling expansion + share checks).
fn seed_creature_types(runner: &mut GameRunner) {
    for name in ["Elf", "Illusion", "Bear", "Druid", "Shapeshifter", "Goblin"] {
        if !runner
            .state()
            .all_creature_types
            .iter()
            .any(|known| known == name)
        {
            runner.state_mut().all_creature_types.push(name.to_string());
        }
    }
    engine::game::layers::mark_layers_full(runner.state_mut());
    engine::game::layers::flush_layers(runner.state_mut());
}

/// Cast a permanent with an as-enters creature-type choice (Titan of
/// Littjara, Kindred Discovery) from hand and answer that choice, leaving any
/// ETB trigger to resolve. Panics unless the real `NamedChoice` prompt
/// surfaces.
fn cast_and_choose_type(runner: &mut GameRunner, card: ObjectId, choice: &str) {
    let outcome = runner.cast(card).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::NamedChoice { .. }),
        "the card must reach its real as-enters choice, got {:?}",
        outcome.final_waiting_for()
    );
    let WaitingFor::NamedChoice { options, .. } = runner.state().waiting_for.clone() else {
        panic!("the card must present a NamedChoice");
    };
    assert!(
        options.iter().any(|option| option == choice),
        "the creature-type choice must offer {choice}, got {options:?}"
    );
    runner
        .act(GameAction::ChooseOption {
            choice: choice.to_string(),
        })
        .expect("answering the as-enters choice must succeed");
}

/// Answer `OrderTriggers` and pass priority until the engine stops at
/// `Priority` with a non-empty stack (the attack triggers waiting to
/// resolve), failing loudly on any other pause.
fn drive_to_priority_with_stack(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the triggers on the stack");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            other => panic!("unexpected waiting state before the stacked triggers: {other:?}"),
        }
    }
    panic!("no trigger ever reached the stack");
}

/// Pass priority until the engine surfaces an `OptionalEffectChoice` (Titan's
/// trigger prompt), failing loudly on any other pause.
fn drive_to_optional_effect(runner: &mut GameRunner) {
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the trigger prompt");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            other => panic!("unexpected waiting state before OptionalEffectChoice: {other:?}"),
        }
    }
    panic!("trigger never reached OptionalEffectChoice");
}

/// Pass priority until the stack is empty and the engine is back at `Priority`.
fn drive_to_completion(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner.advance_until_stack_empty();
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            panic!(
                "unexpected waiting state while completing: {:?} (stack len {})",
                runner.state().waiting_for,
                runner.state().stack.len()
            );
        }
    }
    panic!("resolution did not complete");
}

/// Answer the if-you-do `DiscardChoice` (prompt asserted unconditionally by
/// every accept-path test) by discarding the first legal card.
fn answer_discard(runner: &mut GameRunner) {
    let WaitingFor::DiscardChoice { cards, count, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "the if-you-do discard must prompt after accepting, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(count, 1, "Titan discards exactly one card");
    runner
        .act(GameAction::SelectCards {
            cards: cards.iter().take(count).copied().collect(),
        })
        .expect("discarding must succeed");
}

/// V1 (enters leg) + V3 (overlap counts creatures, not types) + V4 (accept
/// discards): Titan choosing Elf with two Elf Druids, a changeling (shares
/// both Illusion and Elf, must count once), and a non-matching Bear draws
/// exactly 3, then discards 1. One Elf shares as a token.
#[test]
fn titan_of_littjara_enters_draws_for_each_other_sharing_creature() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    let token_mystic = scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    let changeling = scenario.add_real_card(P0, "Changeling Outcast", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_library_top(
        P0,
        &[
            "Draw 1", "Draw 2", "Draw 3", "Draw 4", "Draw 5", "Draw 6", "Draw 7", "Draw 8",
        ],
    );
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);
    // Token-matcher hostile: a token shares its types like any permanent.
    runner
        .state_mut()
        .objects
        .get_mut(&token_mystic)
        .unwrap()
        .is_token = true;

    cast_and_choose_type(&mut runner, titan, "Elf");
    assert_eq!(
        runner.state().objects[&titan].chosen_creature_type(),
        Some("Elf"),
        "the as-enters choice must persist on Titan"
    );
    // Changeling premise: the Outcast must carry the seeded types (Elf and
    // Illusion both shared with Titan, so a per-type count would exceed 1).
    assert!(
        runner.state().objects[&changeling]
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Elf"),
        "Changeling Outcast must have every creature type via the seeded vocabulary"
    );

    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the draw must succeed");
    // The draw count itself proves the chosen type applied: the Mystics share
    // only Elf with Titan, so a missing AddChosenSubtype would draw 0.
    assert_eq!(
        hand_size(&runner),
        hand_before + 3,
        "two Elves + the changeling (once) must draw 3"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 3,
        "the 3 draws must come from the library"
    );
    answer_discard(&mut runner);
    drive_to_completion(&mut runner);
    assert_eq!(
        hand_size(&runner),
        hand_before + 2,
        "draw 3 then discard 1 nets +2 cards"
    );
}

/// V1 zero-match + V4 accept-with-zero: with no other Elf, accepting still
/// prompts (draw 0) and the if-you-do discard still fires (the outcome gate
/// reads the accept decision, not the cards drawn).
#[test]
fn titan_of_littjara_enters_draws_zero_with_no_sharing_creature() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    // Fodder: the zero-draw accept still discards, and the starting hand
    // holds only Titan itself.
    scenario.with_cards_in_hand(P0, &["Fodder 1", "Fodder 2"]);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the draw must succeed");
    assert_eq!(
        hand_size(&runner),
        hand_before,
        "no other Elf means zero draws"
    );
    assert_eq!(
        library_len(&runner),
        library_before,
        "zero draws must not touch the library"
    );
    answer_discard(&mut runner);
    drive_to_completion(&mut runner);
    assert_eq!(
        hand_size(&runner),
        hand_before - 1,
        "draw 0 then discard 1 nets -1 card"
    );
}

/// V4 decline: with matchers on board (so the trigger could draw), declining
/// draws nothing and prompts no discard.
#[test]
fn titan_of_littjara_declined_trigger_draws_and_discards_nothing() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the draw must succeed");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::DiscardChoice { .. }),
        "declining must not prompt a discard, got {:?}",
        runner.state().waiting_for
    );
    drive_to_completion(&mut runner);
    assert_eq!(hand_size(&runner), hand_before, "decline draws nothing");
    assert_eq!(
        library_len(&runner),
        library_before,
        "decline touches nothing"
    );
}

/// V2 (attacks leg): the ETB trigger is declined first, then Titan attacks and
/// its attacks trigger counts identically (1 Elf matcher draws 1, discards 1).
#[test]
fn titan_of_littjara_attacks_draws_for_sharing_creatures() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    // Fodder: without it the 1-card post-draw hand makes the if-you-do
    // discard forced (the engine auto-discards with no prompt when the hand
    // holds no more cards than the discard count), hiding the draw count.
    scenario.with_cards_in_hand(P0, &["Fodder 1", "Fodder 2"]);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the ETB leg must succeed");
    drive_to_completion(&mut runner);

    // The attacks leg needs no turn to pass: clear sickness directly, the
    // established integration-test shorthand.
    runner
        .state_mut()
        .objects
        .get_mut(&titan)
        .unwrap()
        .summoning_sick = false;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(titan, AttackTarget::Player(P1))])
        .expect("declaring Titan as an attacker must succeed");

    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the attacks draw must succeed");
    assert_eq!(
        hand_size(&runner),
        hand_before + 1,
        "the one Elf must draw 1 on attack"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 1,
        "the attacks draw must come from the library"
    );
    answer_discard(&mut runner);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the attacks trigger must finish resolving"
    );
    assert_eq!(
        hand_size(&runner),
        hand_before,
        "draw 1 then discard 1 nets +0 cards"
    );
    // Combat proceeds normally past the resolved trigger. With no possible
    // blockers the engine skips the DeclareBlockers prompt, so assert on the
    // phase itself rather than the prompt.
    for _ in 0..8 {
        if runner.state().phase == Phase::DeclareBlockers {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward declare blockers");
    }
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
}

/// Let Titan's ETB trigger reach the stack without resolving it, so the
/// caller can cast a response spell. Panics if the trigger resolves first.
fn trigger_to_stack(runner: &mut GameRunner, titan: ObjectId) {
    for _ in 0..16 {
        if runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == titan)
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the trigger on the stack");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                panic!("the trigger resolved before the response could be cast");
            }
            other => panic!("unexpected waiting state before the response: {other:?}"),
        }
    }
    panic!("the trigger never reached the stack");
}

/// Cast a targeted instant in response to the trigger on the stack and
/// resolve the spell while leaving the trigger unanswered. Answers
/// `TargetSelection`, `ManaPayment`, `OrderTriggers`, and (Cloudshift's blink
/// return) `NamedChoice` with `blink_choice`.
fn cast_response_spell(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: ObjectId,
    blink_choice: Option<&str>,
) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the response spell is castable");
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(target)],
                    })
                    .expect("targeting Titan must succeed");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("automatic mana payment");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            WaitingFor::NamedChoice { options, .. } => {
                let choice =
                    blink_choice.expect("unexpected NamedChoice (only a blink return asks)");
                assert!(
                    options.iter().any(|option| option == choice),
                    "blink return must offer {choice}, got {options:?}"
                );
                runner
                    .act(GameAction::ChooseOption {
                        choice: choice.to_string(),
                    })
                    .expect("answering the blink return choice must succeed");
            }
            WaitingFor::Priority { .. } => {
                if !runner
                    .state()
                    .stack
                    .iter()
                    .any(|entry| entry.source_id == spell)
                {
                    return;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve the response");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                assert!(
                    !runner
                        .state()
                        .stack
                        .iter()
                        .any(|entry| entry.source_id == spell),
                    "the response spell must resolve before the trigger prompts"
                );
                return;
            }
            other => panic!("unexpected waiting state casting the response: {other:?}"),
        }
    }
    panic!("the response spell never resolved");
}

/// V8 (removal in response): Titan is murdered with its trigger on the stack,
/// yet the trigger still counts via the exit LKI (chosen Elf included).
#[test]
fn titan_of_littjara_removed_in_response_counts_via_lki() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [
            mana(ManaType::Colorless, 7),
            mana(ManaType::Blue, 2),
            mana(ManaType::Black, 2),
        ]
        .concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    trigger_to_stack(&mut runner, titan);
    cast_response_spell(&mut runner, murder, titan, None);
    assert_eq!(
        runner.state().objects[&titan].zone,
        Zone::Graveyard,
        "Murder must kill Titan in response (reach-guard)"
    );

    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the draw must succeed");
    assert_eq!(
        hand_size(&runner),
        hand_before + 2,
        "the dead Titan's exit LKI (Elf) must still count 2 Elves"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 2,
        "the LKI draws must come from the library"
    );
    answer_discard(&mut runner);
    drive_to_completion(&mut runner);
    assert_eq!(
        hand_size(&runner),
        hand_before + 1,
        "draw 2 then discard 1 nets +1 card"
    );
}

/// V8 (flicker in response, CR 400.7): Titan is cloudshifted with its trigger
/// on the stack; the new incarnation chooses Goblin (no Goblin matchers), yet
/// the original trigger still counts the FIRING incarnation's Elves — never
/// the live new incarnation's types.
#[test]
fn titan_of_littjara_flickered_in_response_counts_firing_incarnation_types() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [
            mana(ManaType::Colorless, 6),
            mana(ManaType::Blue, 2),
            mana(ManaType::White, 1),
        ]
        .concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    trigger_to_stack(&mut runner, titan);
    cast_response_spell(&mut runner, cloudshift, titan, Some("Goblin"));
    // Reach-guard: the blink completed and the NEW incarnation chose Goblin.
    let (&blinked_titan, _) = runner
        .state()
        .objects
        .iter()
        .find(|(_, object)| object.zone == Zone::Battlefield && object.name == "Titan of Littjara")
        .expect("the blinked Titan must be on the battlefield");
    assert_eq!(
        runner.state().objects[&blinked_titan].chosen_creature_type(),
        Some("Goblin"),
        "the new incarnation must choose Goblin (no Goblin matchers exist)"
    );

    // The new incarnation's own ETB trigger resolves first (LIFO): decline it.
    drive_to_optional_effect(&mut runner);
    let library_before_decline = library_len(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the new incarnation's trigger must succeed");
    assert_eq!(
        library_len(&runner),
        library_before_decline,
        "the declined blink trigger draws nothing"
    );

    // The original trigger resolves against the firing incarnation's LKI.
    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the original draw must succeed");
    assert_eq!(
        hand_size(&runner),
        hand_before + 3,
        "the firing incarnation's LKI {{Illusion, Elf}} must count 2 Elves plus the new Titan via shared Illusion (CR 400.7: not the live Goblin incarnation; CR 608.2h)"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 3,
        "the LKI draws must come from the library"
    );
    answer_discard(&mut runner);
    drive_to_completion(&mut runner);
    assert_eq!(
        hand_size(&runner),
        hand_before + 2,
        "draw 3 then discard 1 nets +2 cards"
    );
}

/// F1 (attack leg with a second attacker, CR 508.3a + CR 603.2c): Titan and
/// an Elvish Mystic attack together. Titan's self-trigger fires once, narrowed
/// to Titan, so its shares-"it" binds Titan and counts the attacking Mystic
/// (shares Elf): accept draws 1, then the if-you-do discard completes.
#[test]
fn titan_of_littjara_attacks_with_another_creature_draws_for_sharing_attacker() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario.add_real_card(P0, "Titan of Littjara", Zone::Hand, db);
    let mystic = scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    // Fodder keeps the if-you-do discard a real prompt (see the solo attack test).
    scenario.with_cards_in_hand(P0, &["Fodder 1", "Fodder 2"]);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, titan, "Elf");
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("declining the ETB leg must succeed");
    drive_to_completion(&mut runner);

    for attacker in [titan, mystic] {
        runner
            .state_mut()
            .objects
            .get_mut(&attacker)
            .unwrap()
            .summoning_sick = false;
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (titan, AttackTarget::Player(P1)),
            (mystic, AttackTarget::Player(P1)),
        ])
        .expect("declaring Titan and the Mystic as attackers must succeed");
    let attackers: Vec<ObjectId> = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must be active after declaring attackers")
        .attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .collect();
    assert!(
        attackers.contains(&titan) && attackers.contains(&mystic),
        "both Titan and the Mystic must be attacking (reach-guard), got {attackers:?}"
    );

    drive_to_priority_with_stack(&mut runner);
    // Self-only cardinality: the Mystic attacking does not fire Titan's
    // self-trigger a second time.
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == titan)
            .count(),
        1,
        "Titan's self-trigger must fire exactly once for one declaration"
    );

    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_optional_effect(&mut runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the attacks draw must succeed");
    assert_eq!(
        hand_size(&runner),
        hand_before + 1,
        "the attacking Mystic shares Elf with Titan, so the trigger draws 1"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 1,
        "the attacks draw must come from the library"
    );
    answer_discard(&mut runner);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the attacks trigger must finish resolving"
    );
    assert_eq!(
        hand_size(&runner),
        hand_before,
        "draw 1 then discard 1 nets +0 cards"
    );
}

/// F1 non-self class member (CR 508.3a + CR 603.2c): Kindred Discovery naming
/// Elf, with two Elvish Mystics and a Grizzly Bears attacking in one
/// declaration, fires once per attacking Elf (the Bear is filtered per
/// attacker) and draws 2.
#[test]
fn kindred_discovery_attack_fires_once_per_attacker_of_chosen_type() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kindred = scenario.add_real_card(P0, "Kindred Discovery", Zone::Hand, db);
    let mystic_a = scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    let mystic_b = scenario.add_real_card(P0, "Elvish Mystic", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_library_top(P0, &["Draw 1", "Draw 2", "Draw 3", "Draw 4"]);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 3), mana(ManaType::Blue, 2)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_and_choose_type(&mut runner, kindred, "Elf");
    drive_to_completion(&mut runner);
    assert_eq!(
        runner.state().objects[&kindred].zone,
        Zone::Battlefield,
        "Kindred Discovery must resolve onto the battlefield (reach-guard)"
    );
    assert_eq!(
        runner.state().objects[&kindred].chosen_creature_type(),
        Some("Elf"),
        "the as-enters choice must persist on Kindred Discovery"
    );

    let attackers = [mystic_a, mystic_b, bears];
    for attacker in attackers {
        runner
            .state_mut()
            .objects
            .get_mut(&attacker)
            .unwrap()
            .summoning_sick = false;
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(
            &attackers
                .iter()
                .map(|&attacker| (attacker, AttackTarget::Player(P1)))
                .collect::<Vec<_>>(),
        )
        .expect("declaring all three attackers must succeed");
    let declared: Vec<ObjectId> = runner
        .state()
        .combat
        .as_ref()
        .expect("combat must be active after declaring attackers")
        .attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .collect();
    assert!(
        attackers.iter().all(|attacker| declared.contains(attacker)),
        "all three creatures must be attacking (reach-guard), got {declared:?}"
    );

    let hand_before = hand_size(&runner);
    let library_before = library_len(&runner);
    drive_to_priority_with_stack(&mut runner);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == kindred)
            .count(),
        2,
        "Kindred Discovery must fire once per attacking Elf, never for the Bear"
    );
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "both attack triggers must finish resolving"
    );
    assert_eq!(
        hand_size(&runner),
        hand_before + 2,
        "two attacking Elves draw 2"
    );
    assert_eq!(
        library_len(&runner),
        library_before - 2,
        "the 2 draws must come from the library"
    );
}

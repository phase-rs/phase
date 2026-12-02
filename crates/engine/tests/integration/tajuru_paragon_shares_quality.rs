//! Runtime regression for PR #11519 — Tajuru Paragon (kicked) must find a
//! library card sharing a creature type with it.
//!
//! https://github.com/phase-rs/phase/pull/11519
//!
//! Oracle (verbatim, MTGJSON 5.3.0+20261124):
//!   "Tajuru Paragon is also a Cleric, Rogue, Warrior, and Wizard.
//!    Kicker {3}
//!    When this creature enters, if it was kicked, reveal the top six cards of
//!    your library. You may put a card that shares a creature type with it
//!    from among them into your hand. Put the rest on the bottom of your
//!    library in a random order."
//!
//! Same root cause as Titan of Littjara (same PR): the self-ETB shares-"it"
//! bound to `ParentTarget` with no declared target, so the search filter
//! matched nothing and the kicked search always whiffed. The kicked-find
//! test below fails (empty selectable set) when the fix is reverted.

use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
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
/// this board needs (Tajuru's own types plus every staged card's).
fn seed_creature_types(runner: &mut GameRunner) {
    for name in [
        "Elf", "Cleric", "Rogue", "Warrior", "Wizard", "Druid", "Bear", "Bird", "Ogre", "Merfolk",
        "Zombie",
    ] {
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

/// Cast Tajuru Paragon from hand, answering the kicker choice, and resolve
/// the spell itself. Returns once Tajuru is on the battlefield; the trigger
/// (if kicked) is left to the caller.
fn cast_tajuru(runner: &mut GameRunner, tajuru: ObjectId, kicked: bool) {
    let card_id = runner.state().objects[&tajuru].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: tajuru,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Tajuru Paragon is castable");
    // The kicker is offered only when payable (CR 601.2h): the unkicked
    // setup funds exactly the base cost, so no prompt appears there and the
    // cast proceeds directly. A kicked cast must see the prompt.
    match runner.state().waiting_for.clone() {
        WaitingFor::OptionalCostChoice { .. } => {
            runner
                .act(GameAction::DecideOptionalCost {
                    index: if kicked { 0 } else { 1 },
                })
                .expect("deciding the kicker must succeed");
        }
        other => assert!(
            !kicked,
            "kicked Tajuru requires the kicker prompt, got {other:?}"
        ),
    }
    for _ in 0..32 {
        if runner
            .state()
            .objects
            .get(&tajuru)
            .map(|object| object.zone)
            == Some(Zone::Battlefield)
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve Tajuru");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("automatic mana payment");
            }
            other => panic!("unexpected waiting state resolving Tajuru: {other:?}"),
        }
    }
    panic!("Tajuru never reached the battlefield");
}

/// Pass priority until the engine surfaces the reveal `DigChoice`, failing
/// loudly on any other pause.
fn drive_to_dig_choice(runner: &mut GameRunner) {
    for _ in 0..48 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice { .. } => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the reveal choice");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            other => panic!("unexpected waiting state before DigChoice: {other:?}"),
        }
    }
    panic!("trigger never reached the reveal DigChoice");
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

/// V10 kicked find: the Elvish Mystic (Elf) among the top six shares a
/// creature type with Tajuru (Elf, plus Cleric/Rogue/Warrior/Wizard) and must
/// be selectable; the five non-matching cards must not be. Pre-fix the
/// selectable set was empty (the `ParentTarget` reference resolved to
/// nothing), so the `selectable.contains(&mystic)` assertion is the revert
/// discriminator.
#[test]
fn tajuru_paragon_kicked_finds_card_sharing_creature_type() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tajuru = scenario.add_real_card(P0, "Tajuru Paragon", Zone::Hand, db);
    // Rig the top six (add order is top-first onto the empty library) with
    // one Elf matcher buried among five non-matching real cards, plus a
    // seventh card that marks the top once the six leave.
    let mystic = scenario.add_real_card(P0, "Elvish Mystic", Zone::Library, db);
    let filler_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let filler_crow = scenario.add_real_card(P0, "Storm Crow", Zone::Library, db);
    let filler_ogre = scenario.add_real_card(P0, "Gray Ogre", Zone::Library, db);
    let filler_merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Library, db);
    let filler_zombies = scenario.add_real_card(P0, "Scathe Zombies", Zone::Library, db);
    let seventh = scenario.add_real_card(P0, "Island", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Green, 1)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);
    // Reach-guard: the rig sits exactly on top in order (Bear shares nothing
    // with Elf/Cleric/Rogue/Warrior/Wizard, nor do Bird/Ogre/Merfolk/Zombie).
    let library = &runner.state().players[P0.0 as usize].library;
    assert_eq!(library.len(), 7, "the library must hold exactly the rig");
    assert_eq!(
        library.iter().copied().collect::<Vec<_>>(),
        vec![
            mystic,
            filler_bears,
            filler_crow,
            filler_ogre,
            filler_merfolk,
            filler_zombies,
            seventh,
        ],
        "the rig must sit on top in order"
    );

    cast_tajuru(&mut runner, tajuru, true);
    assert_eq!(
        runner.state().objects[&tajuru].zone,
        Zone::Battlefield,
        "kicked Tajuru must resolve (reach-guard)"
    );
    drive_to_dig_choice(&mut runner);

    let (cards, selectable) = match runner.state().waiting_for.clone() {
        WaitingFor::DigChoice {
            cards,
            selectable_cards,
            ..
        } => (cards, selectable_cards),
        other => panic!("expected the reveal DigChoice, got {other:?}"),
    };
    assert_eq!(cards.len(), 6, "Tajuru reveals the top six cards");
    assert!(
        cards.contains(&mystic),
        "the Mystic must be among the six revealed cards; got {cards:?}"
    );
    assert!(
        selectable.contains(&mystic),
        "the Elf shares a creature type with Tajuru, so it MUST be selectable; selectable = {selectable:?}"
    );
    for filler in [
        filler_bears,
        filler_crow,
        filler_ogre,
        filler_merfolk,
        filler_zombies,
    ] {
        assert!(
            !selectable.contains(&filler),
            "non-sharing filler {filler:?} must not be selectable"
        );
    }

    runner
        .act(GameAction::SelectCards {
            cards: vec![mystic],
        })
        .expect("taking the shared-type Mystic must succeed");
    drive_to_completion(&mut runner);

    assert!(
        runner.state().players[P0.0 as usize].hand.contains(&mystic),
        "the revealed Mystic must be put into hand"
    );
    let library = &runner.state().players[P0.0 as usize].library;
    assert_eq!(
        library[0], seventh,
        "the seventh card must be on top after the six leave"
    );
    for filler in [
        filler_bears,
        filler_crow,
        filler_ogre,
        filler_merfolk,
        filler_zombies,
    ] {
        assert!(
            library.contains(&filler),
            "the rest must go to the bottom of the library"
        );
    }
    assert_eq!(library_len(&runner), 6, "take 1 of 7 leaves 6 in library");
}

/// V10 unkicked: the intervening-if fails, so no reveal happens — the top six
/// stay on top and the hand is unchanged.
#[test]
fn tajuru_paragon_unkicked_does_not_search() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tajuru = scenario.add_real_card(P0, "Tajuru Paragon", Zone::Hand, db);
    let mystic = scenario.add_real_card(P0, "Elvish Mystic", Zone::Library, db);
    let filler_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let filler_crow = scenario.add_real_card(P0, "Storm Crow", Zone::Library, db);
    let filler_ogre = scenario.add_real_card(P0, "Gray Ogre", Zone::Library, db);
    let filler_merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Library, db);
    let filler_zombies = scenario.add_real_card(P0, "Scathe Zombies", Zone::Library, db);
    let seventh = scenario.add_real_card(P0, "Island", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 1), mana(ManaType::Green, 1)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_tajuru(&mut runner, tajuru, false);
    assert_eq!(
        runner.state().objects[&tajuru].zone,
        Zone::Battlefield,
        "unkicked Tajuru must still resolve (reach-guard)"
    );
    let hand_before = hand_size(&runner);
    drive_to_completion(&mut runner);

    // The trigger never fired: all seven staged cards stay put, nothing enters
    // the hand. (If it had fired, the six would have moved to hand/bottom.)
    let library = &runner.state().players[P0.0 as usize].library;
    assert_eq!(
        library.iter().copied().collect::<Vec<_>>(),
        vec![
            mystic,
            filler_bears,
            filler_crow,
            filler_ogre,
            filler_merfolk,
            filler_zombies,
            seventh,
        ],
        "unkicked: the library must be untouched"
    );
    assert_eq!(
        hand_size(&runner),
        hand_before,
        "unkicked: nothing enters the hand"
    );
}

/// V10 kicked whiff: with no sharing card in the top six, the reveal still
/// prompts a `DigChoice` with an empty selectable set (the only legal
/// selection is empty); answering it empty sends all six to the bottom and
/// the hand is unchanged.
#[test]
fn tajuru_paragon_kicked_whiffs_with_no_sharing_card() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tajuru = scenario.add_real_card(P0, "Tajuru Paragon", Zone::Hand, db);
    let filler_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let filler_crow = scenario.add_real_card(P0, "Storm Crow", Zone::Library, db);
    let filler_ogre = scenario.add_real_card(P0, "Gray Ogre", Zone::Library, db);
    let filler_merfolk =
        scenario.add_real_card(P0, "Merfolk of the Pearl Trident", Zone::Library, db);
    let filler_zombies = scenario.add_real_card(P0, "Scathe Zombies", Zone::Library, db);
    let filler_bears_2 = scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let seventh = scenario.add_real_card(P0, "Island", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [mana(ManaType::Colorless, 4), mana(ManaType::Green, 1)].concat(),
    );

    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    seed_creature_types(&mut runner);

    cast_tajuru(&mut runner, tajuru, true);
    let hand_before = hand_size(&runner);
    // The trigger fires (kicked) but finds nothing: the reveal still prompts
    // a `DigChoice`, with an empty selectable set. Answer it empty.
    let mut saw_dig_choice = false;
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.advance_until_stack_empty();
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("ordering triggers must succeed");
            }
            WaitingFor::DigChoice {
                cards,
                selectable_cards,
                ..
            } => {
                assert_eq!(cards.len(), 6, "kicked Tajuru reveals the top six cards");
                assert!(
                    selectable_cards.is_empty(),
                    "no sharing card means an empty selectable set, got {selectable_cards:?}"
                );
                saw_dig_choice = true;
                runner
                    .act(GameAction::SelectCards { cards: vec![] })
                    .expect("answering the whiffed reveal with an empty selection must succeed");
            }
            other => panic!("unexpected waiting state resolving the whiff: {other:?}"),
        }
    }
    assert!(
        saw_dig_choice,
        "the kicked trigger must fire and reveal its six cards (firing proof)"
    );
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the whiffed trigger must complete"
    );

    // Firing proof by movement: the six left the top for the bottom (in a
    // random order — assert membership, not order), the seventh is on top.
    let library = &runner.state().players[P0.0 as usize].library;
    assert_eq!(
        library_len(&runner),
        7,
        "all seven cards stay in the library"
    );
    assert_eq!(library[0], seventh, "the seventh card must be on top");
    for filler in [
        filler_bears,
        filler_crow,
        filler_ogre,
        filler_merfolk,
        filler_zombies,
        filler_bears_2,
    ] {
        assert!(
            library.contains(&filler),
            "whiffed filler {filler:?} must be on the bottom"
        );
    }
    assert_eq!(
        hand_size(&runner),
        hand_before,
        "whiffed: nothing enters the hand"
    );
}

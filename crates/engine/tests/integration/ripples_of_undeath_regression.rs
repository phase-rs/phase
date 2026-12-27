//! Regression: GitHub issue #322 — Ripples of Undeath ("At the beginning of
//! your first main phase, mill three cards. Then you may pay {1} and 3 life.
//! If you do, put a card from among those cards into your hand.").
//!
//! User report (Discord, 2026-05-10): the trigger never fires when the
//! controller's precombat main phase begins. CR 505.1a establishes "first
//! main phase" as a synonym for "precombat main phase" — the parser already
//! emits `phase: PreCombatMain` with `OnlyDuringYourTurn`, so the matcher
//! must drive the trigger onto the stack as `auto_advance` enters
//! `Phase::PreCombatMain` (CR 603.6 / CR 603.2b).
//!
//! These tests drive Ripples of Undeath, and the reveal-path mandatory pick
//! (Tracker's Instincts), through the production entry points, from database
//! records or live-parsed Oracle text.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    AbilityResolutionKey, CastPaymentMode, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

/// Stack the controller's library so the Mill effect has cards to move.
fn seed_library(runner: &mut GameRunner, count: usize) {
    let state = runner.state_mut();
    for i in 0..count {
        let card_id = CardId(state.next_object_id);
        let id = engine::game::zones::create_object(
            state,
            card_id,
            P0,
            format!("Library Card {i}"),
            Zone::Library,
        );
        let _ = id;
    }
}

fn add_mana(runner: &mut GameRunner, mana: &[ManaType]) {
    let dummy = engine::types::identifiers::ObjectId(0);
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .unwrap()
        .mana_pool;
    for m in mana {
        pool.add(ManaUnit::new(*m, dummy, false, vec![]));
    }
}

/// CR 505.1a + CR 603.6 + CR 603.2b: When P0 controls Ripples of Undeath and
/// `auto_advance` enters their precombat main phase, the trigger must fire
/// and land the `Mill 3` ability on the stack before P0 receives priority.
#[test]
fn ripples_of_undeath_triggers_at_precombat_main_phase() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let _ripples = scenario.add_real_card(P0, "Ripples of Undeath", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Pre-existing battlefield permanent — already past the previous turn.
    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    // Seed both libraries: P0 needs cards to mill + draw step, P1 just to be alive.
    seed_library(&mut runner, 5);

    // Drive auto_advance from Untap → Upkeep → Draw → PreCombatMain. The
    // PreCombatMain arm calls `process_phase_triggers`, which must land
    // Ripples's Mill ability on the stack.
    // CR 117.1c: priority opens during Upkeep + Draw — the helper drains
    // them after `auto_advance` to land in PreCombatMain.
    let waiting = runner.auto_advance_to_main_phase();

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(
        matches!(waiting, WaitingFor::Priority { player } if player == P0),
        "Expected Priority for P0 after PreCombatMain trigger queued, got {:?}",
        waiting
    );

    // The Mill 3 ability must be on the stack as a TriggeredAbility.
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Ripples trigger must place exactly one ability on the stack at PreCombatMain"
    );
    assert!(
        matches!(
            runner.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { .. }
        ),
        "Stack entry must be a TriggeredAbility, got {:?}",
        runner.state().stack[0].kind
    );
}

/// CR 603.2 + `OnlyDuringYourTurn` constraint: the trigger must NOT fire
/// during the opponent's precombat main phase. Same setup as the positive
/// test but the active player is P1.
#[test]
fn ripples_of_undeath_does_not_trigger_on_opponents_turn() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let _ripples = scenario.add_real_card(P0, "Ripples of Undeath", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    {
        let state = runner.state_mut();
        for i in 0..5usize {
            let card_id = CardId(state.next_object_id);
            engine::game::zones::create_object(
                state,
                card_id,
                P1,
                format!("Library Card {i}"),
                Zone::Library,
            );
        }
    }

    // CR 117.1c: drain Upkeep + Draw priority via the helper to reach Main.
    let _waiting = runner.auto_advance_to_main_phase();

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(
        runner.state().stack.is_empty(),
        "Ripples trigger must NOT fire on opponent's precombat main \
         (OnlyDuringYourTurn constraint); stack={:?}",
        runner.state().stack
    );
}

/// CR 603.2 + CR 603.6: Casting Ripples of Undeath, advancing through end-of-turn,
/// then advancing into the controller's next precombat main phase must fire
/// the trigger. This mirrors the user-reported gameplay flow: resolve the
/// enchantment onto the battlefield and observe that the next "your first
/// main phase" beat queues the Mill 3 onto the stack.
#[test]
fn ripples_of_undeath_triggers_after_being_cast_and_next_turn() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ripples_id = scenario.add_real_card(P0, "Ripples of Undeath", Zone::Hand, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    add_mana(&mut runner, &[ManaType::Black, ManaType::Colorless]);
    seed_library(&mut runner, 10);
    // Seed P1's library so they don't deck out before reaching P0's next turn.
    {
        let state = runner.state_mut();
        for i in 0..10usize {
            let card_id = CardId(state.next_object_id);
            engine::game::zones::create_object(
                state,
                card_id,
                P1,
                format!("P1 Library Card {i}"),
                Zone::Library,
            );
        }
    }

    let card_id = runner.state().objects[&ripples_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: ripples_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Ripples cast should be accepted");

    runner.advance_until_stack_empty();

    // Ripples is now on the battlefield. Confirm before advancing turns.
    assert_eq!(
        runner.state().objects[&ripples_id].zone,
        Zone::Battlefield,
        "Ripples must resolve onto the battlefield before the next-turn flow"
    );

    // Pass priority through the rest of P0's turn and through P1's turn back
    // to P0's NEXT precombat main phase (must be a strictly later turn than the
    // one on which Ripples was cast; same-turn precombat-main is excluded).
    let cast_turn = runner.state().turn_number;
    let mut guard = 0;
    while !(runner.state().phase == Phase::PreCombatMain
        && runner.state().active_player == P0
        && runner.state().turn_number > cast_turn)
    {
        guard += 1;
        if guard > 200 {
            panic!(
                "Failed to reach P0's next precombat main; phase={:?} \
                 active={:?} turn={} waiting={:?}",
                runner.state().phase,
                runner.state().active_player,
                runner.state().turn_number,
                runner.waiting_for_kind(),
            );
        }
        let waiting = runner.state().waiting_for.clone();
        match waiting {
            WaitingFor::Priority { .. } => {
                let _ = runner.act(GameAction::PassPriority);
            }
            WaitingFor::DeclareAttackers { .. } => {
                let _ = runner.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                });
            }
            WaitingFor::DeclareBlockers { .. } => {
                let _ = runner.act(GameAction::DeclareBlockers {
                    assignments: vec![],
                });
            }
            WaitingFor::DiscardToHandSize {
                count, ref cards, ..
            } => {
                let chosen: Vec<_> = cards.iter().take(count).copied().collect();
                let _ = runner.act(GameAction::SelectCards { cards: chosen });
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                let _ = runner.act(GameAction::DecideOptionalEffect { accept: false });
            }
            ref other => {
                panic!("Unexpected waiting_for during phase advance: {:?}", other);
            }
        }
    }

    // CR 505.1a + CR 603.6 + CR 603.2b: At P0's next precombat main, the
    // Ripples trigger must be on the stack as a TriggeredAbility.
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    let ripples_obj = &runner.state().objects[&ripples_id];
    assert!(
        !runner.state().stack.is_empty(),
        "Ripples trigger must fire at P0's next precombat main phase; \
         stack={:?} ripples_zone={:?} ripples_trigger_defs={} \
         ripples_etb_turn={:?} turn_number={}",
        runner.state().stack,
        ripples_obj.zone,
        ripples_obj.trigger_definitions.len(),
        ripples_obj.entered_battlefield_turn,
        runner.state().turn_number,
    );
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|e| matches!(e.kind, StackEntryKind::TriggeredAbility { .. })),
        "Stack must contain a TriggeredAbility from Ripples; \
         stack kinds={:?}",
        runner
            .state()
            .stack
            .iter()
            .map(|e| &e.kind)
            .collect::<Vec<_>>()
    );
}

/// CR 701.13a + CR 608.2c: Resolving the Ripples trigger must mill exactly
/// three cards from the controller's library into their graveyard. After the
/// trigger resolves, the optional pay+life sub-ability prompts the controller
/// (modeled as `WaitingFor::OptionalEffectChoice`).
#[test]
fn ripples_of_undeath_resolves_mill_three_cards() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let _ripples = scenario.add_real_card(P0, "Ripples of Undeath", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    seed_library(&mut runner, 5);

    // CR 117.1c: drain Upkeep + Draw priority via the helper to reach Main.
    let _waiting = runner.auto_advance_to_main_phase();

    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Ripples trigger must be on the stack"
    );

    // Snapshot AFTER the draw step has consumed 1 card but BEFORE the trigger
    // resolves — this isolates the Mill 3 delta from any other library reads.
    let library_size_before = runner.state().players[0].library.len();
    let graveyard_size_before = runner.state().players[0].graveyard.len();

    // Resolve the trigger: P0 then P1 pass priority. The Mill 3 effect fires,
    // moving 3 cards from P0's library to graveyard. The optional sub-ability
    // ("Then you may pay {1} and 3 life") prompts next via OptionalEffectChoice.
    let _ = runner.act(GameAction::PassPriority);
    let _ = runner.act(GameAction::PassPriority);

    // CR 701.13a: Mill 3 — exactly three cards moved from library top to
    // graveyard.
    let library_size_after = runner.state().players[0].library.len();
    let graveyard_size_after = runner.state().players[0].graveyard.len();
    assert_eq!(
        library_size_before - library_size_after,
        3,
        "Mill must remove exactly 3 cards from library; \
         before={library_size_before} after={library_size_after}"
    );
    assert_eq!(
        graveyard_size_after - graveyard_size_before,
        3,
        "Mill must add exactly 3 cards to graveyard; \
         before={graveyard_size_before} after={graveyard_size_after}"
    );
}

/// CR 608.2c + CR 700.2: After milling 3 cards, declining the optional
/// "pay {1} and 3 life" must leave the milled cards in the graveyard and
/// NOT move any of them to hand. This is the baseline for the "those cards"
/// tracked-set follow-up — no payment, no hand move.
#[test]
fn ripples_of_undeath_decline_optional_keeps_milled_cards_in_graveyard() {
    let Some(db) = load_db() else {
        return;
    };

    let mut scenario = GameScenario::new();
    let _ripples = scenario.add_real_card(P0, "Ripples of Undeath", Zone::Battlefield, db);
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    seed_library(&mut runner, 5);

    // CR 117.1c: drain Upkeep + Draw priority via the helper to reach Main.
    let _waiting = runner.auto_advance_to_main_phase();

    // Resolve the trigger — Mill 3 fires.
    let _ = runner.act(GameAction::PassPriority);
    let _ = runner.act(GameAction::PassPriority);

    // Decline the optional pay+life prompt.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "the payable offer must prompt P0, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline optional should succeed");
    assert_eq!(runner.life(P0), 20, "declining pays no life");
    assert!(
        !runner.state().objects[&swamp].tapped,
        "declining pays no mana"
    );

    // After declining, all 3 milled cards must remain in the graveyard.
    // (The 1 drawn card from the draw step is in hand and is NOT part of the
    // milled set, so we do not assert hand emptiness.)
    assert_eq!(
        runner.state().players[0].graveyard.len(),
        3,
        "3 milled cards must remain in graveyard when payment declined"
    );
}

/// A Swamp-funded Ripples board whose trigger has milled three cards and whose
/// controller has accepted the "pay {1} and 3 life" offer.
struct PaidRipples {
    runner: GameRunner,
    ripples: ObjectId,
    swamp: ObjectId,
    milled: Vec<ObjectId>,
    /// A graveyard card that was there before the mill, so not among "those cards".
    bystander: ObjectId,
}

const RIPPLES_OF_UNDEATH: &str = "At the beginning of your first main phase, mill three cards. Then you may pay {1} and 3 life. If you do, put a card from among those cards into your hand.";

/// Ripples is parsed from its Oracle text here, not loaded from the fixture, so the paid
/// rider's pick count comes from the live parser.
fn accept_ripples_payment() -> PaidRipples {
    let mut scenario = GameScenario::new();
    let ripples = scenario
        .add_enchantment_from_oracle(P0, "Ripples of Undeath", RIPPLES_OF_UNDEATH)
        .id();
    let swamp = scenario.add_basic_land(P0, ManaColor::Black);
    let mut runner = scenario.build();

    runner.state_mut().turn_number = 2;
    runner.state_mut().phase = Phase::Untap;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };

    seed_library(&mut runner, 6);
    let bystander = {
        let state = runner.state_mut();
        let card_id = CardId(state.next_object_id);
        engine::game::zones::create_object(
            state,
            card_id,
            P0,
            "Graveyard Bystander".to_string(),
            Zone::Graveyard,
        )
    };

    let _ = runner.auto_advance_to_main_phase();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Ripples trigger is on the stack"
    );
    let graveyard_before = runner.state().players[0].graveyard.clone();
    let _ = runner.act(GameAction::PassPriority);
    let _ = runner.act(GameAction::PassPriority);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "the payable offer must prompt P0, got {:?}",
        runner.state().waiting_for
    );
    let milled: Vec<ObjectId> = runner.state().players[0]
        .graveyard
        .iter()
        .copied()
        .filter(|id| !graveyard_before.contains(id))
        .collect();
    assert_eq!(milled.len(), 3, "the trigger milled three cards");

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accepting the offer should succeed");
    PaidRipples {
        runner,
        ripples,
        swamp,
        milled,
        bystander,
    }
}

/// CR 118.12 + CR 701.17c: once {1} and 3 life are paid, Ripples can find the cards
/// it milled in their public destination. In this fixture, that zone is the graveyard.
#[test]
fn ripples_of_undeath_paid_cost_puts_a_milled_card_into_hand() {
    let PaidRipples {
        mut runner,
        ripples,
        swamp,
        milled,
        bystander,
    } = accept_ripples_payment();

    assert_eq!(runner.life(P0), 17, "3 life was paid");
    assert!(runner.state().objects[&swamp].tapped, "{{1}} was paid");
    let WaitingFor::EffectZoneChoice {
        player,
        destination,
        cards,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the paid rider must offer the milled cards, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0);
    assert_eq!(destination, Some(Zone::Hand));
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = milled.clone();
    expected.sort();
    assert_eq!(offered, expected, "the offer is exactly the milled cards");
    assert!(!cards.contains(&bystander));

    runner
        .act(GameAction::SelectCards {
            cards: vec![milled[1]],
        })
        .expect("picking a milled card should succeed");
    assert_eq!(runner.state().objects[&milled[1]].zone, Zone::Hand);
    for id in [milled[0], milled[2], bystander] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Graveyard);
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner
            .state()
            .ability_resolutions_this_turn
            .get(&AbilityResolutionKey::Indexed {
                source: ripples,
                ability_index: 0,
            })
            .copied(),
        Some(1),
        "the staged payment continues the resolution instead of counting a second one"
    );
}

/// CR 608.2c + CR 609.3 + CR 118.12: "put a card" has no "may", so once paid
/// the controller must take one of the milled cards.
#[test]
fn ripples_of_undeath_paid_cost_must_take_a_milled_card() {
    let PaidRipples {
        mut runner, milled, ..
    } = accept_ripples_payment();

    let prompt = runner.state().waiting_for.clone();
    let WaitingFor::EffectZoneChoice {
        ref cards,
        count,
        up_to,
        ..
    } = prompt
    else {
        panic!("the paid rider must offer the milled cards, got {prompt:?}");
    };
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = milled.clone();
    expected.sort();
    assert_eq!(offered, expected, "the offer is exactly the milled cards");

    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![] })
            .is_err(),
        "an empty pick is refused"
    );
    assert_eq!(runner.state().waiting_for, prompt);
    assert_eq!(count, 1);
    assert!(!up_to, "the pick is mandatory");
    for id in &milled {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }

    runner
        .act(GameAction::SelectCards {
            cards: vec![milled[0]],
        })
        .expect("picking a milled card should succeed");
    assert_eq!(runner.state().objects[&milled[0]].zone, Zone::Hand);
}

const TRACKERS_INSTINCTS: &str = "Reveal the top four cards of your library. Put a creature card from among them into your hand and the rest into your graveyard.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

/// Tracker's Instincts resolved from hand down to its `DigChoice`. The library holds a
/// creature below the top four, so it must never be offered.
struct TrackersReveal {
    runner: GameRunner,
    spell: ObjectId,
    revealed: Vec<ObjectId>,
    creatures: Vec<ObjectId>,
    below: ObjectId,
}

fn cast_trackers_instincts(with_creatures: bool) -> TrackersReveal {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ],
    );
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Tracker's Instincts", false, TRACKERS_INSTINCTS)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 1,
        })
        .id();
    let below = scenario
        .add_creature_to_library_top(P0, "Buried Creature", 1, 1)
        .id();
    let mut revealed = vec![scenario.add_card_to_library_top(P0, "Library Padding 0")];
    let mut creatures = Vec::new();
    if with_creatures {
        creatures.push(
            scenario
                .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
                .id(),
        );
        revealed.push(scenario.add_card_to_library_top(P0, "Library Padding 1"));
        creatures.push(
            scenario
                .add_creature_to_library_top(P0, "Llanowar Elves", 1, 1)
                .id(),
        );
        revealed.extend(creatures.iter().copied());
    } else {
        for i in 1..4 {
            revealed.push(scenario.add_card_to_library_top(P0, &format!("Library Padding {i}")));
        }
    }
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();
    let WaitingFor::DigChoice {
        player,
        cards,
        selectable_cards,
        kept_destination,
        rest_destination,
        ..
    } = outcome.final_waiting_for().clone()
    else {
        panic!(
            "Tracker's Instincts must ask which revealed card to keep, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(player, P0);
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = revealed.clone();
    expected.sort();
    assert_eq!(offered, expected, "exactly the top four cards are revealed");
    let mut selectable = selectable_cards.clone();
    selectable.sort();
    let mut expected_selectable = creatures.clone();
    expected_selectable.sort();
    assert_eq!(
        selectable, expected_selectable,
        "only creature cards can be kept"
    );
    assert_eq!(kept_destination, Some(Zone::Hand));
    assert_eq!(rest_destination, Some(Zone::Graveyard));

    TrackersReveal {
        runner,
        spell,
        revealed,
        creatures,
        below,
    }
}

fn assert_resolved(runner: &GameRunner, spell: ObjectId, below: ObjectId) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&below].zone, Zone::Library);
}

/// CR 608.2c + CR 609.3: "put a creature card" has no "may", so a revealed creature must be
/// taken; the other revealed cards go to the graveyard.
#[test]
fn trackers_instincts_must_take_a_revealed_creature() {
    let TrackersReveal {
        mut runner,
        spell,
        revealed,
        creatures,
        below,
    } = cast_trackers_instincts(true);
    let prompt = runner.state().waiting_for.clone();

    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![] })
            .is_err(),
        "an empty keep is refused while a revealed creature is eligible"
    );
    assert_eq!(runner.state().waiting_for, prompt);
    assert!(
        matches!(
            prompt,
            WaitingFor::DigChoice {
                keep_count: 1,
                up_to: false,
                ..
            }
        ),
        "the keep is exactly one creature"
    );

    let kept = creatures[0];
    runner
        .act(GameAction::SelectCards { cards: vec![kept] })
        .expect("keeping a revealed creature should succeed");
    assert_eq!(runner.state().objects[&kept].zone, Zone::Hand);
    for id in revealed.iter().filter(|id| **id != kept) {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    assert_resolved(&runner, spell, below);
}

/// CR 609.3: with no creature among the revealed cards, nothing is kept and all four go to the
/// graveyard.
#[test]
fn trackers_instincts_keeps_nothing_when_no_creature_is_revealed() {
    let TrackersReveal {
        mut runner,
        spell,
        revealed,
        below,
        ..
    } = cast_trackers_instincts(false);

    // The caster's client confirms an exact pick only once `keep_count` cards are selected.
    let client_view = engine::game::visibility::filter_state_for_viewer(runner.state(), P0);
    assert!(
        matches!(
            client_view.waiting_for,
            WaitingFor::DigChoice {
                keep_count: 0,
                up_to: false,
                ..
            }
        ),
        "the prompt must be confirmable with nothing selected, got {:?}",
        client_view.waiting_for
    );

    runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("an empty keep is the only answer when no creature is revealed");
    for id in &revealed {
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    assert!(runner.state().players[0].hand.is_empty());
    assert_resolved(&runner, spell, below);
}

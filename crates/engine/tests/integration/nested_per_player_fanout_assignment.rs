//! A per-player target fanout announced under a preceding instruction.
//!
//! Tasha, the Witch Queen (verbatim): "Whenever you cast a spell you don't own,
//! create a 3/3 black Demon creature token.\n[+1]: Draw a card. For each
//! opponent, exile up to one target instant or sorcery card from that player's
//! graveyard and put a page counter on it.\n[−3]: You may cast a spell from
//! among cards in exile with page counters on them without paying its mana
//! cost.\nTasha, the Witch Queen can be your commander."
//!
//! Mega Flare (verbatim, loaded from the card fixture): "Kicker {3}{R}{R}\nIf
//! this spell was kicked, create a 6/6 red Dragon creature token with
//! flying.\nFor each opponent, choose up to one target creature that player
//! controls. Mega Flare deals damage equal to the greatest power among
//! creatures you control to each of the chosen creatures."
//!
//! CR 601.2c + CR 115.1: each seat's object target is announced as the spell or
//! ability is put on the stack, even when another instruction precedes the
//! fanout. CR 115.10a: the seat itself is not a target; the engine announces it,
//! so the first prompt the controller sees is the seat's object choice, and no
//! player becomes a target.
//!
//! Boundary: both cards stay `supported: false` under their confirmed misparses
//! (Tasha, the Witch Queen `dropped_qualifier`; Mega Flare `wrong_player`).
//! These rows pin only the per-seat announcement, which this change fixes, and
//! Tasha's draw, exile and loyalty, which are separate parsed steps. No page
//! counter and no damage is asserted.
//!
//! Tasha is built from its verbatim Oracle text: the card fixture has no
//! record for it. Every other card is printed and has no rules text that
//! matters here: the instants Lightning Bolt, Shock and Opt in graveyards, an
//! Island to draw, and the vanilla creatures Rumbling Baloth, Hill Giant and
//! Grizzly Bears.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const TASHA: &str = "Whenever you cast a spell you don't own, create a 3/3 black Demon creature token.\n[+1]: Draw a card. For each opponent, exile up to one target instant or sorcery card from that player's graveyard and put a page counter on it.\n[−3]: You may cast a spell from among cards in exile with page counters on them without paying its mana cost.\nTasha, the Witch Queen can be your commander.";

/// One target prompt: its offered targets and the answers already recorded.
struct Prompt {
    offered: Vec<TargetRef>,
    selected_slots: Vec<Option<TargetRef>>,
}

/// What the controller was asked while announcing, and every event emitted.
struct Announcement {
    prompts: Vec<Prompt>,
    events: Vec<GameEvent>,
    /// How many optional additional costs (CR 702.33a kicker) were offered and declined.
    optional_costs_declined: usize,
}

/// Answers every target prompt with the first of `wanted` it offers (or no
/// target), declines an optional additional cost, and stops once priority is
/// open with the announced object on the stack.
fn announce(runner: &mut GameRunner, first: GameAction, wanted: &[ObjectId]) -> Announcement {
    let mut announcement = Announcement {
        prompts: Vec::new(),
        events: runner.act(first).expect("the announcement starts").events,
        optional_costs_declined: 0,
    };
    for _ in 0..16 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { selection, .. } => {
                let offered = selection.current_legal_targets.clone();
                let pick = wanted
                    .iter()
                    .map(|id| TargetRef::Object(*id))
                    .find(|target| offered.contains(target));
                announcement.prompts.push(Prompt {
                    offered,
                    selected_slots: selection.selected_slots.clone(),
                });
                GameAction::ChooseTarget { target: pick }
            }
            // CR 702.33a: the kicker is an optional additional cost; decline it.
            WaitingFor::OptionalCostChoice { .. } => {
                announcement.optional_costs_declined += 1;
                GameAction::DecideOptionalCost { index: 1 }
            }
            WaitingFor::Priority { .. } => {
                assert!(
                    !runner.state().stack.is_empty(),
                    "reach: the announced object is on the stack"
                );
                return announcement;
            }
            other => panic!("unexpected prompt while announcing: {other:?}"),
        };
        let result = runner
            .act(action.clone())
            .unwrap_or_else(|error| panic!("{action:?} rejected: {error:?}"));
        announcement.events.extend(result.events);
    }
    panic!("the announcement never reached the stack");
}

/// Pass priority until the stack is empty; no other prompt may open.
fn resolve(runner: &mut GameRunner) {
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        }
    }
    panic!("the stack did not empty");
}

fn becomes_target_object(events: &[GameEvent], id: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::BecomesTarget { target: TargetRef::Object(target), .. } if *target == id
        )
    })
}

fn becomes_target_player(events: &[GameEvent]) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::BecomesTarget {
                target: TargetRef::Player(_),
                ..
            }
        )
    })
}

struct TashaBoard {
    runner: GameRunner,
    tasha: ObjectId,
    p1_instant: ObjectId,
    p2_instant: Option<ObjectId>,
    my_instant: ObjectId,
}

/// Tasha on P0's battlefield, one instant in each opponent's graveyard and
/// one in P0's own, and a card on top of P0's library.
fn tasha_board(players: u8) -> TashaBoard {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let tasha = scenario
        .add_planeswalker_from_oracle(P0, "Tasha, the Witch Queen", "Tasha", 4, TASHA)
        .id();
    let p1_instant = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .id();
    let p2_instant = (players > 2).then(|| scenario.add_spell_to_graveyard(P2, "Shock", true).id());
    let my_instant = scenario.add_spell_to_graveyard(P0, "Opt", true).id();
    scenario.add_card_to_library_top(P0, "Island");
    TashaBoard {
        runner: scenario.build(),
        tasha,
        p1_instant,
        p2_instant,
        my_instant,
    }
}

fn activate_plus_one(board: &mut TashaBoard, wanted: &[ObjectId]) -> Announcement {
    announce(
        &mut board.runner,
        GameAction::ActivateAbility {
            source_id: board.tasha,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        wanted,
    )
}

/// T1: Tasha's +1 announces P1's seat itself; the controller's first prompt
/// is P1's graveyard instant, and that instant is exiled.
#[test]
fn tasha_plus_one_announces_the_opponent_seat_and_exiles_its_instant() {
    let mut board = tasha_board(2);
    let hand_before = board.runner.state().players[P0.0 as usize].hand.len();
    let wanted = [board.p1_instant, board.my_instant];
    let announced = activate_plus_one(&mut board, &wanted);

    assert_eq!(announced.prompts.len(), 1, "one seat, one object prompt");
    assert_eq!(
        announced.prompts[0].offered,
        vec![TargetRef::Object(board.p1_instant)],
        "P1's graveyard instant only; P0's own instant is not offered"
    );
    assert_eq!(
        announced.prompts[0].selected_slots,
        vec![Some(TargetRef::Player(P1))],
        "the engine announced P1's seat (CR 115.10a)"
    );
    assert!(becomes_target_object(&announced.events, board.p1_instant));
    assert!(
        !becomes_target_player(&announced.events),
        "a seat is not a target (CR 115.10a)"
    );

    resolve(&mut board.runner);
    let state = board.runner.state();
    assert_eq!(state.objects[&board.p1_instant].zone, Zone::Exile);
    assert_eq!(state.objects[&board.my_instant].zone, Zone::Graveyard);
    assert_eq!(state.players[P0.0 as usize].hand.len(), hand_before + 1);
    assert_eq!(
        state.objects[&board.tasha].loyalty(Reader::Outside),
        Some(5)
    );
    assert!(state.stack.is_empty());
}

/// T1 multi-seat: both opponents' seats are announced by the engine, in APNAP
/// order from the controller, and each object prompt offers only that seat's
/// instant. Page counters are observed only (P9).
#[test]
fn tasha_plus_one_announces_every_opponent_seat() {
    let mut board = tasha_board(3);
    let p2_instant = board.p2_instant.expect("P2 holds an instant");
    let wanted = [board.p1_instant, p2_instant];
    let announced = activate_plus_one(&mut board, &wanted);

    let offered: Vec<_> = announced
        .prompts
        .iter()
        .map(|prompt| prompt.offered.clone())
        .collect();
    assert_eq!(
        offered,
        vec![
            vec![TargetRef::Object(board.p1_instant)],
            vec![TargetRef::Object(p2_instant)],
        ]
    );
    let seats: Vec<_> = announced
        .prompts
        .iter()
        .map(|prompt| prompt.selected_slots.last().cloned().flatten())
        .collect();
    assert_eq!(
        seats,
        vec![Some(TargetRef::Player(P1)), Some(TargetRef::Player(P2))],
        "each seat is announced by the engine ahead of its object prompt"
    );
    assert!(!becomes_target_player(&announced.events));

    resolve(&mut board.runner);
    let state = board.runner.state();
    assert_eq!(state.objects[&board.p1_instant].zone, Zone::Exile);
    assert_eq!(state.objects[&p2_instant].zone, Zone::Exile);
}

/// M1: unkicked Mega Flare announces P1's seat itself; the controller's first
/// prompt offers only P1's creatures. Announcement facts only: its damage step
/// stays a confirmed misparse.
#[test]
fn unkicked_mega_flare_announces_the_opponent_seat() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Mega Flare", Zone::Hand, db);
    let mine = scenario.add_creature(P0, "Rumbling Baloth", 4, 4).id();
    let chosen = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let other = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    // Enough mana for the kicker too ({2}{R} + {3}{R}{R}), so the optional cost is
    // actually offered and the test's decline is what makes the spell unkicked.
    for _ in 0..8 {
        runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
    }
    let card_id = runner.state().objects[&spell].card_id;

    let announced = announce(
        &mut runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
        &[chosen],
    );

    // Reach: the kicker prompt was offered and declined, so the unkicked branch is taken.
    assert_eq!(
        announced.optional_costs_declined, 1,
        "reach: Mega Flare's kicker was offered and declined (CR 702.33a)"
    );
    assert_eq!(announced.prompts.len(), 1, "one seat, one object prompt");
    let offered = &announced.prompts[0].offered;
    assert!(
        offered.contains(&TargetRef::Object(chosen)) && offered.contains(&TargetRef::Object(other)),
        "P1's creatures are offered: {offered:?}"
    );
    assert!(
        !offered.contains(&TargetRef::Object(mine)),
        "P0's own creature is never offered"
    );
    assert_eq!(offered.len(), 2, "only P1's creatures: {offered:?}");
    assert_eq!(
        announced.prompts[0].selected_slots,
        vec![Some(TargetRef::Player(P1))],
        "the engine announced P1's seat (CR 115.10a)"
    );
    assert!(becomes_target_object(&announced.events, chosen));
    assert!(
        !becomes_target_player(&announced.events),
        "a seat is not a target (CR 115.10a)"
    );

    resolve(&mut runner);
    assert!(runner.state().stack.is_empty());
    // CR 702.33d: unkicked, so no Dragon token was created.
    assert!(
        !runner
            .state()
            .battlefield
            .iter()
            .any(|id| runner.state().objects[id].name.contains("Dragon")),
        "unkicked, so no Dragon token is created"
    );
}

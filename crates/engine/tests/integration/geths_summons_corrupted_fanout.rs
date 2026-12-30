//! Geth's Summons — per-opponent graveyard fanout over the poisoned opponents.
//!
//! Oracle text (verbatim, loaded from the card fixture): "Return up to one
//! target creature card from your graveyard to the battlefield.\nCorrupted —
//! For each opponent who has three or more poison counters as you cast this
//! spell, put up to one target creature card from that player's graveyard onto
//! the battlefield under your control."
//!
//! CR 115.1a + CR 601.2c: one optional target slot per opponent with three or
//! more poison counters, each restricted to creature cards in that opponent's
//! graveyard, chosen as the spell is cast. CR 601.2c: once the number of
//! targets is determined it doesn't change, even if the information used to
//! determine it does, so poison counters gained or lost after the cast change
//! no seat. CR 608.2b: an illegal target is not affected. CR 110.2: a card put
//! onto the battlefield "under your control" is controlled by the caster, and
//! its owner is unchanged.
//!
//! Every card is printed: Geth's Summons from the fixture; the graveyard cards
//! are the vanilla creatures Grizzly Bears, Runeclaw Bear, Hill Giant and
//! Gray Ogre, and the instant Lightning Bolt.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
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

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    /// Grizzly Bears, in P0's graveyard.
    mine: ObjectId,
    /// Runeclaw Bear, in P0's graveyard.
    my_other: ObjectId,
    /// Hill Giant, in P1's graveyard.
    p1_card: ObjectId,
    /// Lightning Bolt, an instant in P1's graveyard.
    p1_instant: ObjectId,
    /// Gray Ogre, in P2's graveyard.
    p2_card: ObjectId,
}

/// Three players. P0 casts Geth's Summons ({2}{B}{B}) from hand; P0's
/// graveyard holds two creature cards, P1's a creature card and an instant,
/// P2's a creature card.
fn board(p1_poison: u32, p2_poison: u32) -> Board {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Geth's Summons", Zone::Hand, db);
    let mine = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let my_other = scenario
        .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
        .id();
    let p1_card = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let p1_instant = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .id();
    let p2_card = scenario
        .add_creature_to_graveyard(P2, "Gray Ogre", 2, 2)
        .id();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.players[P1.0 as usize].poison_counters = p1_poison;
        state.players[P2.0 as usize].poison_counters = p2_poison;
        for _ in 0..4 {
            state.add_mana_to_pool(
                P0,
                ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            );
        }
    }
    Board {
        runner,
        spell,
        mine,
        my_other,
        p1_card,
        p1_instant,
        p2_card,
    }
}

/// What the caster was asked while announcing targets.
struct Announcement {
    /// The fanout seats the engine announced (CR 115.10a), read at each
    /// object prompt from the binder answer just before it.
    seats: Vec<PlayerId>,
    /// Seat steps the caster was shown (a prompt offering exactly one player).
    published_binders: Vec<PlayerId>,
    /// Each object-target prompt's offered targets, in order.
    object_prompts: Vec<Vec<TargetRef>>,
    /// Every event the announcement emitted.
    events: Vec<GameEvent>,
}

/// Cast the spell, answering any published seat step with its pinned player
/// and each object prompt with the first of `wanted` it offers (or no target).
/// Stops once the spell is on the stack with priority open.
fn cast_choosing(board: &mut Board, wanted: &[ObjectId]) -> Announcement {
    let runner = &mut board.runner;
    let card_id = runner.state().objects[&board.spell].card_id;
    let cast = runner
        .act(GameAction::CastSpell {
            object_id: board.spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Geth's Summons");
    let mut announcement = Announcement {
        seats: Vec::new(),
        published_binders: Vec::new(),
        object_prompts: Vec::new(),
        events: cast.events,
    };
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { selection, .. } => {
                let offered = selection.current_legal_targets.clone();
                let pick = if let [TargetRef::Player(seat)] = offered.as_slice() {
                    announcement.published_binders.push(*seat);
                    Some(TargetRef::Player(*seat))
                } else {
                    if let Some(Some(TargetRef::Player(seat))) = selection.selected_slots.last() {
                        announcement.seats.push(*seat);
                    }
                    announcement.object_prompts.push(offered.clone());
                    wanted
                        .iter()
                        .map(|id| TargetRef::Object(*id))
                        .find(|target| offered.contains(target))
                };
                let chosen = runner
                    .act(GameAction::ChooseTarget {
                        target: pick.clone(),
                    })
                    .unwrap_or_else(|error| {
                        panic!("ChooseTarget {pick:?} from {offered:?} rejected: {error:?}")
                    });
                announcement.events.extend(chosen.events);
            }
            WaitingFor::Priority { .. } => {
                assert!(
                    runner
                        .state()
                        .stack
                        .iter()
                        .any(|entry| entry.id == board.spell),
                    "reach: Geth's Summons is on the stack"
                );
                return announcement;
            }
            other => panic!("unexpected prompt while casting: {other:?}"),
        }
    }
    panic!("the cast never committed to the stack");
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

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_returned_under_p0(runner: &GameRunner, id: ObjectId, owner: PlayerId) {
    let obj = &runner.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield, "{} returned", obj.name);
    assert_eq!(
        obj.controller, P0,
        "{} is under the caster's control",
        obj.name
    );
    assert_eq!(obj.owner, owner, "{} keeps its owner", obj.name);
}

/// G1: one poisoned opponent seats one fanout slot restricted to that
/// opponent's graveyard; the unpoisoned opponent has no seat.
#[test]
fn one_poisoned_opponent_returns_only_that_players_creature() {
    let mut board = board(3, 2);
    let wanted = [board.mine, board.p1_card, board.p2_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert!(
        announced.object_prompts[0].contains(&TargetRef::Object(board.mine)),
        "reach: the first slot offers P0's own creature card"
    );
    assert_eq!(
        announced.seats,
        vec![P1],
        "only the poisoned opponent is seated"
    );
    assert_eq!(
        announced.object_prompts.len(),
        2,
        "your-graveyard slot plus one fanout seat"
    );
    assert_eq!(
        announced.object_prompts[1],
        vec![TargetRef::Object(board.p1_card)],
        "P1's slot excludes P2's and P0's cards"
    );
    assert!(
        announced.published_binders.is_empty(),
        "the engine announces the fixed seat (CR 115.10a)"
    );
    assert!(
        announced.events.iter().any(|event| matches!(
            event,
            GameEvent::BecomesTarget { target: TargetRef::Object(id), .. } if *id == board.p1_card
        )),
        "P1's creature card becomes a target"
    );
    assert!(
        !announced.events.iter().any(|event| matches!(
            event,
            GameEvent::BecomesTarget {
                target: TargetRef::Player(_),
                ..
            }
        )),
        "a seat is not a target (CR 115.10a)"
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
    assert_eq!(zone_of(&board.runner, board.p2_card), Zone::Graveyard);
}

/// G1b: two poisoned opponents seat two slots in APNAP order from the caster,
/// each restricted to its own graveyard; both creatures return under P0.
#[test]
fn two_poisoned_opponents_each_return_their_own_creature() {
    let mut board = board(3, 3);
    let wanted = [board.mine, board.p1_card, board.p2_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1, P2], "APNAP order from the caster");
    assert!(
        announced.published_binders.is_empty(),
        "the engine announces both fixed seats (CR 115.10a)"
    );
    assert_eq!(
        announced.object_prompts.len(),
        3,
        "your-graveyard slot plus exactly two fanout seats, no extra prompt"
    );
    assert_eq!(
        announced.object_prompts[1],
        vec![TargetRef::Object(board.p1_card)]
    );
    assert_eq!(
        announced.object_prompts[2],
        vec![TargetRef::Object(board.p2_card)]
    );
    assert!(
        announced.object_prompts[1..]
            .iter()
            .all(|offered| !offered.contains(&TargetRef::Object(board.mine))),
        "P0's own creature card is never offered by an opponent's seat"
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
    assert_returned_under_p0(&board.runner, board.p2_card, P2);
    assert!(board.runner.state().stack.is_empty());
}

/// G2: no opponent at three poison counters seats no fanout slot, and the
/// single-iteration resolution moves nothing beyond the first instruction.
#[test]
fn no_poisoned_opponent_seats_nothing() {
    let mut board = board(2, 0);
    let wanted = [board.mine];
    let announced = cast_choosing(&mut board, &wanted);
    assert!(announced.seats.is_empty(), "no opponent is seated");
    assert_eq!(
        announced.object_prompts.len(),
        1,
        "only the your-graveyard slot"
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_eq!(zone_of(&board.runner, board.my_other), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.p2_card), Zone::Graveyard);
}

/// G3: CR 601.2c — the opponent loses its poison counters after the cast; the
/// announced target is still legal, so it still returns.
#[test]
fn poison_removed_before_resolution_still_returns_announced_target() {
    let mut board = board(3, 0);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat was announced");
    board.runner.state_mut().players[P1.0 as usize].poison_counters = 0;
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
}

/// G4: "up to one" — declining P1's seat moves nothing from P1's graveyard.
#[test]
fn declined_seat_moves_nothing_from_that_graveyard() {
    let mut board = board(3, 0);
    let wanted = [board.mine];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(
        announced.object_prompts[1],
        vec![TargetRef::Object(board.p1_card)],
        "reach: P1's seat offered its creature"
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
}

/// G5: CR 608.2b — the fanout target leaves the graveyard in response; the
/// spell still resolves for its legal target.
#[test]
fn fanout_target_leaving_graveyard_does_not_stop_the_rest() {
    let mut board = board(3, 0);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat was announced");
    {
        let mut events = Vec::new();
        move_to_zone(
            board.runner.state_mut(),
            board.p1_card,
            Zone::Exile,
            &mut events,
        );
    }
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Exile);
}

/// G6: "up to one" on the first instruction — declining your own graveyard's
/// slot still returns the poisoned opponent's creature card.
#[test]
fn declined_own_graveyard_slot_still_takes_the_opponents_creature() {
    let mut board = board(3, 0);
    let wanted = [board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert!(
        announced.object_prompts[0].contains(&TargetRef::Object(board.mine)),
        "reach: the first slot offered P0's own creature card"
    );
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat was announced");
    resolve(&mut board.runner);
    assert_eq!(zone_of(&board.runner, board.mine), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.my_other), Zone::Graveyard);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
}

/// G7: CR 601.2c — "as you cast this spell": an opponent who reaches three
/// poison counters only after the cast has no seat, so nothing leaves that
/// player's graveyard.
#[test]
fn poison_gained_after_the_cast_seats_nothing() {
    let mut board = board(2, 0);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(
        announced.object_prompts.len(),
        1,
        "reach: the cast committed with only the your-graveyard slot"
    );
    assert!(announced.seats.is_empty(), "no opponent was seated");
    board.runner.state_mut().players[P1.0 as usize].poison_counters = 3;
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
}

/// G8: "target creature card" — a noncreature card in the poisoned
/// opponent's graveyard is never offered.
#[test]
fn noncreature_card_in_the_opponents_graveyard_is_not_offered() {
    let mut board = board(3, 0);
    let wanted = [board.mine, board.p1_instant, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat was announced");
    assert!(
        announced
            .object_prompts
            .iter()
            .all(|offered| !offered.contains(&TargetRef::Object(board.p1_instant))),
        "Lightning Bolt is never offered"
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
    assert_eq!(zone_of(&board.runner, board.p1_instant), Zone::Graveyard);
}

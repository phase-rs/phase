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
//! onto the battlefield "under your control" is controlled by whoever controls
//! the spell as it resolves, and its owner is unchanged.
//!
//! CR 115.7a + CR 601.2c: each seat's target is the target for "that
//! player". Changing targets (Redirect) or choosing new ones for a copy
//! (Twincast, CR 707.10c) may pick another creature card from the same
//! player's graveyard, but never move a target to another player's seat, and a
//! seat announced without a target gains none: the number of targets doesn't
//! change (Deflecting Swat ruling, 2020-04-17), and each target is tied to its
//! player (Blatant Thievery ruling, 2004-10-04).
//!
//! CR 601.2c + CR 608.2b + CR 109.5: "each opponent ... as you cast this spell"
//! is settled at the cast. A player who later controls the spell (Commandeer)
//! or a copy of it (Twincast, CR 707.10) keeps the announced seats, even its
//! own, while "your graveyard" and "under your control" are read from that
//! player.
//!
//! The caster has three poison counters in every game, so a seat leaking onto
//! the caster would show. Poison counters are set directly on the board.
//!
//! Geth's Summons, Redirect, Twincast, Commandeer, Lightning Bolt and Soul
//! Warden are printed fixture cards; the other creatures are the vanilla Grizzly Bears,
//! Runeclaw Bear, Hill Giant, Gray Ogre and Savannah Lions, and P1's graveyard
//! instant is a Lightning Bolt.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

/// The caster's own poison counters in every game: "each opponent" must never
/// seat the caster (CR 102.2 + CR 102.3).
const CASTER_POISON: u32 = 3;

struct Board {
    runner: GameRunner,
    spell: ObjectId,
    /// Redirect ("You may choose new targets for target spell."), in P0's hand.
    redirect: ObjectId,
    /// Twincast ("Copy target instant or sorcery spell. You may choose new
    /// targets for the copy."), in P1's hand.
    twincast: ObjectId,
    /// Grizzly Bears, in P0's graveyard.
    mine: ObjectId,
    /// Runeclaw Bear, in P0's graveyard.
    my_other: ObjectId,
    /// Hill Giant, in P1's graveyard.
    p1_card: ObjectId,
    /// Savannah Lions, in P1's graveyard.
    p1_other: ObjectId,
    /// Lightning Bolt, an instant in P1's graveyard.
    p1_instant: ObjectId,
    /// Gray Ogre, in P2's graveyard.
    p2_card: ObjectId,
}

/// Three players. P0 casts Geth's Summons ({2}{B}{B}) from hand; P0's
/// graveyard holds two creature cards, P1's two creature cards and an instant,
/// P2's a creature card. P0 has `CASTER_POISON` poison counters.
fn board(p1_poison: u32, p2_poison: u32) -> Board {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Geth's Summons", Zone::Hand, db);
    let redirect = scenario.add_real_card(P0, "Redirect", Zone::Hand, db);
    let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db);
    let mine = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let my_other = scenario
        .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
        .id();
    let p1_card = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let p1_other = scenario
        .add_creature_to_graveyard(P1, "Savannah Lions", 2, 1)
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
        state.players[P0.0 as usize].poison_counters = CASTER_POISON;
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
        redirect,
        twincast,
        mine,
        my_other,
        p1_card,
        p1_other,
        p1_instant,
        p2_card,
    }
}

fn objects(ids: &[ObjectId]) -> Vec<TargetRef> {
    ids.iter().map(|id| TargetRef::Object(*id)).collect()
}

/// `offered` holds exactly `expected`, in any order.
fn assert_offers(offered: &[TargetRef], expected: &[ObjectId], context: &str) {
    let expected = objects(expected);
    assert!(
        offered.len() == expected.len() && expected.iter().all(|target| offered.contains(target)),
        "{context}: offered {offered:?}, expected {expected:?}"
    );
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
    cast_spell_choosing(&mut board.runner, board.spell, wanted)
}

fn cast_spell_choosing(
    runner: &mut GameRunner,
    spell: ObjectId,
    wanted: &[ObjectId],
) -> Announcement {
    let card_id = runner.state().objects[&spell].card_id;
    let cast = runner
        .act(GameAction::CastSpell {
            object_id: spell,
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
                    runner.state().stack.iter().any(|entry| entry.id == spell),
                    "reach: Geth's Summons is on the stack"
                );
                return announcement;
            }
            other => panic!("unexpected prompt while casting: {other:?}"),
        }
    }
    panic!("the cast never committed to the stack");
}

/// Pass priority until `reached` holds; any prompt other than priority (and
/// a retargeting spell's "you may" choice, accepted) panics, as does never reaching it.
fn pass_until(runner: &mut GameRunner, reached: impl Fn(&GameState) -> bool, what: &str) {
    for _ in 0..32 {
        if reached(runner.state()) {
            return;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            ref other => panic!("unexpected prompt before {what}: {other:?}"),
        };
        runner
            .act(action.clone())
            .unwrap_or_else(|error| panic!("{action:?} before {what} rejected: {error:?}"));
    }
    panic!("never reached {what}");
}

/// Pass priority until the stack is empty, with priority open on the main
/// phase of the same turn.
fn resolve(runner: &mut GameRunner) {
    pass_until(
        runner,
        |state| state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "an empty stack",
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
}

/// P0 casts Redirect on Geth's Summons and accepts its choice; returns the
/// spell's current targets and each position's offered new targets.
fn redirect_choice(board: &mut Board) -> (Vec<TargetRef>, Vec<Vec<TargetRef>>) {
    add_mana(&mut board.runner, P0, ManaType::Blue, 2);
    redirect_spell(&mut board.runner, board.redirect, board.spell)
}

/// Cast `redirect` (mana already in its controller's pool) on `spell` and accept
/// its choice; returns the spell's current targets and each position's offered
/// new targets.
fn redirect_spell(
    runner: &mut GameRunner,
    redirect: ObjectId,
    spell: ObjectId,
) -> (Vec<TargetRef>, Vec<Vec<TargetRef>>) {
    runner.cast(redirect).target_objects(&[spell]).commit();
    pass_until(
        runner,
        |state| matches!(state.waiting_for, WaitingFor::RetargetChoice { .. }),
        "the new targets",
    );
    let WaitingFor::RetargetChoice {
        current_targets,
        slot_pools,
        ..
    } = runner.state().waiting_for.clone()
    else {
        unreachable!("pass_until stopped on RetargetChoice");
    };
    assert_eq!(
        current_targets.len(),
        slot_pools.len(),
        "one pool per position"
    );
    (current_targets, slot_pools)
}

/// The retarget position holding `id`.
fn position_of(current_targets: &[TargetRef], id: ObjectId) -> usize {
    current_targets
        .iter()
        .position(|target| *target == TargetRef::Object(id))
        .unwrap_or_else(|| panic!("reach: {id:?} is a current target of {current_targets:?}"))
}

/// New targets with `changes` applied and every other position kept.
fn retarget(len: usize, changes: &[(usize, ObjectId)]) -> GameAction {
    let mut new_targets = vec![None; len];
    for (position, id) in changes {
        new_targets[*position] = Some(TargetRef::Object(*id));
    }
    GameAction::RetargetSpell { new_targets }
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn assert_returned_under_p0(runner: &GameRunner, id: ObjectId, owner: PlayerId) {
    assert_returned_under(runner, id, P0, owner);
}

/// CR 110.2: the card is on the battlefield under `controller`'s control and
/// its owner is unchanged.
fn assert_returned_under(runner: &GameRunner, id: ObjectId, controller: PlayerId, owner: PlayerId) {
    let obj = &runner.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield, "{} returned", obj.name);
    assert_eq!(
        obj.controller, controller,
        "{} is under the resolving player's control",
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
        "only the poisoned opponent is seated, not the poisoned caster"
    );
    assert_eq!(
        announced.object_prompts.len(),
        2,
        "your-graveyard slot plus one fanout seat"
    );
    assert_offers(
        &announced.object_prompts[1],
        &[board.p1_card, board.p1_other],
        "P1's slot excludes P2's and P0's cards",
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
    assert_eq!(
        announced.seats,
        vec![P1, P2],
        "APNAP order from the caster, who is not seated"
    );
    assert!(
        announced.published_binders.is_empty(),
        "the engine announces both fixed seats (CR 115.10a)"
    );
    assert_eq!(
        announced.object_prompts.len(),
        3,
        "your-graveyard slot plus exactly two fanout seats, no extra prompt"
    );
    assert_offers(
        &announced.object_prompts[1],
        &[board.p1_card, board.p1_other],
        "P1's seat",
    );
    assert_offers(&announced.object_prompts[2], &[board.p2_card], "P2's seat");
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
    assert_offers(
        &announced.object_prompts[1],
        &[board.p1_card, board.p1_other],
        "reach: P1's seat offered its creatures",
    );
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.p1_other), Zone::Graveyard);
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

/// G9: CR 601.2c + CR 115.7d — the seats were fixed as Geth's Summons was
/// cast. P2 reaches three poison counters while the spell is on the stack, and
/// Redirect then lets P0 choose new targets: P2's creature card is never a
/// legal new target, so only P1's chosen card returns.
#[test]
fn redirect_cannot_move_a_seat_to_an_opponent_poisoned_after_the_cast() {
    let mut board = board(3, 2);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1], "reach: only P1 was seated");
    board.runner.state_mut().players[P2.0 as usize].poison_counters = 3;
    let (current_targets, slot_pools) = redirect_choice(&mut board);
    let fanout_position = position_of(&current_targets, board.p1_card);
    assert!(
        slot_pools
            .iter()
            .all(|pool| !pool.contains(&TargetRef::Object(board.p2_card))),
        "P2 was not poisoned as the spell was cast: {slot_pools:?}"
    );
    assert!(
        board
            .runner
            .act(retarget(
                current_targets.len(),
                &[(fanout_position, board.p2_card)]
            ))
            .is_err(),
        "Gray Ogre is not a legal new target (CR 115.7d)"
    );
    board
        .runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None; current_targets.len()],
        })
        .expect("keep every target");
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
    assert_eq!(zone_of(&board.runner, board.p2_card), Zone::Graveyard);
}

/// G10: CR 601.2c + CR 115.7d — P1 loses its poison counters after the cast;
/// its seat was fixed as the spell was cast, so Redirect may still change its
/// target to another creature card in P1's graveyard, and that card returns.
#[test]
fn redirect_changes_a_seat_within_its_graveyard_after_the_poison_is_gone() {
    let mut board = board(3, 0);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat was announced");
    board.runner.state_mut().players[P1.0 as usize].poison_counters = 0;
    let (current_targets, slot_pools) = redirect_choice(&mut board);
    let fanout_position = position_of(&current_targets, board.p1_card);
    assert_offers(
        &slot_pools[fanout_position],
        &[board.p1_card, board.p1_other],
        "P1's seat offers P1's creature cards only",
    );
    board
        .runner
        .act(retarget(
            current_targets.len(),
            &[(fanout_position, board.p1_other)],
        ))
        .expect("Savannah Lions is a legal new target for P1's seat");
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_other, P1);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
    assert_eq!(zone_of(&board.runner, board.p2_card), Zone::Graveyard);
}

/// G11: CR 115.7a + CR 601.2c — each seat's target is the target for "that
/// player". With both opponents' targets announced, Redirect offers each seat
/// only its own graveyard, refuses a swap of the two targets (one target per
/// player would remain, but each crosses its seat), and accepts a change
/// inside P1's graveyard.
#[test]
fn redirect_keeps_each_target_in_its_own_seat() {
    let mut board = board(3, 3);
    let wanted = [board.mine, board.p1_card, board.p2_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1, P2], "reach: both seats announced");
    let (current_targets, slot_pools) = redirect_choice(&mut board);
    let p1_position = position_of(&current_targets, board.p1_card);
    let p2_position = position_of(&current_targets, board.p2_card);
    assert_offers(
        &slot_pools[p1_position],
        &[board.p1_card, board.p1_other],
        "P1's seat offers only P1's graveyard",
    );
    assert!(
        slot_pools[p2_position].iter().all(|target| !objects(&[
            board.p1_card,
            board.p1_other,
            board.mine,
            board.my_other
        ])
        .contains(target)),
        "P2's seat offers no other player's card: {:?}",
        slot_pools[p2_position]
    );
    let len = current_targets.len();
    assert!(
        board
            .runner
            .act(retarget(
                len,
                &[(p1_position, board.p2_card), (p2_position, board.p1_card)]
            ))
            .is_err(),
        "the targets cannot trade seats"
    );
    assert!(
        board
            .runner
            .act(retarget(len, &[(p2_position, board.p1_other)]))
            .is_err(),
        "P2's target cannot move into P1's graveyard"
    );
    board
        .runner
        .act(retarget(len, &[(p1_position, board.p1_other)]))
        .expect("a change inside P1's graveyard is legal");
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_other, P1);
    assert_returned_under_p0(&board.runner, board.p2_card, P2);
    assert_eq!(zone_of(&board.runner, board.p1_card), Zone::Graveyard);
}

/// G12: CR 601.2c + CR 115.7a — P2 was poisoned and had a creature card as
/// the spell was cast, but the caster chose no target for P2's seat. Redirect
/// cannot give that seat a target (the number of targets doesn't change), nor
/// move P1's target to P2's graveyard.
#[test]
fn redirect_cannot_fill_a_declined_seat() {
    let mut board = board(3, 3);
    let wanted = [board.mine, board.p1_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1, P2], "reach: both seats announced");
    assert_offers(
        &announced.object_prompts[2],
        &[board.p2_card],
        "reach: P2's seat offered Gray Ogre, and it was declined",
    );
    let (current_targets, slot_pools) = redirect_choice(&mut board);
    assert!(
        slot_pools
            .iter()
            .all(|pool| !pool.contains(&TargetRef::Object(board.p2_card))),
        "no position offers P2's card: {slot_pools:?}"
    );
    let p1_position = position_of(&current_targets, board.p1_card);
    assert!(
        board
            .runner
            .act(retarget(
                current_targets.len(),
                &[(p1_position, board.p2_card)]
            ))
            .is_err(),
        "P1's target cannot move to P2's declined seat"
    );
    board
        .runner
        .act(retarget(current_targets.len(), &[]))
        .expect("keep every target");
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under_p0(&board.runner, board.p1_card, P1);
    assert_eq!(zone_of(&board.runner, board.p2_card), Zone::Graveyard);
}

/// G13: CR 707.10 + CR 601.2c + CR 109.5 — P1 copies Geth's Summons with
/// Twincast and keeps every target. The copy keeps the seats announced as the
/// spell was cast, P1's own among them, so it puts P1's Hill Giant and P2's
/// Gray Ogre onto the battlefield under P1's control. For P1's copy "your
/// graveyard" is P1's, so P0's Grizzly Bears are an illegal target for it. P0
/// was given no seat as the spell was cast, so the copy takes nothing from
/// P0's graveyard. Geth's Summons then returns P0's Bears; its other two
/// targets have left their graveyards.
#[test]
fn opponents_copy_keeping_targets_keeps_the_announced_seats() {
    let mut board = board(3, 3);
    let wanted = [board.mine, board.p1_card, board.p2_card];
    let announced = cast_choosing(&mut board, &wanted);
    assert_eq!(announced.seats, vec![P1, P2], "reach: both seats announced");
    add_mana(&mut board.runner, P1, ManaType::Blue, 2);
    pass_until(
        &mut board.runner,
        |state| matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1's priority",
    );
    let spell = board.spell;
    board
        .runner
        .cast(board.twincast)
        .target_objects(&[spell])
        .commit();
    pass_until(
        &mut board.runner,
        |state| matches!(state.waiting_for, WaitingFor::CopyRetarget { .. }),
        "Twincast's copy choice",
    );
    board
        .runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keep every target of the copy");
    pass_until(
        &mut board.runner,
        |state| {
            state.stack.len() == 1
                && state.stack[0].id == spell
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
        },
        "the copy's resolution",
    );
    assert_returned_under(&board.runner, board.p1_card, P1, P1);
    assert_returned_under(&board.runner, board.p2_card, P1, P2);
    assert_eq!(zone_of(&board.runner, board.p1_other), Zone::Graveyard);
    assert_eq!(
        zone_of(&board.runner, board.mine),
        Zone::Graveyard,
        "P0's card is not in the copy controller's graveyard"
    );
    assert_eq!(zone_of(&board.runner, board.my_other), Zone::Graveyard);
    resolve(&mut board.runner);
    assert_returned_under_p0(&board.runner, board.mine, P0);
    assert_returned_under(&board.runner, board.p1_card, P1, P1);
    assert_returned_under(&board.runner, board.p2_card, P1, P2);
    assert_eq!(zone_of(&board.runner, board.my_other), Zone::Graveyard);
}

/// A three-player game with Geth's Summons, Redirect and Lightning Bolt in
/// P0's hand.
fn poisoned_table() -> (GameScenario, [ObjectId; 3]) {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Geth's Summons", Zone::Hand, db);
    let redirect = scenario.add_real_card(P0, "Redirect", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    (scenario, [spell, redirect, bolt])
}

fn add_mana(runner: &mut GameRunner, player: PlayerId, kind: ManaType, count: usize) {
    for _ in 0..count {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(kind, ObjectId(0), false, vec![]));
    }
}

/// P0 has `CASTER_POISON` poison counters, P1 and P2 three each.
fn poison(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.players[P0.0 as usize].poison_counters = CASTER_POISON;
    state.players[P1.0 as usize].poison_counters = 3;
    state.players[P2.0 as usize].poison_counters = 3;
}

/// G14: CR 601.2c + CR 115.7a — P2 was poisoned as the spell was cast but had
/// no creature card in its graveyard, so its "up to one" seat announced no
/// target. P0's Lightning Bolt then kills P2's Grizzly Bears; Redirect cannot
/// move P1's target to the Bears, because that target is the one for P1.
#[test]
fn redirect_cannot_move_a_target_to_a_seat_that_had_no_target() {
    let (mut scenario, [spell, redirect, bolt]) = poisoned_table();
    let p1_card = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let bears = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    poison(&mut runner);
    add_mana(&mut runner, P0, ManaType::Black, 4);
    let announced = cast_spell_choosing(&mut runner, spell, &[p1_card]);
    assert_eq!(
        announced.seats,
        vec![P1],
        "reach: only P1's seat had a target"
    );
    add_mana(&mut runner, P0, ManaType::Red, 1);
    runner.cast(bolt).target_objects(&[bears]).commit();
    pass_until(
        &mut runner,
        |state| state.stack.len() == 1 && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "Lightning Bolt's resolution",
    );
    assert_eq!(
        zone_of(&runner, bears),
        Zone::Graveyard,
        "reach: the Bears died"
    );
    add_mana(&mut runner, P0, ManaType::Blue, 2);
    let (current_targets, slot_pools) = redirect_spell(&mut runner, redirect, spell);
    assert!(
        slot_pools
            .iter()
            .all(|pool| !pool.contains(&TargetRef::Object(bears))),
        "P2's Bears are never offered: {slot_pools:?}"
    );
    let p1_position = position_of(&current_targets, p1_card);
    assert!(
        runner
            .act(retarget(current_targets.len(), &[(p1_position, bears)]))
            .is_err(),
        "the Bears are not a legal new target for P1's seat"
    );
    runner
        .act(retarget(current_targets.len(), &[]))
        .expect("keep every target");
    resolve(&mut runner);
    assert_returned_under_p0(&runner, p1_card, P1);
    assert_eq!(zone_of(&runner, bears), Zone::Graveyard);
}

/// G15: CR 608.2c + CR 603.6a — the creature cards of both seats enter the
/// battlefield at the same time. Each opponent's graveyard holds a Soul
/// Warden ("Whenever another creature enters, you gain 1 life"); together,
/// each sees the other, so P0 gains exactly 2 life. One at a time, only the
/// first would see the second.
#[test]
fn both_seats_enter_the_battlefield_together() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let (mut scenario, [spell, ..]) = poisoned_table();
    let p1_warden = scenario.add_real_card(P1, "Soul Warden", Zone::Graveyard, db);
    let p2_warden = scenario.add_real_card(P2, "Soul Warden", Zone::Graveyard, db);
    let mut runner = scenario.build();
    poison(&mut runner);
    add_mana(&mut runner, P0, ManaType::Black, 4);
    let announced = cast_spell_choosing(&mut runner, spell, &[p1_warden, p2_warden]);
    assert_eq!(announced.seats, vec![P1, P2], "reach: both seats announced");
    let life = runner.state().players[P0.0 as usize].life;
    resolve(&mut runner);
    assert_returned_under_p0(&runner, p1_warden, P1);
    assert_returned_under_p0(&runner, p2_warden, P2);
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        life + 2,
        "each Soul Warden saw the other enter"
    );
}

/// P1 has the mana for Commandeer and holds priority.
fn give_p1_priority_with_seven_blue(runner: &mut GameRunner) {
    add_mana(runner, P1, ManaType::Blue, 7);
    pass_until(
        runner,
        |state| matches!(state.waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1's priority",
    );
}

/// P1 casts Commandeer ("Gain control of target noncreature spell. You may
/// choose new targets for it.", {5}{U}{U}) on `spell` and accepts its choice;
/// returns the spell's current targets and each position's offered new targets.
fn commandeer_spell(
    runner: &mut GameRunner,
    commandeer: ObjectId,
    spell: ObjectId,
) -> (Vec<TargetRef>, Vec<Vec<TargetRef>>) {
    give_p1_priority_with_seven_blue(runner);
    let choice = redirect_spell(runner, commandeer, spell);
    assert_eq!(
        runner.state().objects[&spell].controller,
        P1,
        "reach: P1 controls Geth's Summons"
    );
    choice
}

/// G16: CR 601.2c + CR 608.2b + CR 109.5 — in a two-player game P0 targets only
/// the Grizzly Bears in poisoned P1's graveyard. P1 takes the spell with
/// Commandeer and leaves its targets unchanged. P1 was the qualifying opponent
/// as the spell was cast and is still "that player", so the Bears are a legal
/// target and enter under the control of P1, who controls the spell now.
#[test]
fn commandeer_keeps_the_announced_seat_of_the_new_controller() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario.add_real_card(P0, "Geth's Summons", Zone::Hand, db);
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    let bears = scenario
        .add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2)
        .id();
    let mut runner = scenario.build();
    for player in &mut runner.state_mut().players {
        player.poison_counters = 3;
    }
    add_mana(&mut runner, P0, ManaType::Black, 4);
    let announced = cast_spell_choosing(&mut runner, spell, &[bears]);
    assert_eq!(announced.seats, vec![P1], "reach: P1's seat announced");
    give_p1_priority_with_seven_blue(&mut runner);
    runner.cast(commandeer).target_objects(&[spell]).commit();
    // Stop at the new-targets choice, or with only Geth's Summons left if none
    // is offered, so a lost seat shows as the Bears staying in the graveyard.
    pass_until(
        &mut runner,
        |state| {
            matches!(state.waiting_for, WaitingFor::RetargetChoice { .. })
                || (state.stack.len() == 1
                    && matches!(state.waiting_for, WaitingFor::Priority { .. }))
        },
        "Commandeer's resolution",
    );
    if let WaitingFor::RetargetChoice {
        current_targets, ..
    } = runner.state().waiting_for.clone()
    {
        position_of(&current_targets, bears);
        runner
            .act(retarget(current_targets.len(), &[]))
            .expect("keep every target");
    }
    assert_eq!(
        runner.state().objects[&spell].controller,
        P1,
        "reach: P1 controls Geth's Summons"
    );
    resolve(&mut runner);
    assert_returned_under(&runner, bears, P1, P1);
}

/// G17: CR 115.7d + CR 601.2c + CR 109.5 — P1 takes a spell with both seats
/// announced and chooses new targets. P1's own seat still offers P1's other
/// creature card and no other player's, P0 gains no seat although P0 is
/// poisoned and now P1's opponent, and P2's seat keeps its target. Both cards
/// enter under P1's control. "Your graveyard" is now P1's, so P0's Grizzly
/// Bears, left as the first target, are illegal and stay in the graveyard.
#[test]
fn commandeer_changes_a_target_within_the_new_controllers_own_seat() {
    let db = crate::support::shared_card_db().expect("integration card fixture must load");
    let (mut scenario, [spell, ..]) = poisoned_table();
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    let mine = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .id();
    let p1_card = scenario
        .add_creature_to_graveyard(P1, "Hill Giant", 3, 3)
        .id();
    let p1_other = scenario
        .add_creature_to_graveyard(P1, "Savannah Lions", 2, 1)
        .id();
    let p2_card = scenario
        .add_creature_to_graveyard(P2, "Gray Ogre", 2, 2)
        .id();
    let mut runner = scenario.build();
    poison(&mut runner);
    add_mana(&mut runner, P0, ManaType::Black, 4);
    let announced = cast_spell_choosing(&mut runner, spell, &[mine, p1_card, p2_card]);
    assert_eq!(announced.seats, vec![P1, P2], "reach: both seats announced");
    let (current_targets, slot_pools) = commandeer_spell(&mut runner, commandeer, spell);
    let p1_position = position_of(&current_targets, p1_card);
    let p2_position = position_of(&current_targets, p2_card);
    assert!(
        slot_pools[p1_position].contains(&TargetRef::Object(p1_other)),
        "P1's seat offers its other creature card: {slot_pools:?}"
    );
    for foreign in [mine, p2_card] {
        assert!(
            !slot_pools[p1_position].contains(&TargetRef::Object(foreign)),
            "P1's seat offers only P1's graveyard: {slot_pools:?}"
        );
    }
    for foreign in [mine, p1_card, p1_other] {
        assert!(
            !slot_pools[p2_position].contains(&TargetRef::Object(foreign)),
            "P2's seat offers only P2's graveyard: {slot_pools:?}"
        );
    }
    runner
        .act(retarget(current_targets.len(), &[(p1_position, p1_other)]))
        .expect("change P1's target within P1's graveyard");
    resolve(&mut runner);
    assert_returned_under(&runner, p1_other, P1, P1);
    assert_returned_under(&runner, p2_card, P1, P2);
    assert_eq!(zone_of(&runner, p1_card), Zone::Graveyard);
    assert_eq!(zone_of(&runner, mine), Zone::Graveyard);
}

//! Tell Me What You See — CR 118.12 + CR 109.5: the targeted opponent decides
//! the draw; on decline they lose 4 life and the controller surveils 1.
//!
//! "When this enchantment enters, target opponent may have you draw a card. If
//! they don't, they lose 4 life and you surveil 1." Both "they lose 4 life" and
//! "you surveil 1" are the effect of "If they don't" (CR 118.12), and "you" is
//! the enchantment's controller (CR 109.5), never the deciding opponent.
//!
//! The tests cast the enchantment from hand so the enters trigger comes from the
//! real zone change, then drive every prompt through `GameAction`s, recording
//! each prompt's actor. Every seat's library is seeded so a surveil by any seat
//! raises a `SurveilChoice` (CR 701.25c: surveil 0 would be no surveil event).
//!
//! The ETB targets one opponent as it is put on the stack (CR 115.1d); only that
//! opponent decides. The dilemma bounce is covered in `face_a_dilemma.rs`.
//!
//! The optional draw is gated by the drawing player's remaining draw
//! allowance (CR 121.2b + CR 121.3a): an exhausted limit suppresses the choice
//! and runs the decline branch, while an empty library leaves it available
//! (CR 121.3). The Narset rows below pin both sides.
//!
//! Every named card below (Tell Me What You See, Leyline of Sanctity, Narset,
//! Parter of Veils, Spirit of the Labyrinth, Dress Down) is the printed card,
//! added from the curated card database through `add_real_card`;
//! the enchantment's printed {1}{B} is paid with basic lands.

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::PlayerActionKind;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Every prompt the trigger raised, in order, with its actor.
#[derive(Debug, Default)]
struct Record {
    /// `legal_targets` of each target prompt, in prompt order.
    target_prompts: Vec<Vec<TargetRef>>,
    /// The player asked each `OptionalEffectChoice`.
    optional_actors: Vec<PlayerId>,
    /// The player of each `SurveilChoice`.
    surveil_actors: Vec<PlayerId>,
}

fn scenario(player_count: u8, db: &CardDatabase) -> (GameRunner, ObjectId) {
    scenario_with_leylines(player_count, &[], db)
}

/// `scenario`, with Leyline of Sanctity (CR 702.11c: its controller has
/// hexproof) on the battlefield under each player in `leylines`.
fn scenario_with_leylines(
    player_count: u8,
    leylines: &[PlayerId],
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    scenario_with_battlefield(player_count, leylines, &[], db)
}

/// `scenario_with_leylines`, with each printed card in `extra` also on the
/// battlefield under its named player before the game is built.
fn scenario_with_battlefield(
    player_count: u8,
    leylines: &[PlayerId],
    extra: &[(PlayerId, &str)],
    db: &CardDatabase,
) -> (GameRunner, ObjectId) {
    let mut scenario = if player_count == 2 {
        GameScenario::new()
    } else {
        GameScenario::new_n_player(player_count, 42)
    };
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..player_count {
        let player = PlayerId(seat);
        for index in 0..3 {
            scenario.add_spell_to_library_top(player, &format!("Library {seat}-{index}"), false);
        }
    }
    for &player in leylines {
        scenario.add_real_card(player, "Leyline of Sanctity", Zone::Battlefield, db);
    }
    for &(player, name) in extra {
        scenario.add_real_card(player, name, Zone::Battlefield, db);
    }
    // Tell Me What You See's printed cost is {1}{B}: one land per shard and
    // per generic.
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    let card = scenario.add_real_card(P0, "Tell Me What You See", Zone::Hand, db);
    (scenario.build(), card)
}

fn hand_len(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn surveil_ledger(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .player_actions_this_turn
        .iter()
        .filter(|(actor, kind)| *actor == player && *kind == PlayerActionKind::Surveil)
        .count()
}

/// The controller of the battlefield permanent named `name`, if one is there.
fn controller_of(runner: &GameRunner, name: &str) -> Option<PlayerId> {
    runner
        .state()
        .objects
        .values()
        .find(|object| object.zone == Zone::Battlefield && object.name == name)
        .map(|object| object.controller)
}

/// Cast Tell Me What You See, target `target` with its enters trigger, answer
/// every optional prompt with `accept`, and resolve to an empty stack.
fn cast_and_resolve(
    runner: &mut GameRunner,
    card: ObjectId,
    target: PlayerId,
    accept: bool,
) -> Record {
    cast_and_resolve_with(runner, card, target, accept, |_| {})
}

/// `cast_and_resolve`, running `after_target` once the enters trigger's target
/// has been chosen and the trigger waits on the stack.
fn cast_and_resolve_with(
    runner: &mut GameRunner,
    card: ObjectId,
    target: PlayerId,
    accept: bool,
    mut after_target: impl FnMut(&mut GameRunner),
) -> Record {
    runner.cast(card).commit();
    let mut record = Record::default();
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                record
                    .target_prompts
                    .push(target_slots[selection.current_slot].legal_targets.clone());
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(target)),
                    })
                    .expect("choose the enters trigger's target opponent");
                after_target(runner);
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                record.optional_actors.push(player);
                runner
                    .act(GameAction::DecideOptionalEffect { accept })
                    .expect("answer the draw choice");
            }
            WaitingFor::SurveilChoice { player, cards } => {
                record.surveil_actors.push(player);
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep the surveilled card on top");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return record;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Tell Me What You See resolves");
            }
            other => panic!("unexpected Tell Me What You See prompt: {other:?}"),
        }
    }
    panic!("Tell Me What You See did not resolve: {record:?}");
}

/// R1 — CR 118.12 + CR 109.5 + CR 608.2c: on decline the targeted opponent
/// loses 4 life and then the CONTROLLER surveils 1; the deciding opponent never
/// surveils and the controller does not draw.
#[test]
fn decline_opponent_loses_four_and_controller_surveils_one() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario(2, db);
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, false);

    // CR 118.12: only the targeted opponent decides whether P0 draws.
    assert_eq!(record.optional_actors, vec![P1]);
    // CR 118.12: the decline branch ran — the opponent lost 4 life.
    assert_eq!(runner.life(P1), p1_life - 4);
    assert_eq!(runner.life(P0), p0_life);
    // CR 109.5 + CR 701.25a: "you surveil 1" is the controller's surveil.
    assert_eq!(record.surveil_actors, vec![P0]);
    assert_eq!(surveil_ledger(&runner, P0), 1);
    assert_eq!(surveil_ledger(&runner, P1), 0);
    // CR 118.12: declining the draw means P0 draws nothing.
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// R2 — CR 118.12: on accept the controller draws 1 and nothing else happens:
/// no life loss and no surveil by anyone, because "they lose 4 life and you
/// surveil 1" is the "If they don't" effect.
#[test]
fn accept_controller_draws_one_and_nobody_surveils() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario(2, db);
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, true);

    // CR 118.12: the accept branch ran — P1 decided and P0 drew one card.
    assert_eq!(record.optional_actors, vec![P1]);
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast + 1);
    assert_eq!(runner.life(P1), p1_life);
    assert_eq!(runner.life(P0), p0_life);
    // CR 118.12: the decline effect, surveil included, does not happen.
    assert!(record.surveil_actors.is_empty());
    assert_eq!(surveil_ledger(&runner, P0), 0);
    assert_eq!(surveil_ledger(&runner, P1), 0);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// M1 — CR 115.1 + CR 603.3d: "target opponent" never offers the controller as
/// a legal target for the enters trigger.
#[test]
fn enters_trigger_offers_only_opponents_as_targets() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario(2, db);
    let p1_life = runner.life(P1);
    let record = cast_and_resolve(&mut runner, card, P1, false);
    match record.target_prompts.as_slice() {
        [] => {
            // CR 115.1: with no prompt the only legal target was auto-chosen;
            // it must be the opponent, who then lost 4 life on the decline.
            assert_eq!(runner.life(P1), p1_life - 4);
        }
        [legal] => {
            assert!(legal.contains(&TargetRef::Player(P1)));
            assert!(
                !legal.contains(&TargetRef::Player(P0)),
                "CR 115.1: the controller is not a legal \"target opponent\": {legal:?}"
            );
        }
        prompts => panic!("expected at most one target prompt, got {prompts:?}"),
    }
}

/// M2 — CR 115.1 + CR 608.2d: with three players only the announced target
/// (the second opponent, P2, so seat order cannot satisfy it) is asked; the
/// non-targeted opponent is never asked and loses nothing.
#[test]
fn three_players_only_the_targeted_opponent_decides() {
    const P2: PlayerId = PlayerId(2);
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario(3, db);
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);
    let p2_life = runner.life(P2);
    let record = cast_and_resolve(&mut runner, card, P2, false);
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(runner.life(P0), p0_life);
    assert_eq!(runner.life(P1), p1_life);
    assert_eq!(runner.life(P2), p2_life - 4);
    assert_eq!(record.surveil_actors, vec![P0]);
}

/// M3 — CR 115.1d + CR 118.12: with three players the enters trigger raises
/// exactly one target prompt over the opponents only; P2 is chosen and accepts,
/// so P0 draws one and nobody loses life or surveils.
#[test]
fn three_players_accept_targets_one_opponent_and_controller_draws() {
    const P2: PlayerId = PlayerId(2);
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario(3, db);
    let lives = [runner.life(P0), runner.life(P1), runner.life(P2)];
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;
    let record = cast_and_resolve(&mut runner, card, P2, true);
    let [legal] = record.target_prompts.as_slice() else {
        panic!("expected exactly one target prompt: {record:?}");
    };
    assert!(legal.contains(&TargetRef::Player(P1)));
    assert!(legal.contains(&TargetRef::Player(P2)));
    assert!(!legal.contains(&TargetRef::Player(P0)), "{legal:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast + 1);
    assert_eq!([runner.life(P0), runner.life(P1), runner.life(P2)], lives);
    assert!(record.surveil_actors.is_empty());
}

/// L-TMWYS — CR 702.11c + CR 603.3d: with every opponent hexproof the enters
/// trigger has no legal target and is removed; nobody is asked, nothing
/// happens. Paired positive: with only P1 hexproof, P2 is the sole legal target
/// and is chosen without a prompt; P2 declines and the decline result lands.
#[test]
fn no_legal_target_removes_the_enters_trigger() {
    const P2: PlayerId = PlayerId(2);
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario_with_leylines(3, &[P1, P2], db);
    let lives = [runner.life(P0), runner.life(P1), runner.life(P2)];
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;
    let record = cast_and_resolve(&mut runner, card, P2, false);
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert!(record.optional_actors.is_empty(), "{record:?}");
    assert!(record.surveil_actors.is_empty(), "{record:?}");
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast);
    assert_eq!([runner.life(P0), runner.life(P1), runner.life(P2)], lives);

    let (mut runner, card) = scenario_with_leylines(3, &[P1], db);
    let lives = [runner.life(P0), runner.life(P1), runner.life(P2)];
    let record = cast_and_resolve(&mut runner, card, P2, false);
    assert!(record.target_prompts.is_empty(), "{record:?}");
    assert_eq!(record.optional_actors, vec![P2]);
    assert_eq!(
        [runner.life(P0), runner.life(P1), runner.life(P2)],
        [lives[0], lives[1], lives[2] - 4]
    );
    assert_eq!(record.surveil_actors, vec![P0]);
}

/// Narset, Parter of Veils on P1's side; P0 (Narset's opponent) is marked as
/// having already drawn `drawn` cards this turn.
fn narset_scenario(narset: bool, drawn: u32, db: &CardDatabase) -> (GameRunner, ObjectId) {
    let extra: &[(PlayerId, &str)] = if narset {
        &[(P1, "Narset, Parter of Veils")]
    } else {
        &[]
    };
    let (mut runner, card) = scenario_with_battlefield(2, &[], extra, db);
    runner.state_mut().players[P0.0 as usize].cards_drawn_this_turn = drawn;
    (runner, card)
}

/// Row W — CR 121.2b + CR 121.3a + CR 608.2d: Narset, Parter of Veils ("Each
/// opponent can't draw more than one card each turn") has already given P0
/// this turn's one draw, so the offer "may have you draw a card" cannot be
/// chosen. P1 is not asked; P1 "doesn't", and the "If they don't" rider runs
/// (P1 loses 4 life, P0 surveils 1, P0's hand is unchanged).
#[test]
fn narset_with_the_draw_spent_does_not_offer_the_draw_choice() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = narset_scenario(true, 1, db);
    let p1_life = runner.life(P1);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, true);

    assert!(
        record.optional_actors.is_empty(),
        "CR 121.2b: the exhausted limit leaves the choice unavailable"
    );
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast);
    assert_eq!(runner.life(P1), p1_life - 4);
    assert_eq!(record.surveil_actors, vec![P0]);
    assert_eq!(surveil_ledger(&runner, P0), 1);
}

/// Guard (a) — no Narset, P0 has already drawn one card: the offer is made and
/// accepting delivers exactly one card, no surveil. The drawn counter alone is
/// not the cause of Row W.
#[test]
fn without_narset_a_spent_draw_counter_still_draws_on_accept() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = narset_scenario(false, 1, db);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, true);

    assert_eq!(record.optional_actors, vec![P1]);
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast + 1);
    assert!(record.surveil_actors.is_empty());
}

/// Guard (b) — Narset present, P0 has drawn no card this turn: the limit
/// (one) still has room, so the draw is legal and the offer correct; accepting
/// delivers exactly one card. Narset alone is not the cause of Row W; the
/// exhausted limit is.
#[test]
fn narset_with_the_draw_unspent_draws_on_accept() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = narset_scenario(true, 0, db);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, true);

    assert_eq!(record.optional_actors, vec![P1]);
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast + 1);
    assert!(record.surveil_actors.is_empty());
}

/// Guard (c) — CR 121.3: an empty library does not make the choice
/// impossible, so the offer stands and a decline still runs the rider.
#[test]
fn empty_library_still_offers_the_causative_draw() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = narset_scenario(false, 0, db);
    runner.state_mut().players[P0.0 as usize].library.clear();
    let p1_life = runner.life(P1);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    let record = cast_and_resolve(&mut runner, card, P1, false);

    assert_eq!(
        record.optional_actors,
        vec![P1],
        "CR 121.3: an empty library leaves the choice available"
    );
    assert_eq!(hand_len(&runner, P0), p0_hand_after_cast);
    assert_eq!(runner.life(P1), p1_life - 4);
}

/// Row C — CR 121.3a + CR 608.2d + CR 118.12: the offer is legal when it
/// opens, but the drawer's allowance is gone by the time the offered opponent
/// answers Accept. The choice is applied when it is answered (CR 608.2d) and
/// an effect that leaves the drawer unable to draw forbids it (CR 121.3a), so
/// the answer resolves as "doesn't": P0 draws nothing and the "If they don't"
/// rider runs — P1 loses 4 life and P0 surveils 1.
///
/// The allowance is lost through a real concession, not a state write. Spirit
/// of the Labyrinth ("Each player can't draw more than one card each turn", P1)
/// is under Dress Down ("Creatures lose all abilities", P2), so its limit is
/// inactive when the offer opens. P2 then concedes (CR 104.3a): their
/// permanents leave the game (CR 800.4a), Dress Down leaves with them, and
/// Spirit's limit applies again (CR 613.1f) before P1 answers (CR 121.3a) with
/// no object entering the battlefield.
#[test]
fn draw_allowance_lost_while_the_offer_is_open_resolves_as_declined() {
    const P2: PlayerId = PlayerId(2);
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario_with_battlefield(
        3,
        &[],
        &[(P1, "Spirit of the Labyrinth"), (P2, "Dress Down")],
        db,
    );
    // Setup state, like `narset_scenario`: P0 is one draw into the turn before
    // the cast. The cast and the resolution add no draw of their own.
    runner.state_mut().players[P0.0 as usize].cards_drawn_this_turn = 1;
    let p0_life = runner.life(P0);
    let p1_life = runner.life(P1);
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;

    runner.cast(card).commit();
    let mut offered = Vec::new();
    let mut surveil_actors = Vec::new();
    let mut resolved = false;
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Player(P1)),
                    })
                    .expect("choose P1, the announced opponent");
            }
            WaitingFor::OptionalEffectChoice { player, .. } => {
                offered.push(player);
                assert_eq!(
                    offered.len(),
                    1,
                    "Tell Me What You See offers the draw once: {offered:?}"
                );
                // CR 115.1d: only the announced target is asked, and P0 is
                // already one draw in, so this offer can exist only because
                // Dress Down suppressed Spirit's limit when it was raised.
                assert_eq!(player, P1);
                assert_eq!(controller_of(&runner, "Spirit of the Labyrinth"), Some(P1));
                assert_eq!(controller_of(&runner, "Dress Down"), Some(P2));
                // CR 104.3a: P2 leaves the game while P1's choice is open;
                // CR 800.4a removes P2's permanents, so Spirit's limit is live
                // again before P1 answers (CR 613.1f).
                runner
                    .act(GameAction::Concede { player_id: P2 })
                    .expect("P2 concedes while the offer is open");
                assert!(
                    matches!(
                        &runner.state().waiting_for,
                        WaitingFor::OptionalEffectChoice { player, .. } if *player == P1
                    ),
                    "CR 800.4a: P1's unanswered choice must survive P2's departure, got {:?}",
                    runner.state().waiting_for
                );
                assert_eq!(controller_of(&runner, "Spirit of the Labyrinth"), Some(P1));
                assert_eq!(
                    controller_of(&runner, "Dress Down"),
                    None,
                    "CR 800.4a: Dress Down left the game with P2"
                );
                // CR 613.1f + CR 121.3a: the restored limit forbids the draw.
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the now-forbidden draw");
            }
            WaitingFor::SurveilChoice { player, cards } => {
                surveil_actors.push(player);
                runner
                    .act(GameAction::SelectCards { cards })
                    .expect("keep the surveilled card on top");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    resolved = true;
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while Tell Me What You See resolves");
            }
            other => panic!("unexpected Tell Me What You See prompt: {other:?}"),
        }
    }

    assert!(resolved, "Tell Me What You See did not resolve");
    assert_eq!(
        offered,
        vec![P1],
        "CR 118.12: only the announced opponent was asked, before P2 conceded"
    );
    // CR 121.3a + CR 608.2d: the accept is answered as a decline.
    assert_eq!(
        hand_len(&runner, P0),
        p0_hand_after_cast,
        "no card is drawn"
    );
    assert_eq!(
        runner.life(P1),
        p1_life - 4,
        "CR 118.12: the \"If they don't\" rider ran"
    );
    assert_eq!(runner.life(P0), p0_life);
    assert_eq!(surveil_actors, vec![P0]);
    assert_eq!(surveil_ledger(&runner, P0), 1);
    assert!(runner.state().stack.is_empty());
}

/// Row P — CR 121.3a + CR 614.10 + CR 118.12: Possessed Portal replaces a
/// draw with a skip. A skip is not a prohibition, so the offer stays open
/// (CR 121.3a keys on the drawer being unable to draw) and the accepted draw
/// is skipped: nothing is drawn and the "If they don't" rider does not run,
/// because the opponent did choose to have P0 draw.
#[test]
fn possessed_portal_skips_the_accepted_draw_and_runs_no_rider() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let (mut runner, card) = scenario_with_battlefield(2, &[], &[(P1, "Possessed Portal")], db);
    let lives = [runner.life(P0), runner.life(P1)];
    let p0_hand_after_cast = hand_len(&runner, P0) - 1;
    let p0_library = runner.state().players[P0.0 as usize].library.len();

    let record = cast_and_resolve(&mut runner, card, P1, true);

    assert_eq!(
        record.optional_actors,
        vec![P1],
        "CR 121.3a: a replaced draw is not a prohibition, so the offer stands"
    );
    assert_eq!(
        hand_len(&runner, P0),
        p0_hand_after_cast,
        "CR 614.10: the accepted draw is skipped, not delivered"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].library.len(),
        p0_library,
        "the top card stays in the library"
    );
    assert_eq!(
        [runner.life(P0), runner.life(P1)],
        lives,
        "CR 118.12: the opponent accepted, so the rider does not run"
    );
    assert!(record.surveil_actors.is_empty(), "no surveil for P0");
    assert_eq!(surveil_ledger(&runner, P0), 0);
    assert!(runner.state().stack.is_empty());
}

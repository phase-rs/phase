//! A spell whose cost puts a -1/-1 counter on a creature (Lethal Sting) asks which
//! creature at the payment commit, after mana abilities (CR 601.2g-h), and is not
//! castable without a creature that can get the counter (CR 118.3 + CR 614.17b).

use engine::ai_support::legal_actions;
use engine::game::object_reads::Reader;
use engine::game::replacement::measure_replacement_work;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, ManaChoice, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use super::support::shared_card_db;

const LETHAL_STING: &str = "As an additional cost to cast this spell, put a -1/-1 counter on a creature you control.\nDestroy target creature.";
const BEARS: &str = "Grizzly Bears";
const ALTAR: &str = "Phyrexian Altar";

struct Board {
    runner: GameRunner,
    sting: ObjectId,
    /// P0's permanents, in the order named.
    own: Vec<ObjectId>,
    /// P1's Grizzly Bears.
    victim: ObjectId,
    swamps: Vec<ObjectId>,
}

fn board(own: &[&str], swamps: usize) -> Board {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let sting = s
        .add_spell_to_hand_from_oracle(P0, "Lethal Sting", false, LETHAL_STING)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Black],
        })
        .id();
    let own = own
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let victim = s.add_real_card(P1, BEARS, Zone::Battlefield, db);
    let swamps = (0..swamps)
        .map(|_| s.add_basic_land(P0, ManaColor::Black))
        .collect();
    let mut runner = s.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    Board {
        runner,
        sting,
        own,
        victim,
        swamps,
    }
}

fn cast_action(board: &Board, payment_mode: CastPaymentMode) -> GameAction {
    GameAction::CastSpell {
        object_id: board.sting,
        card_id: board.runner.state().objects[&board.sting].card_id,
        targets: vec![],
        payment_mode,
    }
}

fn act(board: &mut Board, action: GameAction) {
    let result = board.runner.act(action);
    assert!(
        result.is_ok(),
        "{result:?} at {:?}",
        board.runner.state().waiting_for
    );
}

fn announce(board: &mut Board, target: ObjectId, payment_mode: CastPaymentMode) {
    let action = cast_action(board, payment_mode);
    act(board, action);
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            board,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            },
        );
    }
}

/// The creatures the counter cost's prompt offers.
fn counter_prompt(board: &Board) -> Vec<ObjectId> {
    match &board.runner.state().waiting_for {
        WaitingFor::PayCost {
            player: P0,
            kind:
                PayCostKind::PutCounter {
                    counter_type: CounterType::Minus1Minus1,
                    count: 1,
                },
            choices,
            count: 1,
            min_count: 1,
            ..
        } => {
            let mut choices = choices.clone();
            choices.sort();
            choices
        }
        other => panic!("expected the counter cost's prompt, got {other:?}"),
    }
}

fn choose(board: &mut Board, creature: ObjectId) {
    act(
        board,
        GameAction::SelectCards {
            cards: vec![creature],
        },
    );
}

fn counters(board: &Board, id: ObjectId) -> u32 {
    board.runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Minus1Minus1)
        .copied()
        .unwrap_or(0)
}

fn zone(board: &Board, id: ObjectId) -> Zone {
    board.runner.state().objects[&id].zone
}

/// The cast finished: the spell is the only thing on the stack.
fn assert_cast(board: &Board) {
    let state = board.runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, board.sting);
}

/// The cast was undone: nothing on the stack, no counter, the target alive.
fn assert_reversed(board: &Board) {
    assert_eq!(zone(board, board.sting), Zone::Hand);
    assert!(board.runner.state().stack.is_empty());
    assert_eq!(zone(board, board.victim), Zone::Battlefield);
    for &id in &board.own {
        assert_eq!(counters(board, id), 0);
    }
}

#[test]
fn lethal_sting_puts_one_counter_on_the_chosen_creature() {
    let mut board = board(&[BEARS, BEARS], 3);
    let (chosen, other, victim) = (board.own[0], board.own[1], board.victim);
    announce(&mut board, victim, CastPaymentMode::Auto);
    assert_eq!(counter_prompt(&board), vec![chosen, other]);
    choose(&mut board, chosen);
    assert_eq!(counters(&board, chosen), 1);
    assert_eq!(counters(&board, other), 0);
    assert_cast(&board);
    board.runner.resolve_top();
    assert_eq!(zone(&board, victim), Zone::Graveyard);
}

#[test]
fn lethal_sting_needs_a_creature_that_can_get_the_counter() {
    for own in [&[][..], &["Melira's Keepers"], &["Solemnity", BEARS]] {
        let mut board = board(own, 3);
        let sting = board.sting;
        assert!(
            !legal_actions(board.runner.state()).iter().any(
                |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == sting)
            ),
            "{own:?}: the cast must not be offered"
        );
        // A spell with two targets to choose from is refused when its costs come
        // to be paid (CR 601.2h + CR 734.1).
        let action = cast_action(&board, CastPaymentMode::Auto);
        let mut result = board.runner.act(action);
        if matches!(
            board.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            let target = Some(TargetRef::Object(board.victim));
            result = board.runner.act(GameAction::ChooseTarget { target });
        }
        assert!(
            matches!(
                board.runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ),
            "{own:?}: {result:?}"
        );
        assert_reversed(&board);
    }

    let mut board = board(&["Melira's Keepers", BEARS], 3);
    let (bears, victim) = (board.own[1], board.victim);
    announce(&mut board, victim, CastPaymentMode::Auto);
    assert_eq!(counter_prompt(&board), vec![bears]);
}

/// Each creature asked whether it can get the counter copies the game, and one that can
/// is enough (CR 118.3), so more creatures must not mean more copies.
#[test]
fn offering_lethal_sting_asks_one_creature_whatever_the_board() {
    let asked = |creatures: usize| {
        let board = board(&vec![BEARS; creatures], 3);
        let (actions, work) = measure_replacement_work(|| legal_actions(board.runner.state()));
        assert!(
            actions.iter().any(
                |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == board.sting)
            ),
            "{creatures} creatures: the cast must be offered"
        );
        work.pipeline_entries
    };
    let one = asked(1);
    assert!(one > 0, "the offer must reach the counter check");
    assert_eq!(asked(8), one);
}

/// CR 118.11: a cost a replacement reduces to nothing is still paid.
#[test]
fn a_counter_cost_reduced_to_nothing_is_paid() {
    let mut board = board(&["Vizier of Remedies", BEARS], 3);
    let (bears, victim) = (board.own[1], board.victim);
    announce(&mut board, victim, CastPaymentMode::Auto);
    assert!(counter_prompt(&board).contains(&bears));
    choose(&mut board, bears);
    assert_eq!(counters(&board, bears), 0);
    assert_cast(&board);
    board.runner.resolve_top();
    assert_eq!(zone(&board, victim), Zone::Graveyard);
}

/// CR 614.16: a cost is not an effect, so Doubling Season leaves it alone;
/// Vorinclex doubles every placement.
#[test]
fn a_replacement_changes_the_counters_paid() {
    for (own, expected) in [
        (&["Vorinclex, Monstrous Raider"][..], 2),
        (&["Doubling Season", BEARS], 1),
    ] {
        let mut board = board(own, 3);
        let (recipient, victim) = (board.own[own.len() - 1], board.victim);
        announce(&mut board, victim, CastPaymentMode::Auto);
        assert!(counter_prompt(&board).contains(&recipient));
        choose(&mut board, recipient);
        assert_eq!(counters(&board, recipient), expected, "{own:?}");
        assert_cast(&board);
    }
}

/// CR 616.1: two replacements ask for an order during the payment.
#[test]
fn a_replacement_order_choice_resumes_the_cast() {
    let mut paid = Vec::new();
    for index in 0..2 {
        let mut board = board(&["Vizier of Remedies", "Vorinclex, Monstrous Raider"], 3);
        let (recipient, victim) = (board.own[1], board.victim);
        announce(&mut board, victim, CastPaymentMode::Auto);
        choose(&mut board, recipient);
        assert!(
            matches!(
                board.runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P0, .. }
            ),
            "got {:?}",
            board.runner.state().waiting_for
        );
        act(&mut board, GameAction::ChooseReplacement { index });
        assert_cast(&board);
        assert!(board.runner.state().pending_cast.is_none());
        assert!(board.runner.state().players[0].mana_pool.is_empty());
        for swamp in &board.swamps {
            assert!(board.runner.state().objects[swamp].tapped);
        }
        paid.push(counters(&board, recipient));
    }
    paid.sort();
    assert_eq!(paid, vec![0, 1]);
}

/// CR 601.2g-h: mana abilities come first, so sacrificing the only creature for
/// the last mana leaves nothing to pay the counter with (CR 734.1).
#[test]
fn the_counter_cost_is_paid_after_mana_abilities() {
    for creatures in [1, 2] {
        let mut own = vec![ALTAR];
        own.extend(std::iter::repeat_n(BEARS, creatures));
        let mut board = board(&own, 2);
        let (altar, sacrificed, victim) = (board.own[0], board.own[1], board.victim);
        announce(&mut board, victim, CastPaymentMode::Manual);
        assert!(
            matches!(
                board.runner.state().waiting_for,
                WaitingFor::ManaPayment { .. }
            ),
            "got {:?}",
            board.runner.state().waiting_for
        );
        act(
            &mut board,
            GameAction::ActivateAbility {
                source_id: altar,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        while !matches!(
            board.runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ) {
            match &board.runner.state().waiting_for {
                WaitingFor::PayCost { .. } => choose(&mut board, sacrificed),
                WaitingFor::ChooseManaColor { .. } => act(
                    &mut board,
                    GameAction::ChooseManaColor {
                        choice: ManaChoice::SingleColor(ManaType::Black),
                        count: 1,
                    },
                ),
                other => panic!("unexpected prompt in the Altar's ability: {other:?}"),
            }
        }
        assert_eq!(zone(&board, sacrificed), Zone::Graveyard);
        act(&mut board, GameAction::PassPriority);
        if creatures == 1 {
            assert_reversed(&board);
        } else {
            let survivor = board.own[2];
            assert_eq!(counter_prompt(&board), vec![survivor]);
            choose(&mut board, survivor);
            assert_cast(&board);
            assert_eq!(counters(&board, survivor), 1);
        }
    }
}

#[test]
fn cancelling_at_the_counter_prompt_restores_the_mana() {
    let mut board = board(&[BEARS], 3);
    let (bears, victim) = (board.own[0], board.victim);
    announce(&mut board, victim, CastPaymentMode::Auto);
    assert_eq!(counter_prompt(&board), vec![bears]);
    act(&mut board, GameAction::CancelCast);
    assert_reversed(&board);
    for swamp in &board.swamps {
        assert!(!board.runner.state().objects[swamp].tapped);
    }
}

#[test]
fn the_creature_that_paid_can_be_the_target() {
    let mut board = board(&[BEARS], 3);
    let bears = board.own[0];
    announce(&mut board, bears, CastPaymentMode::Auto);
    choose(&mut board, bears);
    assert_eq!(counters(&board, bears), 1);
    assert_cast(&board);
    board.runner.resolve_top();
    assert_eq!(zone(&board, bears), Zone::Graveyard);
}

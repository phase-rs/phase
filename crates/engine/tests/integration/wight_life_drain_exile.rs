//! Wight — "This creature enters tapped. Life Drain — Whenever a creature
//! dealt damage by this creature this turn dies, create a tapped 2/2 black
//! Zombie creature token and exile that card." (CR 108.2b + CR 111.6).
//!
//! These tests drive combat through the real `apply()` pipeline: Wight
//! attacks, the victim blocks and dies to Wight's damage, the Life Drain
//! trigger resolves, and the resolution must exile the died creature's card —
//! never the just-created token, which is not a card — while the token enters
//! tapped.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const WIGHT: &str = "This creature enters tapped.\nLife Drain — Whenever a creature dealt damage by this creature this turn dies, create a tapped 2/2 black Zombie creature token and exile that card.";

struct WightBoard {
    wight: ObjectId,
    victim: ObjectId,
}

fn setup(blocker_pt: (i32, i32)) -> (GameRunner, WightBoard) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wight = scenario
        .add_creature_from_oracle(P0, "Wight", 3, 2, WIGHT)
        .id();
    let victim = scenario.add_vanilla(P1, blocker_pt.0, blocker_pt.1);
    let runner = scenario.build();
    (runner, WightBoard { wight, victim })
}

/// Drive from the attack declaration to the declare-blockers priority window,
/// then declare P1's block.
fn declare_block(runner: &mut GameRunner, board: &WightBoard) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(board.wight, AttackTarget::Player(P1))])
        .expect("wight attacks");
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![(board.victim, board.wight)],
                    })
                    .expect("victim blocks");
                return;
            }
            other => panic!("unexpected combat pause, got {other:?}"),
        }
    }
    panic!("never reached the declare blockers step");
}

/// Wight's 3 damage kills a 1/2 blocker while Wight survives; Life Drain
/// resolves, exiles the victim's card, and leaves one tapped 2/2 Zombie token.
#[test]
fn wight_exiles_the_creature_it_killed_and_leaves_a_tapped_token() {
    let (mut runner, board) = setup((1, 2));
    declare_block(&mut runner, &board);
    runner.pass_both_players();
    runner.combat_damage();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.victim].zone,
        Zone::Exile,
        "the creature Wight killed is exiled, not left in the graveyard"
    );
    assert_eq!(
        runner.state().objects[&board.wight].zone,
        Zone::Battlefield,
        "Wight survives blocking damage from a 1/2"
    );

    assert_single_tapped_zombie_token(&runner);
}

/// Mutual destruction: a printed 3/2 Wight trades with a 2/2 blocker; both die
/// simultaneously and Life Drain still exiles the victim and creates one tapped
/// 2/2 Zombie token.
#[test]
fn wight_exiles_victim_on_mutual_destruction() {
    let (mut runner, board) = setup((2, 2));
    declare_block(&mut runner, &board);
    runner.pass_both_players();
    runner.combat_damage();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&board.victim].zone,
        Zone::Exile,
        "the creature Wight killed is exiled even when Wight dies with it"
    );
    assert_eq!(
        runner.state().objects[&board.wight].zone,
        Zone::Graveyard,
        "printed 3/2 Wight dies to a 2/2 blocker"
    );

    assert_single_tapped_zombie_token(&runner);
}

fn assert_single_tapped_zombie_token(runner: &GameRunner) {
    let tokens: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|o| o.zone == Zone::Battlefield && o.is_token && o.controller == P0)
        .collect();
    assert_eq!(tokens.len(), 1, "exactly one token is created");
    let token = tokens[0];
    assert!(token.tapped, "the Zombie token enters tapped");
    assert_eq!(
        (
            token.power(Reader::Outside),
            token.toughness(Reader::Outside)
        ),
        (Some(2), Some(2)),
        "the token is 2/2"
    );
    assert!(
        token.card_types.subtypes.iter().any(|s| s == "Zombie"),
        "the token is a Zombie: {:?}",
        token.card_types.subtypes
    );
}

//! Within Range — "each opponent loses life equal to the number of creatures
//! attacking them".
//!
//! Verbatim Oracle text (MTGJSON, Scryfall):
//!
//! > When this enchantment enters, create two 1/1 red Warrior creature tokens.
//! > Whenever you attack, each opponent loses life equal to the number of
//! > creatures attacking them.
//!
//! "Them" is the opponent the "each opponent" iteration names, so the count is
//! taken separately for each opponent (CR 608.2c), when the effect is applied
//! (CR 608.2h). Only a player, a planeswalker, or a battle can be attacked
//! (CR 506.3), and each attacker is announced as attacking exactly one of them
//! (CR 508.1b), so a creature attacking an opponent's planeswalker is not
//! attacking that opponent (CR 802.4a draws the same line).

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AttackDefenderMatch, ControllerRef, Effect, FilterProp, PlayerFilter, QuantityExpr,
    QuantityRef, TargetFilter,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const WITHIN_RANGE: &str = "When this enchantment enters, create two 1/1 red Warrior creature tokens.\n\
     Whenever you attack, each opponent loses life equal to the number of creatures attacking them.";

/// The amount is a count of creatures attacking the iterated opponent
/// directly, under an "each opponent" player scope.
///
/// Revert-failing: at base the whole clause is `Effect::Unimplemented`
/// (`unparsed_quantity`), so no `LoseLife` is found.
#[test]
fn within_range_parses_per_opponent_direct_attacker_count() {
    let parsed = parse_oracle_text(
        WITHIN_RANGE,
        "Within Range",
        &[],
        &["Enchantment".to_string()],
        &[],
    );

    assert!(
        parsed.triggers.iter().any(|trigger| trigger
            .execute
            .as_deref()
            .is_some_and(|execute| matches!(&*execute.effect, Effect::Token { .. }))),
        "reach guard: the ETB Warrior token trigger parses: {parsed:#?}"
    );

    let lose_life = parsed
        .triggers
        .iter()
        .filter_map(|trigger| trigger.execute.as_deref())
        .find(|execute| matches!(&*execute.effect, Effect::LoseLife { .. }))
        .unwrap_or_else(|| panic!("the attack trigger lowers to LoseLife: {parsed:#?}"));
    assert_eq!(lose_life.player_scope, Some(PlayerFilter::Opponent));

    let Effect::LoseLife {
        amount: QuantityExpr::Ref {
            qty: QuantityRef::ObjectCount { filter },
        },
        ..
    } = &*lose_life.effect
    else {
        panic!(
            "the amount must be a creature count, got {:?}",
            lose_life.effect
        );
    };
    let TargetFilter::Typed(typed) = filter else {
        panic!("expected a Typed count filter, got {filter:?}");
    };
    assert_eq!(
        typed.properties,
        vec![FilterProp::Attacking {
            scope: AttackDefenderMatch::DirectPlayer,
            defender: Some(ControllerRef::ScopedPlayer),
        }]
    );
}

struct Board {
    runner: GameRunner,
    attackers: Vec<ObjectId>,
    walker: ObjectId,
}

/// Four players. P0 controls Within Range and five vanilla 2/2s; P1 controls a
/// textless planeswalker.
fn board() -> Board {
    let mut scenario = GameScenario::new_n_player(4, 71);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Within Range", WITHIN_RANGE);
    let attackers = (0..5)
        .map(|i| scenario.add_creature(P0, &format!("Bear {i}"), 2, 2).id())
        .collect();
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Test Walker", "Jace", 20, "")
        .id();
    Board {
        runner: scenario.build(),
        attackers,
        walker,
    }
}

fn lives(runner: &GameRunner) -> [i32; 4] {
    [P0, P1, P2, P3].map(|player| runner.life(player))
}

/// Declares the attacks, checks the single "Whenever you attack" firing
/// (CR 508.3d), resolves it, and returns each player's life change.
fn life_deltas(mut runner: GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> [i32; 4] {
    let before = lives(&runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("DeclareAttackers should succeed");
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach guard: \"Whenever you attack\" fires once; stack={:?}",
        runner.stack_names()
    );
    runner.advance_until_stack_empty();
    let after = lives(&runner);
    [0, 1, 2, 3].map(|i| after[i] - before[i])
}

/// Each opponent loses life equal to the creatures attacking that opponent
/// — 3 for P1, 1 for P2, 0 for the unattacked P3 — in one resolution.
///
/// Revert-failing: at base every delta is 0. A shared count (4 for everyone)
/// or a binding to the controller fails the P1 and P2 assertions.
#[test]
fn within_range_drains_each_opponent_by_their_own_attackers() {
    let Board {
        runner, attackers, ..
    } = board();
    let deltas = life_deltas(
        runner,
        &[
            (attackers[0], AttackTarget::Player(P1)),
            (attackers[1], AttackTarget::Player(P1)),
            (attackers[2], AttackTarget::Player(P1)),
            (attackers[3], AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(deltas, [0, -3, -1, 0]);
}

/// A creature attacking P1's planeswalker is not attacking P1
/// (CR 506.3 + CR 508.1b + CR 802.4a).
///
/// Revert-failing: at base every delta is 0; a defending-side reading counts
/// the planeswalker attacker and gives P1 -4.
#[test]
fn within_range_ignores_creatures_attacking_a_planeswalker() {
    let Board {
        runner,
        attackers,
        walker,
    } = board();
    let deltas = life_deltas(
        runner,
        &[
            (attackers[0], AttackTarget::Player(P1)),
            (attackers[1], AttackTarget::Player(P1)),
            (attackers[2], AttackTarget::Player(P1)),
            (attackers[3], AttackTarget::Player(P2)),
            (attackers[4], AttackTarget::Planeswalker(walker)),
        ],
    );
    assert_eq!(deltas, [0, -3, -1, 0]);
}

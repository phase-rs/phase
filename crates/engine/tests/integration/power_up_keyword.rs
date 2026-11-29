//! Runtime pipeline tests for the Power-up keyword mechanic (MSH/MSC).
//!
//! Power-up is a keyword-labeled activated ability (like Exhaust): `Power-up —
//! {cost}: {effect}`, activatable only once per game, with its activation cost's
//! generic reduced by the source's mana value if it entered this turn. These
//! tests drive the real parse→activation pipeline (`add_creature_from_oracle`
//! re-parses the Oracle text with the new parser; `GameRunner` drives `apply()`),
//! and each carries a revert-failing assertion (not an AST-shape assertion).
//!
//! CR 602.5b: activate only once. CR 602.2b + CR 601.2f + CR 302.6: cost
//! reduced by source MV if it entered this turn. CR 106.6: tag-scoped mana
//! spend restriction (Quinjet). CR 500.7 + CR 514.2: Kang's extra-turn
//! power-up prohibition. CR 603.2c: Marvel Boy's dual-condition trigger
//! fires once for each event.

use engine::game::engine::EngineError;
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityTag, GameRestriction, ProhibitedActivity, RestrictionExpiry};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::mana::{ManaCost, ManaCostShard, ManaRestriction, ManaType, ManaUnit};
use engine::types::phase::Phase;

use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ExtraTurnId, ObjectId};
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

/// CR 602.5c: the activation counter is keyed by the resolved acquisition
/// (provenance stamp + rules text + body fingerprint), not the index —
/// derived through the production constructor so the fingerprint matches.
fn usage_key(
    state: &engine::types::game_state::GameState,
    id: ObjectId,
    idx: usize,
) -> engine::types::game_state::AbilityUsageKey {
    engine::game::restrictions::ability_usage_key(state, id, idx)
        .expect("the tested slot resolves through the activation lookup")
}

/// Locate the index of the (only) power-up-tagged ability on `object`.
fn power_up_index(runner: &GameRunner, object: ObjectId) -> usize {
    runner.state().objects[&object]
        .abilities
        .iter()
        .position(|a| a.ability_tag == Some(AbilityTag::PowerUp))
        .expect("object must have a power-up-tagged ability (parser produced the tag)")
}

fn p1p1_on(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Replace `player`'s mana pool with `n` colorless units (no restrictions).
fn refill_colorless(runner: &mut GameRunner, player: PlayerId, n: usize) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    pool.clear();
    for _ in 0..n {
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

// ---------------------------------------------------------------------------
// 1. Parses as a tagged activated ability + once-per-game enforcement.
// ---------------------------------------------------------------------------

/// CR 602.5b: a power-up ability may be activated only once per GAME. Activate a
/// power-up, then attempt it again on a later turn → illegal.
///
/// Revert-failing assertion: the second `ActivateAbility` returns `Err`, and
/// `activated_abilities_this_game` stays at 1. If the `OnlyOnce` push the parser
/// adds is reverted, the ability is unrestricted and the second activation
/// succeeds. (Per-turn `OnlyOnceEachTurn` would reset across turns; this is per
/// game, so the later-turn retry is still rejected.)
#[test]
fn power_up_activates_only_once_per_game() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hero = scenario
        .add_creature_from_oracle(
            P0,
            "Power Hero",
            3,
            3,
            "Power-up — {2}: Put two +1/+1 counters on Power Hero.",
        )
        .id();

    let mut runner = scenario.build();
    let idx = power_up_index(&runner, hero);

    refill_colorless(&mut runner, P0, 6);
    runner.activate(hero, idx).resolve();
    assert!(
        p1p1_on(&runner, hero) >= 2,
        "first power-up activation must land two +1/+1 counters"
    );
    assert_eq!(
        runner
            .state()
            .activated_abilities_this_game
            .get(&usage_key(runner.state(), hero, idx))
            .copied(),
        Some(1),
        "the per-game activation counter must record exactly one activation"
    );

    // Advance through to a later turn (passing priority crosses turn boundaries),
    // so a per-turn limit would have reset.
    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_to_phase(Phase::PreCombatMain);
    refill_colorless(&mut runner, P0, 6);

    let retry = runner.act(GameAction::ActivateAbility {
        source_id: hero,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        retry.is_err(),
        "a second power-up activation on a later turn must be illegal (once per game)"
    );
    assert_eq!(
        runner
            .state()
            .activated_abilities_this_game
            .get(&usage_key(runner.state(), hero, idx))
            .copied(),
        Some(1),
        "the per-game counter must remain 1 after the rejected second activation"
    );
}

/// Sibling/negative: a plain `Activate only once each turn` ability (no power-up
/// tag) DOES reset across turns. Proves the per-game limit is specific to the
/// `OnlyOnce` restriction the power-up parser pushes, not a global change.
#[test]
fn once_each_turn_ability_resets_across_turns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let pinger = scenario
        .add_creature_from_oracle(
            P0,
            "Each-Turn Pinger",
            2,
            2,
            "{2}: Put a +1/+1 counter on Each-Turn Pinger. Activate only once each turn.",
        )
        .id();

    let mut runner = scenario.build();
    let idx = pinger_index(&runner, pinger);

    refill_colorless(&mut runner, P0, 4);
    runner.activate(pinger, idx).resolve();
    let after_first = p1p1_on(&runner, pinger);
    assert!(after_first >= 1, "first activation lands a counter");

    // A second activation on the SAME turn is rejected (once each turn).
    refill_colorless(&mut runner, P0, 4);
    let same_turn = runner.act(GameAction::ActivateAbility {
        source_id: pinger,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        same_turn.is_err(),
        "a once-each-turn ability cannot be activated twice in the same turn"
    );

    // Simulate the per-turn reset that `start_next_turn` performs at a turn
    // change (clearing `activated_abilities_this_turn`). P0 remains active and
    // holds priority, so the retry exercises only the per-turn-limit reset — a
    // per-game `OnlyOnce` ability would still be rejected after this reset.
    runner.state_mut().activated_abilities_this_turn.clear();
    refill_colorless(&mut runner, P0, 4);

    let retry = runner.act(GameAction::ActivateAbility {
        source_id: pinger,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        retry.is_ok(),
        "a once-each-turn ability must be activatable again after the per-turn counter resets"
    );
}

fn pinger_index(runner: &GameRunner, object: ObjectId) -> usize {
    use engine::types::ability::ActivationRestriction;
    runner.state().objects[&object]
        .abilities
        .iter()
        .position(|a| {
            a.activation_restrictions
                .contains(&ActivationRestriction::OnlyOnceEachTurn)
        })
        .expect("must have a once-each-turn ability")
}

// ---------------------------------------------------------------------------
// 2. Entered-this-turn cost reduction (M3) — reduce generic by source MV.
// ---------------------------------------------------------------------------

/// CR 602.2b + CR 601.2f + CR 302.6: the power-up cost's generic is reduced by
/// the source's mana value when it entered this turn. A creature with printed
/// mana value 3 reduces a `{3}` power-up to `{0}` the entering turn.
///
/// Revert-failing assertion: with ZERO mana funded, the activation SUCCEEDS the
/// entering turn (cost reduced to {0}) and lands its counters. If the
/// `cost_reduction` field the parser sets is reverted, {3} is not reduced and
/// the zero-mana activation fails.
#[test]
fn power_up_cost_reduced_by_source_mana_value_when_entered_this_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Printed mana value 3 ({1}{R}{R}); power-up costs {3}.
    let hulk = scenario
        .add_creature_from_oracle(
            P0,
            "Mini Hulk",
            4,
            4,
            "Power-up — {3}: Put three +1/+1 counters on Mini Hulk.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 1,
        })
        .id();

    let mut runner = scenario.build();
    // Mark the creature as having entered THIS turn so the reduction gate holds.
    let this_turn = runner.state().turn_number;
    runner
        .state_mut()
        .objects
        .get_mut(&hulk)
        .unwrap()
        .entered_battlefield_turn = Some(this_turn);

    let idx = power_up_index(&runner, hulk);
    // Fund ZERO mana — the activation can only succeed if {3} is reduced to {0}.
    runner.state_mut().players[P0.0 as usize].mana_pool.clear();

    runner.activate(hulk, idx).resolve();
    assert!(
        p1p1_on(&runner, hulk) >= 3,
        "power-up entering this turn must be free (cost reduced by MV 3 → {{0}}); \
         the zero-mana activation must land its three counters"
    );
}

/// Negative: a power-up source that entered a PRIOR turn gets NO reduction, so a
/// zero-mana activation of a `{3}` power-up is rejected. Proves the reduction is
/// gated on `SourceEnteredThisTurn`, not unconditional.
#[test]
fn power_up_cost_not_reduced_when_entered_prior_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hulk = scenario
        .add_creature_from_oracle(
            P0,
            "Old Hulk",
            4,
            4,
            "Power-up — {3}: Put three +1/+1 counters on Old Hulk.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 1,
        })
        .id();

    let mut runner = scenario.build();
    // `add_creature` already set entered_battlefield_turn to a PRIOR turn; with
    // zero mana the unreduced {3} cost cannot be paid.
    runner.state_mut().players[P0.0 as usize].mana_pool.clear();
    let idx = power_up_index(&runner, hulk);

    let attempt = runner.act(GameAction::ActivateAbility {
        source_id: hulk,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        attempt.is_err(),
        "a power-up that entered a prior turn gets no reduction; a zero-mana {{3}} \
         activation must be rejected"
    );
    assert_eq!(
        p1p1_on(&runner, hulk),
        0,
        "no counters land when the unreduced power-up cost is unaffordable"
    );
}

// ---------------------------------------------------------------------------
// 3. Hulk static — reduces OTHER controlled power-up abilities by {3}.
// ---------------------------------------------------------------------------

/// CR 601.2f: Hulk's static reduces the power-up activation cost of OTHER
/// creatures you control by {3}; it does NOT reduce Hulk's own (the "other"
/// self-exclusion).
///
/// Revert-failing assertion: with exactly {3} funded, the OTHER creature's `{6}`
/// power-up (reduced to {3}) is affordable and lands counters; remove Hulk and
/// the same {3} no longer covers the unreduced {6}. The "Hulk's own unaffected"
/// sibling is asserted by funding only {3} for Hulk's own {6} power-up → rejected.
#[test]
fn hulk_static_reduces_other_power_up_abilities() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hulk = scenario
        .add_creature_from_oracle(
            P0,
            "Gamma Hulk",
            5,
            5,
            "Power-up abilities of other creatures you control cost {3} less to activate.\n\
             Power-up — {6}: Put five +1/+1 counters on Gamma Hulk.",
        )
        .id();
    let ally = scenario
        .add_creature_from_oracle(
            P0,
            "Ally Hero",
            2,
            2,
            "Power-up — {6}: Put two +1/+1 counters on Ally Hero.",
        )
        .id();

    let mut runner = scenario.build();
    let ally_idx = power_up_index(&runner, ally);

    // Fund exactly {3}: only affordable if Hulk's static reduces the ally's {6}
    // power-up by 3.
    refill_colorless(&mut runner, P0, 3);
    runner.activate(ally, ally_idx).resolve();
    assert!(
        p1p1_on(&runner, ally) >= 2,
        "Hulk's static must reduce the ally's {{6}} power-up to {{3}}, making it affordable"
    );

    // Hulk's OWN power-up is NOT reduced ("other"): with only {3}, the {6} is
    // unaffordable.
    let hulk_idx = power_up_index(&runner, hulk);
    refill_colorless(&mut runner, P0, 3);
    let own = runner.act(GameAction::ActivateAbility {
        source_id: hulk,
        ability_index: hulk_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        own.is_err(),
        "Hulk's static excludes itself (\"other\"); its own {{6}} power-up is not reduced"
    );
}

/// Revert anchor for the static: with NO Hulk on the battlefield, the ally's
/// {6} power-up is unaffordable at {3}. Proves the reduction comes from the
/// static, not a baseline change.
#[test]
fn power_up_without_hulk_static_is_not_reduced() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let ally = scenario
        .add_creature_from_oracle(
            P0,
            "Lone Hero",
            2,
            2,
            "Power-up — {6}: Put two +1/+1 counters on Lone Hero.",
        )
        .id();

    let mut runner = scenario.build();
    let idx = power_up_index(&runner, ally);
    refill_colorless(&mut runner, P0, 3);

    let attempt = runner.act(GameAction::ActivateAbility {
        source_id: ally,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        attempt.is_err(),
        "without Hulk's static, the {{6}} power-up is not reduced and {{3}} is insufficient"
    );
}

// ---------------------------------------------------------------------------
// 4. Wonder Man static — raises the per-game power-up limit to 2.
// ---------------------------------------------------------------------------

/// CR 602.5b: Wonder Man's static lets each power-up ability of
/// permanents you control be activated an ADDITIONAL time (per game cap 2).
///
/// Revert-failing assertion: with Wonder Man present, the ally activates its
/// power-up TWICE; the third is illegal. Without the `effective_activation_limit_per_game`
/// change (the `OnlyOnce` arm reverting to `== 0`), the second activation would
/// already be rejected.
#[test]
fn wonder_man_static_raises_power_up_limit_to_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _wonder = scenario
        .add_creature_from_oracle(
            P0,
            "Wonder Hero",
            4,
            4,
            "Each power-up ability of permanents you control can be activated an additional time.",
        )
        .id();
    let ally = scenario
        .add_creature_from_oracle(
            P0,
            "Buddy Hero",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Buddy Hero.",
        )
        .id();

    let mut runner = scenario.build();
    let idx = power_up_index(&runner, ally);

    refill_colorless(&mut runner, P0, 2);
    runner.activate(ally, idx).resolve();
    refill_colorless(&mut runner, P0, 2);
    // Second activation is legal because Wonder Man raised the cap to 2.
    let second = runner.act(GameAction::ActivateAbility {
        source_id: ally,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        second.is_ok(),
        "Wonder Man raises the per-game power-up cap to 2; the second activation must be legal"
    );
    runner.advance_until_stack_empty();

    refill_colorless(&mut runner, P0, 2);
    // Third activation exceeds the cap of 2.
    let third = runner.act(GameAction::ActivateAbility {
        source_id: ally,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        third.is_err(),
        "the third power-up activation exceeds the raised cap of 2"
    );
}

/// Negative: Wonder Man's static keys on the "power-up" tag, so it does NOT
/// raise the limit of a non-power-up `OnlyOnce` ability.
#[test]
fn wonder_man_does_not_raise_non_power_up_once_limit() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let _wonder = scenario
        .add_creature_from_oracle(
            P0,
            "Wonder Hero",
            4,
            4,
            "Each power-up ability of permanents you control can be activated an additional time.",
        )
        .id();
    // A non-power-up "activate only once" ability (e.g. an Exhaust-style line).
    let other = scenario
        .add_creature_from_oracle(
            P0,
            "Exhaust Hero",
            2,
            2,
            "Exhaust — {1}: Put a +1/+1 counter on Exhaust Hero.",
        )
        .id();

    let mut runner = scenario.build();
    use engine::types::ability::ActivationRestriction;
    let idx = runner.state().objects[&other]
        .abilities
        .iter()
        .position(|a| {
            a.ability_tag == Some(AbilityTag::Exhaust)
                && a.activation_restrictions
                    .contains(&ActivationRestriction::OnlyOnce)
        })
        .expect("must have an exhaust OnlyOnce ability");

    refill_colorless(&mut runner, P0, 2);
    runner.activate(other, idx).resolve();
    refill_colorless(&mut runner, P0, 2);

    let second = runner.act(GameAction::ActivateAbility {
        source_id: other,
        ability_index: idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        second.is_err(),
        "Wonder Man's power-up-tagged static must not raise an exhaust OnlyOnce limit"
    );
}

// ---------------------------------------------------------------------------
// 5. Quinjet mana restriction (M4/M5) — tag-scoped spend gate.
// ---------------------------------------------------------------------------

/// CR 106.6: mana with `OnlyForTaggedActivation(PowerUp)` pays a power-up
/// activation but is rejected for a non-power-up activation. This drives the
/// REAL activation pipeline (the threaded `PaymentContext::Activation.ability_tag`),
/// not just `restriction.allows(...)`.
///
/// Revert-failing assertion: with ONLY tagged mana in the pool, the power-up
/// activation succeeds (mana consumed, counter lands) but the non-power-up
/// activation is rejected. If the tag threading through `pay_ability_mana_cost*`
/// is reverted, the context tag is lost and the restricted mana would (wrongly)
/// pay the non-power-up activation too.
#[test]
fn tagged_mana_pays_power_up_but_not_other_activations() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let hero = scenario
        .add_creature_from_oracle(
            P0,
            "Restricted Hero",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Restricted Hero.",
        )
        .id();
    // A non-power-up activated ability funded by the same restricted mana.
    let other = scenario
        .add_creature_from_oracle(
            P0,
            "Plain Pinger",
            2,
            2,
            "{1}: Put a +1/+1 counter on Plain Pinger.",
        )
        .id();

    let mut runner = scenario.build();
    let power_idx = power_up_index(&runner, hero);

    // The non-power-up activated ability index (no tag).
    let other_idx = runner.state().objects[&other]
        .abilities
        .iter()
        .position(|a| a.ability_tag.is_none() && a.cost.is_some())
        .expect("plain pinger must have an untagged activated ability");

    // Try to pay the non-power-up activation with ONLY power-up-restricted mana →
    // rejected (the {R}{R} can't pay it).
    set_tagged_mana(&mut runner, P0, 1);
    let other_attempt = runner.act(GameAction::ActivateAbility {
        source_id: other,
        ability_index: other_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        other_attempt.is_err(),
        "power-up-restricted mana must not pay a non-power-up activation"
    );

    // The same restricted mana DOES pay the power-up activation.
    set_tagged_mana(&mut runner, P0, 1);
    runner.activate(hero, power_idx).resolve();
    assert!(
        p1p1_on(&runner, hero) >= 1,
        "power-up-restricted mana must pay the power-up activation and land a counter"
    );
}

fn set_tagged_mana(runner: &mut GameRunner, player: PlayerId, n: usize) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    pool.clear();
    for _ in 0..n {
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![ManaRestriction::OnlyForTaggedActivation(
                AbilityTag::PowerUp,
            )],
        ));
    }
}

// ---------------------------------------------------------------------------
// 6. Marvel Boy trigger — fires on power-up activation only.
// ---------------------------------------------------------------------------

/// CR 602.1 + CR 603.2c: "whenever you activate a power-up ability" triggers
/// once for each qualifying activation event.
///
/// Revert-failing assertion: activating a power-up ability puts a +1/+1 counter
/// on Marvel Boy; activating a NON-power-up ability does not. If the trigger
/// registry entry is reverted, Marvel Boy is marked unsupported before play.
#[test]
fn marvel_boy_triggers_only_on_power_up_activation() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let marvel = scenario
        .add_creature_from_oracle(
            P0,
            "Marvel Boy",
            2,
            2,
            "Whenever another creature you control enters and whenever you activate a power-up ability, put a +1/+1 counter on Marvel Boy.",
        )
        .id();
    let hero = scenario
        .add_creature_from_oracle(
            P0,
            "Counter Hero",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Counter Hero.",
        )
        .id();
    let plain = scenario
        .add_creature_from_oracle(
            P0,
            "Plain Hero",
            2,
            2,
            "{1}: Put a +1/+1 counter on Plain Hero.",
        )
        .id();

    let mut runner = scenario.build();

    assert!(
        !runner.state().objects[&marvel].has_unimplemented_mechanics(),
        "the production Marvel Boy Oracle must be fully supported"
    );
    let before = p1p1_on(&runner, marvel);

    // Activate the NON-power-up ability first: must NOT trigger Marvel Boy.
    let plain_idx = runner.state().objects[&plain]
        .abilities
        .iter()
        .position(|a| a.ability_tag.is_none() && a.cost.is_some())
        .expect("plain hero has an untagged activated ability");
    refill_colorless(&mut runner, P0, 1);
    runner.activate(plain, plain_idx).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        p1p1_on(&runner, marvel),
        before,
        "a non-power-up activation must NOT trigger Marvel Boy"
    );

    // Activate the power-up ability: Marvel Boy gains a counter.
    let power_idx = power_up_index(&runner, hero);
    refill_colorless(&mut runner, P0, 1);
    runner.activate(hero, power_idx).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        p1p1_on(&runner, marvel),
        before + 1,
        "CR 603.2c: one power-up activation event must trigger Marvel Boy exactly once"
    );
}

// ---------------------------------------------------------------------------
// 7. Kang prohibition (B1/B2) — blocks power-up throughout the extra turn.
// ---------------------------------------------------------------------------

/// Drive the real apply()/turn pipeline forward until the active player reaches
/// `Phase::PreCombatMain` of turn number `target_turn`, declaring no
/// attackers/blockers when combat opens. Crossing turns this way runs the
/// turn-start arming (turns.rs::begin_next_turn converts `UntilEndOfNextTurnOf`
/// → `EndOfTurn`) and the cleanup-step prune exactly as in production.
fn advance_to_main_of_turn(runner: &mut GameRunner, target_turn: u32) {
    for _ in 0..400 {
        if runner.state().turn_number >= target_turn
            && runner.state().phase == Phase::PreCombatMain
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                if runner.act(GameAction::PassPriority).is_err() {
                    break;
                }
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers while advancing turns");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers while advancing turns");
            }
            other => panic!(
                "unexpected prompt advancing to turn {target_turn}: {other:?} \
                 (phase={:?}, turn={})",
                runner.state().phase,
                runner.state().turn_number,
            ),
        }
    }
    panic!(
        "failed to reach PreCombatMain of turn {target_turn} (now turn {}, phase {:?})",
        runner.state().turn_number,
        runner.state().phase,
    );
}

/// CR 500.7 + CR 514.2 + CR 602.5: the synthetic extra-turn source's "during
/// that turn, power-up abilities can't be activated" scopes the prohibition to
/// the GRANTED EXTRA TURN ONLY. The restriction is bound
/// (`UntilEndOfGrantedTurn`) to the extra turn the same resolution granted when
/// the synthetic source resolves on turn N; it stays DORMANT for the rest
/// of turn N (the bound id is not the turn in progress), blocks power-up
/// throughout that granted turn, then is pruned at its cleanup.
///
/// This drives the full resolve→extra-turn→post-extra-turn pipeline. Discriminating
/// (revert-failing) assertion: on the CREATION turn a controller-side power-up
/// ability is STILL LEGAL — under the buggy "active on creation turn" reading
/// (expiry discarded in `is_blocked_by_cant_activate_abilities`) it would be
/// wrongly rejected. The extra-turn block and post-extra-turn expiry confirm the
/// arming/pruning lifecycle.
#[test]
fn kang_prohibits_power_up_during_extra_turn_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Synthetic: no printed card is needed for this lifecycle check; the printed Kang witnesses are the two tests below.
    let source = scenario
        .add_creature_from_oracle(
            P0,
            "Synthetic Extra-Turn Source",
            3,
            3,
            "Power-up — {1}: Put a +1/+1 counter on this creature. Take an extra turn after this one. \
             During that turn, power-up abilities can't be activated.",
        )
        .id();
    // `hero` exercises the creation-turn dormancy (activated on turn N); `hero2`
    // is reserved (never consumed) so the extra-turn block and post-expiry
    // legality are caused by the prohibition alone, not the once-per-game limit.
    let hero = scenario
        .add_creature_from_oracle(
            P0,
            "Extra Hero",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Extra Hero.",
        )
        .id();
    let hero2 = scenario
        .add_creature_from_oracle(
            P0,
            "Reserve Hero",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Reserve Hero.",
        )
        .id();
    // Untagged ability — must stay legal even while the power-up prohibition is
    // armed (only_tag scoping).
    let plain = scenario
        .add_creature_from_oracle(
            P0,
            "Plain Hero",
            2,
            2,
            "{1}: Put a +1/+1 counter on Plain Hero.",
        )
        .id();

    // CR 104.3c / 704.5c: stock both libraries so neither player decks out (and
    // ends the game) while this test advances P0 through the synthetic source's
    // granted extra turn and on to P0's following turn — the multi-turn advance
    // crosses several draw steps, which would otherwise trigger a draw-from-empty
    // loss before the post-expiry assertion is reached.
    for _ in 0..10 {
        scenario.add_card_to_library_top(P0, "Forest");
        scenario.add_card_to_library_top(P1, "Forest");
    }

    let mut runner = scenario.build();
    assert_eq!(
        runner.state().active_player,
        P0,
        "the synthetic source's controller must be the active player for the \
         extra-turn test"
    );
    let source_idx = power_up_index(&runner, source);

    refill_colorless(&mut runner, P0, 1);
    runner.activate(source, source_idx).resolve();
    runner.advance_until_stack_empty();

    let creation_turn = runner.state().turn_number;

    // The synthetic source granted P0 an extra turn and added a power-up-scoped
    // prohibition bound to that turn.
    assert!(
        runner.state().extra_turns.iter().any(|et| et.player == P0),
        "the synthetic source must grant its controller an extra turn"
    );
    let granted_id = runner.state().extra_turns[0].id;
    let prohibition_is_bound = runner.state().restrictions.iter().any(|r| {
        matches!(
            r,
            GameRestriction::ProhibitActivity {
                activity: ProhibitedActivity::ActivateAbilities {
                    only_tag: Some(AbilityTag::PowerUp),
                    ..
                },
                expiry: RestrictionExpiry::UntilEndOfGrantedTurn { turn },
                ..
            } if *turn == granted_id
        )
    });
    assert!(
        prohibition_is_bound,
        "the synthetic source must bind its power-up prohibition to the extra \
         turn this resolution granted (UntilEndOfGrantedTurn), not to a \
         turn-start marker"
    );

    // === Step 1 (revert-failing): on the creation turn the prohibition is
    // DORMANT, so a controller-side power-up ability is STILL LEGAL. The buggy
    // reading (expiry discarded) would reject this.
    let hero_idx = power_up_index(&runner, hero);
    refill_colorless(&mut runner, P0, 1);
    let creation_turn_attempt = runner.act(GameAction::ActivateAbility {
        source_id: hero,
        ability_index: hero_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        creation_turn_attempt.is_ok(),
        "power-up must remain legal on the CREATION turn — the synthetic \
         source's prohibition is scoped to the extra turn only (bound to that \
         turn, not yet in force)"
    );
    runner.advance_until_stack_empty();

    // === Step 2: enter the granted extra turn (N+1). Its start makes the bound
    // window hold; power-up is now BLOCKED throughout.
    advance_to_main_of_turn(&mut runner, creation_turn + 1);
    assert_eq!(
        runner.state().active_player,
        P0,
        "the turn after the synthetic source's must be P0's granted extra turn"
    );
    let hero2_idx = power_up_index(&runner, hero2);
    refill_colorless(&mut runner, P0, 1);
    let extra_turn_attempt = runner.act(GameAction::ActivateAbility {
        source_id: hero2,
        ability_index: hero2_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        extra_turn_attempt.is_err(),
        "power-up must be blocked during the granted extra turn (prohibition armed)"
    );

    // Sibling/negative: an untagged ability is unaffected by the power-up-only
    // prohibition, even while it is armed during the extra turn.
    let plain_idx = runner.state().objects[&plain]
        .abilities
        .iter()
        .position(|a| a.ability_tag.is_none() && a.cost.is_some())
        .expect("plain hero has an untagged ability");
    refill_colorless(&mut runner, P0, 1);
    let plain_attempt = runner.act(GameAction::ActivateAbility {
        source_id: plain,
        ability_index: plain_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        plain_attempt.is_ok(),
        "a non-power-up activation must remain legal under a power-up-only prohibition"
    );
    runner.advance_until_stack_empty();

    // === Step 3: the prohibition is pruned at the extra turn's cleanup. By P0's
    // next turn (N+3) it has expired and power-up is legal again.
    advance_to_main_of_turn(&mut runner, creation_turn + 3);
    assert_eq!(
        runner.state().active_player,
        P0,
        "should be back on a P0 turn two turns after the extra turn"
    );
    let prohibition_remains = runner.state().restrictions.iter().any(|r| {
        matches!(
            r,
            GameRestriction::ProhibitActivity {
                activity: ProhibitedActivity::ActivateAbilities {
                    only_tag: Some(AbilityTag::PowerUp),
                    ..
                },
                ..
            }
        )
    });
    assert!(
        !prohibition_remains,
        "the power-up prohibition must be pruned at the extra turn's cleanup"
    );
    refill_colorless(&mut runner, P0, 1);
    let post_expiry_attempt = runner.act(GameAction::ActivateAbility {
        source_id: hero2,
        ability_index: hero2_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        post_expiry_attempt.is_ok(),
        "power-up must be legal again once the synthetic source's prohibition \
         has expired"
    );
}

// ---------------------------------------------------------------------------
// 8. Kang's "that turn" window — bound-turn and skipped-turn witnesses.
// ---------------------------------------------------------------------------

/// Printed Oracle text of the extra-turn skipper used by the skipped-turn
/// witness (the same text the All in Good Time tests use).
const UGINS_NEXUS: &str = "If a player would begin an extra turn, that player skips that turn instead.\nIf Ugin's Nexus would be put into a graveyard from the battlefield, instead exile it and take an extra turn after this one.";

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// Replace `player`'s mana pool with `blue` blue and `colorless` colorless units.
fn refill_mana(runner: &mut GameRunner, player: PlayerId, blue: usize, colorless: usize) {
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    pool.clear();
    for _ in 0..blue {
        pool.add(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    }
    for _ in 0..colorless {
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

/// Every installed `UntilEndOfGrantedTurn` restriction's bound turn identity.
fn granted_turn_restriction_ids(runner: &GameRunner) -> Vec<ExtraTurnId> {
    runner
        .state()
        .restrictions
        .iter()
        .filter_map(|r| match r {
            GameRestriction::ProhibitActivity {
                expiry: RestrictionExpiry::UntilEndOfGrantedTurn { turn },
                ..
            } => Some(*turn),
            _ => None,
        })
        .collect()
}

/// Pass priority to `phase`, declaring no attackers/blockers and declining any
/// Stasis upkeep `{U}` poll (its printed "sacrifice unless you pay"). Panics on
/// any other prompt so an unhandled decision fails loudly.
fn drive_to_priority(runner: &mut GameRunner, phase: Phase, what: &str) {
    for _ in 0..400 {
        if runner.state().phase == phase
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner
                .act(GameAction::PassPriority)
                .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            continue;
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::OrderTriggers { ref triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::UnlessPayment { player, .. } => {
                assert_eq!(player, P0, "{what}: the unless-payment poll belongs to P0");
                GameAction::PayUnlessCost { pay: false }
            }
            ref other => panic!(
                "{what}: unexpected prompt {other:?} in {:?} (turn {})",
                runner.state().phase,
                runner.state().turn_number,
            ),
        };
        runner
            .act(action)
            .unwrap_or_else(|err| panic!("{what}: {err:?}"));
    }
    panic!("{what}: never reached {phase:?}");
}

/// Advance to P0's next precombat main, declining Stasis's `{U}` poll.
fn advance_to_p0_main_declining_stasis(runner: &mut GameRunner, what: &str) {
    for _ in 0..8 {
        drive_to_priority(runner, Phase::End, what);
        drive_to_priority(runner, Phase::Upkeep, what);
        drive_to_priority(runner, Phase::PreCombatMain, what);
        if runner.state().active_player == P0 {
            assert_eq!(
                runner.state().phase,
                Phase::PreCombatMain,
                "{what}: reaches P0's precombat main"
            );
            return;
        }
    }
    panic!("{what}: never reached P0's precombat main");
}

/// W1 — CR 608.2c + CR 611.2a + CR 500.7: Kang's "during that turn" ban binds
/// the extra turn the SAME resolution granted (E1), not the next extra turn
/// taken. With Time Warp granting E2 later in the same turn, E2 is taken first
/// (LIFO): power-up is legal on E2, blocked on E1, and legal again after E1.
///
/// Printed cards: real Kang the Conqueror, Stasis and Time Warp
/// (`add_real_card`). Revert-to-red: the old player-untap mapping arms the ban
/// on E2 (the first extra turn), so probe A is rejected.
#[test]
fn kang_ban_binds_the_granted_turn_not_the_intervening_time_warp_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..10 {
        // Synthetic library filler (not a printed card); only here so draws do not empty the library.
        scenario.add_card_to_library_top(P0, "Library Filler");
        scenario.add_card_to_library_top(P1, "Library Filler");
    }

    let kang = scenario.add_real_card(P0, "Kang the Conqueror", Zone::Battlefield, db());
    scenario.add_real_card(P0, "Stasis", Zone::Battlefield, db());
    let warp = scenario.add_real_card(P0, "Time Warp", Zone::Hand, db());
    let probe_a = scenario
        .add_creature_from_oracle(
            P0,
            "Probe A",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Probe A.",
        )
        .id();
    let probe_b = scenario
        .add_creature_from_oracle(
            P0,
            "Probe B",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Probe B.",
        )
        .id();

    let mut runner = scenario.build();
    let kang_idx = power_up_index(&runner, kang);

    // Kang's grant (E1) is minted first; Time Warp's (E2) second.
    refill_mana(&mut runner, P0, 6, 8);
    runner.activate(kang, kang_idx).resolve();
    runner.advance_until_stack_empty();
    refill_mana(&mut runner, P0, 6, 8);
    runner.cast(warp).target_player(P0).resolve();
    runner.advance_until_stack_empty();
    let creation_turn = runner.state().turn_number;

    assert_eq!(
        runner.state().extra_turns.len(),
        2,
        "Kang and Time Warp each grant P0 an extra turn"
    );
    let e1 = runner.state().extra_turns[0].id;
    let e2 = runner.state().extra_turns[1].id;
    assert_ne!(e1, e2, "each grant mints its own turn identity");
    assert_eq!(
        granted_turn_restriction_ids(&runner),
        vec![e1],
        "Kang's ban must bind the turn Kang granted (E1)"
    );

    // E2 (Time Warp's, taken first): the ban bound to E1 is dormant.
    advance_to_p0_main_declining_stasis(&mut runner, "E2 main");
    assert_eq!(
        runner.state().turn_number,
        creation_turn + 1,
        "reach guard: the first extra turn is taken immediately after Kang's turn"
    );
    assert_eq!(
        runner.state().extra_turns.len(),
        1,
        "reach guard: E1 is still queued while E2 runs"
    );
    assert_eq!(
        runner.state().extra_turns[0].id,
        e1,
        "reach guard: the turn in progress is E2 (Time Warp's)"
    );
    let probe_a_idx = power_up_index(&runner, probe_a);
    refill_mana(&mut runner, P0, 0, 1);
    let on_e2 = runner.act(GameAction::ActivateAbility {
        source_id: probe_a,
        ability_index: probe_a_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        on_e2.is_ok(),
        "power-up is legal on the intervening granted turn (E2): {on_e2:?}"
    );
    runner.advance_until_stack_empty();

    // E1 (Kang's): the bound window is in force.
    advance_to_p0_main_declining_stasis(&mut runner, "E1 main");
    assert_eq!(
        runner.state().turn_number,
        creation_turn + 2,
        "reach guard: the second extra turn is Kang's"
    );
    assert!(
        runner.state().extra_turns.is_empty(),
        "reach guard: both grants are consumed, so E1 is the turn in progress"
    );
    let probe_b_idx = power_up_index(&runner, probe_b);
    refill_mana(&mut runner, P0, 0, 1);
    let on_e1 = runner.act(GameAction::ActivateAbility {
        source_id: probe_b,
        ability_index: probe_b_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        matches!(
            &on_e1,
            Err(EngineError::ActionNotAllowed(message))
                if message.contains("temporary effect")
        ),
        "power-up must be blocked on the bound turn by the prohibition, \
         not by mana: {on_e1:?}"
    );

    // After E1: P0's next natural main. The restriction has ended.
    advance_to_p0_main_declining_stasis(&mut runner, "post-E1 natural main");
    assert_eq!(
        runner.state().active_player,
        P0,
        "back on a natural P0 turn"
    );
    assert_eq!(
        runner.state().turn_number,
        creation_turn + 4,
        "reach guard: E2, E1 and the intervening P1 turn are behind us"
    );
    assert!(
        granted_turn_restriction_ids(&runner).is_empty(),
        "the bound prohibition ends with E1"
    );
    refill_mana(&mut runner, P0, 0, 1);
    let after_e1 = runner.act(GameAction::ActivateAbility {
        source_id: probe_b,
        ability_index: probe_b_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        after_e1.is_ok(),
        "power-up is legal again after E1 ends: {after_e1:?}"
    );
}

/// W2 — CR 614.10a + CR 500.7 + CR 611.2a: a granted extra turn skipped before
/// it begins retires its bound prohibition; it never arms on the next natural
/// turn, so power-up is legal there.
///
/// Printed cards: real Kang the Conqueror (`add_real_card`) and Ugin's Nexus's
/// printed Oracle on a battlefield artifact (its BeginTurn replacement takes the
/// `Prevented` arm). Revert-to-red: keep the restriction across the skip — it
/// stays installed (the "absent" assertion fails), and the old player-untap
/// mapping would arm it on the next real turn and reject the probe.
#[test]
fn kang_skipped_granted_turn_retires_the_ban() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..10 {
        // Synthetic library filler (not a printed card); only here so draws do not empty the library.
        scenario.add_card_to_library_top(P0, "Library Filler");
        scenario.add_card_to_library_top(P1, "Library Filler");
    }

    let kang = scenario.add_real_card(P0, "Kang the Conqueror", Zone::Battlefield, db());
    scenario.add_artifact_from_oracle(P0, "Ugin's Nexus", UGINS_NEXUS);
    let probe = scenario
        .add_creature_from_oracle(
            P0,
            "Probe",
            2,
            2,
            "Power-up — {1}: Put a +1/+1 counter on Probe.",
        )
        .id();

    let mut runner = scenario.build();
    let kang_idx = power_up_index(&runner, kang);

    refill_mana(&mut runner, P0, 6, 8);
    runner.activate(kang, kang_idx).resolve();
    runner.advance_until_stack_empty();
    let creation_turn = runner.state().turn_number;
    let creation_p0_turns = runner.state().players[P0.0 as usize].turns_taken;

    // Reach guard: one grant queued and the ban installed, bound to it.
    assert_eq!(
        runner.state().extra_turns.len(),
        1,
        "Kang grants one extra turn"
    );
    let granted = runner.state().extra_turns[0].id;
    assert_eq!(
        granted_turn_restriction_ids(&runner),
        vec![granted],
        "the ban is installed and bound to the granted turn"
    );

    // The granted turn is skipped (Ugin's Nexus), then P1's natural turn, then
    // P0's next natural main — the first P0 turn after the skip.
    advance_to_main_of_turn(&mut runner, creation_turn + 3);
    assert_eq!(
        runner.state().active_player,
        P0,
        "reach guard: back on P0's natural turn"
    );
    assert!(
        runner.state().extra_turns.is_empty(),
        "the skipped granted turn is consumed"
    );
    assert_eq!(
        runner.state().turn_number,
        creation_turn + 3,
        "reach guard: the skipped extra turn and P1's natural turn are behind us"
    );
    assert_eq!(
        runner.state().players[P0.0 as usize].turns_taken,
        creation_p0_turns + 1,
        "reach guard: the skipped granted turn never counted as a P0 turn"
    );
    assert!(
        granted_turn_restriction_ids(&runner).is_empty(),
        "the skipped turn retires its bound prohibition"
    );

    let probe_idx = power_up_index(&runner, probe);
    refill_mana(&mut runner, P0, 0, 1);
    let attempt = runner.act(GameAction::ActivateAbility {
        source_id: probe,
        ability_index: probe_idx,
        payment_mode: engine::types::game_state::CastPaymentMode::Auto,
    });
    assert!(
        attempt.is_ok(),
        "power-up is legal on the natural turn after a skipped granted turn: {attempt:?}"
    );
}

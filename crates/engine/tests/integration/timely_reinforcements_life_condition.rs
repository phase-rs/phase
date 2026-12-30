//! CR 119 + CR 102.2 + CR 102.3 + CR 109.5 + CR 608.2c + CR 608.2h + CR 810.9a:
//! Runtime regressions for `"you have more/less life than an opponent"`
//! (Timely Reinforcements, Feudkiller's Verdict; issue #13197).
//!
//! Timely Reinforcements and Feudkiller's Verdict are constructed from their
//! verbatim MTGJSON `5.3.0+20261229` Oracle text through
//! `GameScenario::add_spell_to_hand_from_oracle` and cast through the full
//! `GameRunner::cast` production pipeline.

use engine::game::game_object::GameObject;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{CastOutcome, GameScenario, P0, P1};
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Verbatim Oracle text (MTGJSON `5.3.0+20261229`).
const TIMELY_ORACLE: &str = "If you have less life than an opponent, you gain 6 life. If you control fewer creatures than an opponent, create three 1/1 white Soldier creature tokens.";

/// Verbatim Oracle text (MTGJSON `5.3.0+20261229`).
const FEUDKILLERS_VERDICT_ORACLE: &str = "You gain 10 life. Then if you have more life than an opponent, create a 5/5 white Giant Warrior creature token.";

fn timely_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::White],
        generic: 2,
    }
}

fn feudkillers_verdict_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![ManaCostShard::White, ManaCostShard::White],
        generic: 4,
    }
}

fn white_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
        .collect()
}

fn add_timely(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.with_mana_pool(player, white_mana(3));
    scenario
        .add_spell_to_hand_from_oracle(player, "Timely Reinforcements", false, TIMELY_ORACLE)
        .with_mana_cost(timely_cost())
        .id()
}

fn add_feudkillers_verdict(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.with_mana_pool(player, white_mana(6));
    scenario
        .add_spell_to_hand_from_oracle(
            player,
            "Feudkiller's Verdict",
            false,
            FEUDKILLERS_VERDICT_ORACLE,
        )
        .with_mana_cost(feudkillers_verdict_cost())
        .id()
}

fn player_life(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player must exist in game state")
        .life
}

fn set_player_life(state: &mut GameState, player: PlayerId, life: i32) {
    state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("player must exist in game state")
        .life = life;
}

fn soldier_tokens(state: &GameState, controller: PlayerId) -> Vec<&GameObject> {
    state
        .objects
        .values()
        .filter(|obj| {
            obj.zone == Zone::Battlefield
                && obj.controller == controller
                && obj.is_token
                && obj.card_types.core_types.contains(&CoreType::Creature)
                && obj.card_types.subtypes.iter().any(|s| s == "Soldier")
        })
        .collect()
}

fn giant_warrior_tokens(state: &GameState, controller: PlayerId) -> Vec<&GameObject> {
    state
        .objects
        .values()
        .filter(|obj| {
            obj.zone == Zone::Battlefield
                && obj.controller == controller
                && obj.is_token
                && obj.card_types.core_types.contains(&CoreType::Creature)
                && obj.card_types.subtypes.iter().any(|s| s == "Giant")
                && obj.card_types.subtypes.iter().any(|s| s == "Warrior")
        })
        .collect()
}

fn assert_clean_resolution(outcome: &CastOutcome, spell: ObjectId) {
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "expected Priority after resolution, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        outcome.state().stack.is_empty(),
        "expected empty stack after resolution, got {} entries",
        outcome.state().stack.len()
    );
    outcome.assert_zone(&[spell], Zone::Graveyard);
}

#[test]
fn timely_reinforcements_no_life_gain_when_ahead_still_creates_soldiers() {
    // VM-R1 — CR 119 + CR 102.2 + CR 608.2c: when the controller has more life
    // than the sole opponent (20 vs 10) and fewer creatures (0 vs 1), life gain
    // is skipped while the independent second sentence still creates three 1/1
    // white Soldier creature tokens. Reversion flips life_delta from 0 to +6.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20).with_life(P1, 10);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let spell = add_timely(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();
    assert_clean_resolution(&outcome, spell);
    outcome.assert_life_delta(P0, 0);

    let soldiers = soldier_tokens(outcome.state(), P0);
    assert_eq!(soldiers.len(), 3, "expected 3 Soldier creature tokens");
    for token in soldiers {
        assert_eq!(token.power(Reader::Outside), Some(1));
        assert_eq!(token.toughness(Reader::Outside), Some(1));
        assert!(token.color.contains(&ManaColor::White));
    }
}

#[test]
fn timely_reinforcements_life_comparison_is_strict_less_than() {
    // VM-R2 — CR 119 + CR 102.2: "less life than an opponent" is strict `<`.
    // (a) Tied at 20 vs 20 gains 0 life.
    let mut tied = GameScenario::new();
    tied.at_phase(Phase::PreCombatMain);
    tied.with_life(P0, 20).with_life(P1, 20);
    let tied_spell = add_timely(&mut tied, P0);
    let mut tied_runner = tied.build();

    let tied_outcome = tied_runner.cast(tied_spell).resolve();
    assert_clean_resolution(&tied_outcome, tied_spell);
    tied_outcome.assert_life_delta(P0, 0);
    assert!(soldier_tokens(tied_outcome.state(), P0).is_empty());

    // (b) Paired positive reach-guard: 19 vs 20 gains 6 life.
    let mut behind = GameScenario::new();
    behind.at_phase(Phase::PreCombatMain);
    behind.with_life(P0, 19).with_life(P1, 20);
    let behind_spell = add_timely(&mut behind, P0);
    let mut behind_runner = behind.build();

    let behind_outcome = behind_runner.cast(behind_spell).resolve();
    assert_clean_resolution(&behind_outcome, behind_spell);
    behind_outcome.assert_life_delta(P0, 6);
    assert!(soldier_tokens(behind_outcome.state(), P0).is_empty());
}

#[test]
fn timely_reinforcements_multiplayer_existential_opponent_life() {
    // VM-R3 — CR 119 + CR 102.1 + CR 806.1 + CR 109.5: in 3-player FFA with P0=20, P1=10,
    // P2=25 (and zero creatures on all three players so #10690 is not engaged),
    // "an opponent" is existential, so P0 < max(10, 25) = 25 is true and P0
    // gains 6 life. Using Min instead of Max would fail this assertion.
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 13197);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .with_life(P0, 20)
        .with_life(P1, 10)
        .with_life(P2, 25);
    let spell = add_timely(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();
    assert_clean_resolution(&outcome, spell);
    outcome.assert_life_delta(P0, 6);
    assert!(soldier_tokens(outcome.state(), P0).is_empty());
}

#[test]
fn timely_reinforcements_multiplayer_independent_bonuses() {
    // VM-R4 — CR 119 + CR 102.1 + CR 806.1 + CR 608.2c: in 3-player FFA, one opponent can
    // satisfy the life comparison (P1 at 25 > 20) while a different opponent
    // satisfies the creature comparison (P2 with 2 > 1); both bonuses apply.
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 13198);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .with_life(P0, 20)
        .with_life(P1, 25)
        .with_life(P2, 10);
    scenario.add_creature(P0, "Squire", 1, 2);
    scenario.add_creature(P2, "Bear A", 2, 2);
    scenario.add_creature(P2, "Bear B", 2, 2);
    let spell = add_timely(&mut scenario, P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(spell).resolve();
    assert_clean_resolution(&outcome, spell);
    outcome.assert_life_delta(P0, 6);
    assert_eq!(soldier_tokens(outcome.state(), P0).len(), 3);
}

#[test]
fn timely_reinforcements_two_headed_giant_uses_team_life_totals() {
    // VM-R5 — CR 102.3 + CR 810.9 + CR 810.9a: in Two-Headed Giant (P0+P1 vs
    // P2+P3, zero creatures on all four players so #10690 is not engaged), life
    // comparisons read each team's shared life total, not individual seats.
    // (a) Team A total 25 (P0=10, P1=15) vs Team B total 24 (P2=12, P3=12):
    //     gains 0 life even though P0's individual life 10 < P2's 12.
    let mut ahead = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 13199);
    ahead.at_phase(Phase::PreCombatMain);
    ahead
        .with_life(P0, 10)
        .with_life(P1, 15)
        .with_life(P2, 12)
        .with_life(P3, 12);
    let ahead_spell = add_timely(&mut ahead, P0);
    let mut ahead_runner = ahead.build();

    let ahead_outcome = ahead_runner.cast(ahead_spell).resolve();
    assert_clean_resolution(&ahead_outcome, ahead_spell);
    ahead_outcome.assert_life_delta(P0, 0);
    assert_eq!(team_life_total(ahead_outcome.state(), P0), 25);
    assert!(soldier_tokens(ahead_outcome.state(), P0).is_empty());

    // (b) Team A total 20 (P0=15, P1=5) vs Team B total 24 (P2=12, P3=12):
    //     gains 6 life even though P0's individual life 15 > P2's 12.
    let mut behind = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 13200);
    behind.at_phase(Phase::PreCombatMain);
    behind
        .with_life(P0, 15)
        .with_life(P1, 5)
        .with_life(P2, 12)
        .with_life(P3, 12);
    let behind_spell = add_timely(&mut behind, P0);
    let mut behind_runner = behind.build();

    let behind_outcome = behind_runner.cast(behind_spell).resolve();
    assert_clean_resolution(&behind_outcome, behind_spell);
    behind_outcome.assert_life_delta(P0, 6);
    assert_eq!(team_life_total(behind_outcome.state(), P0), 26);
    assert!(soldier_tokens(behind_outcome.state(), P0).is_empty());
}

#[test]
fn timely_reinforcements_compares_life_at_resolution_time() {
    // VM-R6 — CR 608.2h + CR 119: the life comparison is evaluated once when
    // the effect applies during resolution, not latched when the spell is cast.
    // (a) True at cast (15 < 20), mutated false while on the stack (20 vs 15):
    //     P0 stays at 20 (would be 26 if cast-time latched or fix reverted).
    let mut drops_out = GameScenario::new();
    drops_out.at_phase(Phase::PreCombatMain);
    drops_out.with_life(P0, 15).with_life(P1, 20);
    let spell_a = add_timely(&mut drops_out, P0);
    let mut runner_a = drops_out.build();

    let mut commit_a = runner_a.cast(spell_a).commit();
    set_player_life(commit_a.state_mut(), P0, 20);
    set_player_life(commit_a.state_mut(), P1, 15);
    let outcome_a = commit_a.resolve();
    assert_clean_resolution(&outcome_a, spell_a);
    assert_eq!(player_life(outcome_a.state(), P0), 20);
    assert!(soldier_tokens(outcome_a.state(), P0).is_empty());

    // (b) False at cast (20 vs 15), mutated true while on the stack (14 < 15):
    //     P0 gains 6 to reach 20 (would stay at 14 if cast-time latched).
    let mut turns_on = GameScenario::new();
    turns_on.at_phase(Phase::PreCombatMain);
    turns_on.with_life(P0, 20).with_life(P1, 15);
    let spell_b = add_timely(&mut turns_on, P0);
    let mut runner_b = turns_on.build();

    let mut commit_b = runner_b.cast(spell_b).commit();
    set_player_life(commit_b.state_mut(), P0, 14);
    set_player_life(commit_b.state_mut(), P1, 15);
    let outcome_b = commit_b.resolve();
    assert_clean_resolution(&outcome_b, spell_b);
    assert_eq!(player_life(outcome_b.state(), P0), 20);
    assert!(soldier_tokens(outcome_b.state(), P0).is_empty());
}

#[test]
fn timely_reinforcements_excludes_eliminated_opponent_life() {
    // VM-R7 — CR 102.1 + CR 806.1 + CR 104.3 + CR 104.5 + CR 800.4 + CR 119: an eliminated
    // opponent (P2 at 25 with 0 creatures) has left the game and must not
    // satisfy "an opponent" for the life comparison, while living opponent P1
    // (10 life, 2 creatures vs P0's 1 creature) still drives the 3 Soldiers.
    let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 13201);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .with_life(P0, 20)
        .with_life(P1, 10)
        .with_life(P2, 25);
    scenario.add_creature(P0, "Squire", 1, 2);
    scenario.add_creature(P1, "Bear A", 2, 2);
    scenario.add_creature(P1, "Bear B", 2, 2);
    let spell = add_timely(&mut scenario, P0);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P2)
        .expect("P2 must exist")
        .is_eliminated = true;

    let outcome = runner.cast(spell).resolve();
    assert_clean_resolution(&outcome, spell);
    outcome.assert_life_delta(P0, 0);
    assert_eq!(soldier_tokens(outcome.state(), P0).len(), 3);
}

#[test]
fn feudkillers_verdict_more_life_arm_creates_token() {
    // Sibling control — CR 119 + CR 102.2 + CR 608.2c: exercises the refactored
    // "more life than an opponent" arm end-to-end through the cast pipeline.
    // Positive case: P0 starts at 15 vs P1 at 20, gains 10 to reach 25 (> 20),
    // and creates a 5/5 white Giant Warrior creature token.
    let mut ahead = GameScenario::new();
    ahead.at_phase(Phase::PreCombatMain);
    ahead.with_life(P0, 15).with_life(P1, 20);
    let ahead_spell = add_feudkillers_verdict(&mut ahead, P0);
    let mut ahead_runner = ahead.build();

    let ahead_outcome = ahead_runner.cast(ahead_spell).resolve();
    assert_clean_resolution(&ahead_outcome, ahead_spell);
    ahead_outcome.assert_life_delta(P0, 10);
    let tokens = giant_warrior_tokens(ahead_outcome.state(), P0);
    assert_eq!(tokens.len(), 1, "expected 1 Giant Warrior token");
    assert_eq!(tokens[0].power(Reader::Outside), Some(5));
    assert_eq!(tokens[0].toughness(Reader::Outside), Some(5));
    assert!(tokens[0].color.contains(&ManaColor::White));

    // Negative case: P0 starts at 5 vs P1 at 20, gains 10 to reach 15 (<= 20),
    // and creates 0 Giant Warrior tokens.
    let mut behind = GameScenario::new();
    behind.at_phase(Phase::PreCombatMain);
    behind.with_life(P0, 5).with_life(P1, 20);
    let behind_spell = add_feudkillers_verdict(&mut behind, P0);
    let mut behind_runner = behind.build();

    let behind_outcome = behind_runner.cast(behind_spell).resolve();
    assert_clean_resolution(&behind_outcome, behind_spell);
    behind_outcome.assert_life_delta(P0, 10);
    assert!(giant_warrior_tokens(behind_outcome.state(), P0).is_empty());
}

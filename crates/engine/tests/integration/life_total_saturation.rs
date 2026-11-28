//! Life readers stay total when a life total sits near an `i32` limit
//! (issue #10416). Each board seeds the totals and drives a printed card
//! through the production pipeline, so the reader is reached the way a game
//! reaches it.

use engine::game::players::team_life_total;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PLATINUM_ANGEL: &str =
    "Flying\nYou can't lose the game and your opponents can't win the game.";
const PSYCHIC_TRANSFER: &str = "If the difference between your life total and target player's life total is 5 or less, exchange life totals with that player.";
const SERRA_ASCENDANT: &str = "Lifelink (Damage dealt by this creature also causes you to gain that much life.)\nAs long as you have 30 or more life, this creature gets +5/+5 and has flying.";

/// Casts Psychic Transfer from P0 at P1, with P1 under Platinum Angel so a
/// total at or below 0 stays in the game, and returns both final totals and
/// whether any life changed.
fn psychic_transfer_between(p0_life: i32, p1_life: i32) -> (i32, i32, bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, p0_life).with_life(P1, p1_life);
    scenario.add_creature_from_oracle(P1, "Platinum Angel", 4, 4, PLATINUM_ANGEL);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Psychic Transfer", false, PSYCHIC_TRANSFER)
        .id();
    let mut runner = scenario.build();

    let outcome = runner
        .cast(spell)
        .target_player(P1)
        .try_resolve()
        .expect("Psychic Transfer resolves");
    let state = outcome.state();
    assert!(state.stack.is_empty(), "stack: {:?}", state.stack);
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(outcome.zone_of(spell), Zone::Graveyard);
    assert!(state.players.iter().all(|player| !player.is_eliminated));
    let life_changed = outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::LifeChanged { .. }));
    (state.players[0].life, state.players[1].life, life_changed)
}

/// Psychic Transfer ("If the difference between your life total and target
/// player's life total is 5 or less, exchange life totals with that player.")
/// compares the distance between two totals. Between `i32::MAX` and -1 that
/// distance is 2,147,483,648, more than 5, so nothing is exchanged; the reading
/// is exact across the whole `i32` range instead of overflowing. At a
/// difference of 3 the totals are exchanged (CR 701.12c).
#[test]
fn psychic_transfer_reads_the_difference_across_the_i32_range() {
    // Reach guard on the same board shape: a difference of 3 exchanges.
    assert_eq!(psychic_transfer_between(10, 7), (7, 10, true));

    assert_eq!(
        psychic_transfer_between(i32::MAX, -1),
        (i32::MAX, -1, false)
    );
}

/// Builds a Two-Headed Giant game whose team A fields are `fields`, with
/// Serra Ascendant under P0, and has the active player pass priority. Returns
/// the Ascendant's power, toughness and whether it has flying, and team A's
/// total as each member reads it.
fn serra_ascendant_after_a_pass(
    fields: (i32, i32),
) -> ((Option<i32>, Option<i32>, bool), [i32; 2]) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, fields.0).with_life(P1, fields.1);
    let ascendant = scenario
        .add_creature_from_oracle(P0, "Serra Ascendant", 1, 1, SERRA_ASCENDANT)
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("the active player passes priority");
    let state = runner.state();
    assert_eq!(
        (state.players[0].life, state.players[1].life),
        fields,
        "reading the team total stores nothing"
    );
    let object = &state.objects[&ascendant];
    (
        (
            object.power,
            object.toughness,
            object.has_keyword(&Keyword::Flying),
        ),
        [team_life_total(state, P0), team_life_total(state, P1)],
    )
}

/// CR 810.4 + CR 810.9a: Serra Ascendant ("As long as you have 30 or more
/// life, this creature gets +5/+5 and has flying.") reads its controller's
/// team's shared total in Two-Headed Giant. Fields of `i32::MAX` and 15 sum to
/// 2,147,483,662, which is 30 or more; the team reading saturates at
/// `i32::MAX` instead of overflowing, for both members.
#[test]
fn serra_ascendant_reads_a_two_headed_giant_total_past_i32_max() {
    // Controls: a team at 25 has no bonus; a team at 30 has it.
    assert_eq!(
        serra_ascendant_after_a_pass((10, 15)),
        ((Some(1), Some(1), false), [25, 25])
    );
    assert_eq!(
        serra_ascendant_after_a_pass((15, 15)),
        ((Some(6), Some(6), true), [30, 30])
    );

    assert_eq!(
        serra_ascendant_after_a_pass((i32::MAX, 15)),
        ((Some(6), Some(6), true), [i32::MAX, i32::MAX])
    );
}

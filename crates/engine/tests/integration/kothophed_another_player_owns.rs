//! Kothophed, Soul Hoarder: "Whenever a permanent owned by another player is
//! put into a graveyard from the battlefield, you draw a card and you lose 1
//! life."
//!
//! CR 108.3: the trigger reads ownership, so who controlled the permanent does
//! not matter. CR 102.1 + CR 102.3: "another player" is every player but you,
//! which includes a teammate.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::format::FormatConfig;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const KOTHOPHED: &str = "Flying\nWhenever a permanent owned by another player is put into a graveyard from the battlefield, you draw a card and you lose 1 life.";

/// P0 controls Kothophed and destroys a creature with the given owner and
/// controller. Returns P0's (cards drawn, life change).
fn destroy_creature(
    mut scenario: GameScenario,
    owner: PlayerId,
    controller: PlayerId,
) -> (i64, i32) {
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    scenario
        .add_creature(P0, "Kothophed, Soul Hoarder", 6, 6)
        .as_legendary()
        .from_oracle_text(KOTHOPHED);
    let victim = scenario
        .add_creature(owner, "Victim", 2, 2)
        .controlled_by(controller)
        .id();
    let removal = scenario
        .add_spell_to_hand_from_oracle(P0, "Test Removal", true, "Destroy target creature.")
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(removal).target_object(victim).resolve();
    assert!(
        outcome.state().players[owner.0 as usize]
            .graveyard
            .contains(&victim),
        "the destroyed creature must reach its owner's graveyard"
    );
    (outcome.hand_drawn(P0), outcome.life_delta(P0))
}

#[test]
fn triggers_for_a_permanent_an_opponent_owns() {
    assert_eq!(destroy_creature(GameScenario::new(), P1, P1), (1, -1));
}

#[test]
fn does_not_trigger_for_a_permanent_you_own() {
    assert_eq!(destroy_creature(GameScenario::new(), P0, P0), (0, 0));
}

#[test]
fn triggers_for_an_opponents_permanent_you_control() {
    assert_eq!(destroy_creature(GameScenario::new(), P1, P0), (1, -1));
}

#[test]
fn does_not_trigger_for_your_permanent_an_opponent_controls() {
    assert_eq!(destroy_creature(GameScenario::new(), P0, P1), (0, 0));
}

/// Two-Headed Giant seats P0 and P1 on one team, so an "opponent owns" reading
/// would miss this.
#[test]
fn triggers_for_a_permanent_a_teammate_owns() {
    let scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    assert_eq!(destroy_creature(scenario, P1, P1), (1, -1));
}

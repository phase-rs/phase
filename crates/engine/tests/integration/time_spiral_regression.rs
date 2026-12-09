//! Regression: GitHub issue #11960 — casting Time Spiral in a Commander game
//! (1) asked for a target and (2) hit the engine's resolution-stack invariant
//! ("more than one continuation sits between a batch-awaiting ChangeZone marker
//! and its batch").
//!
//! 1. "You untap up to six lands." (CR 115.1d + CR 608.2d) is the controller-
//!    subject spelling of Frantic Search's non-targeted "up to N" pick; it must
//!    be chosen on resolution, not announced as a target on cast.
//! 2. CR 903.9a/b: a commander in a hand being shuffled into the library pauses
//!    the all-player wheel on a replacement choice while the post-scope
//!    "untap" instruction is still queued. That tail must join the one
//!    continuation already above the batch-awaiting marker rather than become a
//!    second one.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{AbilityKind, Effect, TargetChoiceTiming};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const TIME_SPIRAL_ORACLE: &str = "Exile Time Spiral. Each player shuffles their hand and graveyard into their library, then draws seven cards. You untap up to six lands.";

/// "You untap up to six lands." is a resolution-time, up-to-six choice, never a
/// cast-time target slot.
#[test]
fn time_spiral_untap_is_a_resolution_choice() {
    let parsed = parse_effect_chain("You untap up to six lands.", AbilityKind::Spell);
    assert!(matches!(parsed.effect.as_ref(), Effect::SetTapState { .. }));
    assert_eq!(parsed.target_choice_timing, TargetChoiceTiming::Resolution);
    assert!(parsed.multi_target.is_some());
}

/// A commander in a hand pauses the wheel on its replacement choice; the
/// post-scope untap must still run after the wheel completes, with no panic.
#[test]
fn time_spiral_with_commander_in_hand_resolves_without_panic() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spiral = scenario
        .add_spell_to_hand_from_oracle(P0, "Time Spiral", false, TIME_SPIRAL_ORACLE)
        .id();
    let lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    for player in [P0, P1, P2] {
        for i in 0..2 {
            scenario.add_card_to_hand(player, &format!("P{} hand {i}", player.0));
        }
        for i in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {i}", player.0));
        }
    }
    let commander = scenario.add_card_to_hand(P2, "P2 Commander");
    let mut runner = scenario.build();
    runner.state_mut().format_config = FormatConfig::freeform_commander();
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    for land in &lands {
        runner.state_mut().objects.get_mut(land).unwrap().tapped = true;
    }

    // Used to panic inside this call (mod.rs append_to_pending_continuation).
    let outcome = runner
        .cast(spiral)
        .try_resolve()
        .expect("Time Spiral must resolve");
    assert!(
        matches!(
            outcome.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P2, .. }
        ),
        "the commander's zone-change replacement is the only prompt: {:?}",
        outcome.state().waiting_for
    );

    // Move the commander to the command zone, then let the rest of the chain run.
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("commander replacement choice is accepted");
    // CR 608.2d: the untap is chosen now, after the wheel, not on cast.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player: P0, .. }
        ),
        "untap choice follows the wheel: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: lands.clone(),
        })
        .expect("untap selection is accepted");
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "chain finished: {:?}",
        state.waiting_for
    );
    for land in &lands {
        assert!(!state.objects[land].tapped, "land {land:?} untapped");
    }
    for p in [P0, P1, P2] {
        assert_eq!(state.players[p.0 as usize].cards_drawn_this_turn, 7);
    }
    assert_eq!(state.objects[&spiral].zone, Zone::Exile);
    assert_eq!(state.objects[&commander].zone, Zone::Command);
}

//! Regression: GitHub issue #11960 — casting Time Spiral in a Commander game
//! (1) asked for a target and (2) hit the engine's resolution-stack invariant
//! ("more than one continuation sits between a batch-awaiting ChangeZone marker
//! and its batch").
//!
//! 1. "You untap up to six lands." (CR 115.10a + CR 608.2d) is the controller-
//!    subject spelling of Frantic Search's non-targeted "up to N" pick; it must
//!    be chosen on resolution, not announced as a target on cast.
//! 2. CR 903.9b: a commander in a hand being shuffled into the library pauses
//!    the all-player wheel on a replacement choice while the post-scope
//!    "untap" instruction is still queued. That tail must join the one
//!    continuation already above the batch-awaiting marker rather than become a
//!    second one.

use engine::game::scenario::GameRunner;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{AbilityKind, Effect, EffectKind, TargetChoiceTiming};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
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

/// Everything a test needs once the real cast has paused at the untap prompt.
struct UntapPrompt {
    runner: GameRunner,
    spiral: ObjectId,
    commander: ObjectId,
    /// The caster's seven lands tapped to pay for the spell.
    paid_lands: Vec<ObjectId>,
    /// An opponent's land, tapped before the cast.
    opponent_land: ObjectId,
    /// The caster's land that the {6}{U} payment left untapped.
    untapped_land: ObjectId,
}

/// Cast Time Spiral through the production cast + action path in a 3-player
/// Commander game, with the commander in the NONFINAL seat P1, and advance to the
/// untap prompt. Asserts the cast announces no target and that the prompt only
/// appears after every seat has finished its draw.
fn cast_to_untap_prompt() -> UntapPrompt {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spiral = scenario
        .add_spell_to_hand_from_oracle(P0, "Time Spiral", false, TIME_SPIRAL_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 6,
        })
        .id();
    // Eight Islands: the {6}{U} payment taps seven and leaves exactly one up.
    let islands: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let opponent_land = scenario.add_basic_land(P1, ManaColor::Blue);
    for player in [P0, P1, P2] {
        for i in 0..2 {
            scenario.add_card_to_hand(player, &format!("P{} hand {i}", player.0));
        }
        for i in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {i}", player.0));
        }
    }
    let commander = scenario.add_card_to_hand(P1, "P1 Commander");
    let mut runner = scenario.build();
    runner.state_mut().format_config = FormatConfig::freeform_commander();
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    runner
        .state_mut()
        .objects
        .get_mut(&opponent_land)
        .unwrap()
        .tapped = true;

    // CR 115.10a + CR 601.2c: the cast creates no target slot.
    {
        let commit = runner.cast(spiral).commit();
        let entry = commit
            .state()
            .stack
            .last()
            .expect("Time Spiral is on the stack");
        let ability = entry.ability().expect("a spell ability");
        assert!(ability.targets.is_empty(), "no announced targets");
        assert!(
            matches!(commit.state().waiting_for, WaitingFor::Priority { .. }),
            "cast finished with no target prompt: {:?}",
            commit.state().waiting_for
        );
        let outcome = commit.try_resolve().expect("Time Spiral must resolve");
        assert!(
            matches!(
                outcome.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P1, .. }
            ),
            "the commander's zone-change replacement is the only prompt: {:?}",
            outcome.state().waiting_for
        );
    }
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("commander replacement choice is accepted");

    let (paid_lands, untapped): (Vec<_>, Vec<_>) = islands
        .iter()
        .copied()
        .partition(|id| runner.state().objects[id].tapped);
    assert_eq!(paid_lands.len(), 7, "seven lands paid for the spell");
    assert_eq!(untapped.len(), 1, "one land stayed untapped");

    // CR 608.2d: the untap prompt follows the completed wheel, never interrupts it.
    for p in [P0, P1, P2] {
        assert_eq!(
            runner.state().players[p.0 as usize].cards_drawn_this_turn,
            7,
            "seat {p:?} finished drawing before the untap prompt"
        );
    }
    assert_eq!(runner.state().objects[&spiral].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    UntapPrompt {
        runner,
        spiral,
        commander,
        paid_lands,
        opponent_land,
        untapped_land: untapped[0],
    }
}

/// Assert the prompt shape: untap kind, caster chooses, every TAPPED land of any
/// controller is offered, the untapped Island is not, and the cap is exactly six.
fn assert_untap_prompt(p: &UntapPrompt) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        effect_kind,
        zone,
        source_id,
        ..
    } = &p.runner.state().waiting_for
    else {
        panic!("expected untap prompt: {:?}", p.runner.state().waiting_for);
    };
    assert_eq!(*player, P0, "the caster chooses");
    assert_eq!(*effect_kind, EffectKind::Untap);
    assert_eq!(*zone, Zone::Battlefield);
    assert_eq!(*source_id, p.spiral);
    assert_eq!((*count, *min_count, *up_to), (6, 0, true), "up to six");
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = p.paid_lands.clone();
    expected.push(p.opponent_land);
    expected.sort();
    assert_eq!(
        offered, expected,
        "every tapped land (including the opponent's) and no untapped land"
    );
    assert!(!cards.contains(&p.untapped_land));
}

/// Upper-bound selection: six lands, including the opponent's tapped land.
#[test]
fn time_spiral_untaps_six_including_an_opponents_land() {
    let mut p = cast_to_untap_prompt();
    assert_untap_prompt(&p);
    let picks: Vec<_> = std::iter::once(p.opponent_land)
        .chain(p.paid_lands.iter().copied().take(5))
        .collect();
    p.runner
        .act(GameAction::SelectCards {
            cards: picks.clone(),
        })
        .expect("six-land selection is accepted");
    let state = p.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    for id in &picks {
        assert!(!state.objects[id].tapped, "{id:?} untapped");
    }
    let still_tapped = p.paid_lands.iter().find(|id| !picks.contains(id)).unwrap();
    assert!(state.objects[still_tapped].tapped, "pick six, not seven");
    assert!(!state.objects[&p.untapped_land].tapped);
    assert_eq!(state.objects[&p.commander].zone, Zone::Command);
}

/// Seven picks exceed the cap of six.
#[test]
fn time_spiral_rejects_a_seventh_pick() {
    let mut p = cast_to_untap_prompt();
    let seven = p.paid_lands.clone();
    assert!(p
        .runner
        .act(GameAction::SelectCards { cards: seven })
        .is_err());
}

/// CR 701.26b + CR 608.2d: an untapped land cannot be picked.
#[test]
fn time_spiral_rejects_an_untapped_land() {
    let mut p = cast_to_untap_prompt();
    let cards = vec![p.paid_lands[0], p.untapped_land];
    assert!(p.runner.act(GameAction::SelectCards { cards }).is_err());
    assert_untap_prompt(&p);
}

/// "Up to": a partial and an empty selection are both legal.
#[test]
fn time_spiral_accepts_partial_and_empty_selection() {
    let mut p = cast_to_untap_prompt();
    let one = p.opponent_land;
    p.runner
        .act(GameAction::SelectCards { cards: vec![one] })
        .expect("partial selection is accepted");
    assert!(!p.runner.state().objects[&one].tapped);
    for id in &p.paid_lands {
        assert!(p.runner.state().objects[id].tapped);
    }

    let mut p = cast_to_untap_prompt();
    p.runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("empty selection is accepted");
    assert!(matches!(
        p.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for id in p.paid_lands.iter().chain([&p.opponent_land]) {
        assert!(p.runner.state().objects[id].tapped, "nothing untapped");
    }
}

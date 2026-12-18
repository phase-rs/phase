//! CR 903.9b: Aether Gale returns all six targets even when a target is a
//! commander whose owner is offered the hand-or-command-zone replacement choice.
//!
//! Constructed 4-player Commander board: two of the six targets are commanders.
//! The resolver used to return on the first target's replacement pause and
//! abandon every remaining target.

use crate::support::shared_card_db;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AETHER_GALE: &str = "Return six target nonland permanents to their owners' hands.";
const PARADOXICAL_OUTCOME: &str = "Return any number of target nonland, nontoken permanents you control to their owners' hands. Draw a card for each card returned to your hand this way.";
const NURTURING_PIXIE: &str = "Flying\nWhen this creature enters, return up to one target non-Faerie, nonland permanent you control to its owner's hand. If a permanent was returned this way, put a +1/+1 counter on this creature.";

#[test]
fn aether_gale_returns_every_target_after_commander_replacement_choices() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Aether Gale", false, AETHER_GALE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }

    // Two commanders and four ordinary nonland permanents. The first target is
    // a commander, so the first move already pauses.
    let commander_a = scenario
        .add_creature(P1, "Commander A", 2, 2)
        .commander()
        .id();
    let commander_b = scenario
        .add_creature(p2, "Commander B", 2, 2)
        .commander()
        .id();
    let ordinary = scenario.add_creature(p3, "Ordinary Creature", 2, 2).id();
    let other = scenario
        .add_creature(p3, "Other Ordinary Creature", 2, 2)
        .id();
    let artifact = scenario
        .add_artifact_from_oracle(P1, "Bounce Artifact", "")
        .id();
    let enchantment = scenario
        .add_enchantment_from_oracle(p3, "Bounce Enchantment", "")
        .id();
    let untargeted_land = scenario.add_basic_land(P1, ManaColor::Green);

    for player in [P0, P1, p2, p3] {
        scenario.with_library_top(player, &["Filler", "Filler"]);
    }
    let mut runner = scenario.build();

    let targets = [
        commander_a,
        commander_b,
        ordinary,
        other,
        artifact,
        enchantment,
    ];
    runner.cast(spell).target_objects(&targets).resolve();

    // Answer both CR 903.9b choices (one per commander target): send the first
    // to the command zone and the second to its owner's hand.
    let mut saw_commander_choice = [false; 2];
    for _ in 0..4 {
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            break;
        };
        let (commander, choose_command_zone) =
            if candidates.iter().any(|c| c.source_id == commander_a) {
                (commander_a, true)
            } else {
                (commander_b, false)
            };
        let wanted = if choose_command_zone {
            "command zone"
        } else {
            "hand"
        };
        let index = candidates
            .iter()
            .position(|c| c.description.to_ascii_lowercase().contains(wanted))
            .unwrap_or_else(|| panic!("expected a {wanted:?} candidate, got {candidates:?}"));
        if commander == commander_a {
            saw_commander_choice[0] = true;
        } else {
            saw_commander_choice[1] = true;
        }
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("commander hand-or-command-zone choice must be accepted");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. } | WaitingFor::Priority { .. }
            ),
            "unexpected prompt after commander choice: {:?}",
            runner.state().waiting_for
        );
    }
    assert_eq!(
        saw_commander_choice,
        [true, true],
        "both commander targets must get their CR 903.9b choice"
    );
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&commander_a].zone,
        Zone::Command,
        "commander A chose the command zone"
    );
    for id in [commander_b, ordinary, other, artifact, enchantment] {
        assert_eq!(
            runner.state().objects[&id].zone,
            Zone::Hand,
            "{id:?} must be returned to hand (not abandoned after a replacement pause)"
        );
    }
    assert_eq!(
        runner.state().objects[&untargeted_land].zone,
        Zone::Battlefield,
        "untargeted land stays on the battlefield"
    );
}

/// CR 608.2c + CR 903.9b: A multi-target return that pauses for a commander's
/// hand-or-command-zone choice still records every card that actually reached
/// its owner's hand, so a following "for each card returned to your hand this
/// way" count reads the whole result — in either target order and whichever
/// zone the commander chooses.
#[test]
fn paradoxical_outcome_counts_returned_cards_after_commander_pause() {
    for (target_order, commander_first) in [("memnite_first", false), ("commander_first", true)] {
        for send_commander_to_command_zone in [true, false] {
            let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
            scenario.at_phase(Phase::PreCombatMain);
            let spell = scenario
                .add_spell_to_hand_from_oracle(P0, "Paradoxical Outcome", true, PARADOXICAL_OUTCOME)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Blue],
                    generic: 3,
                })
                .id();
            for _ in 0..4 {
                scenario.add_basic_land(P0, ManaColor::Blue);
            }
            let commander = scenario
                .add_creature(P0, "Caelorna, Coral Tyrant", 0, 8)
                .commander()
                .id();
            let memnite = scenario.add_creature(P0, "Memnite", 1, 1).id();
            scenario.with_library_top(P0, &["Draw One", "Draw Two", "Draw Three"]);

            let mut runner = scenario.build();
            let hand_before = runner.state().players[0].hand.len();
            let targets = if commander_first {
                vec![commander, memnite]
            } else {
                vec![memnite, commander]
            };
            runner.cast(spell).target_objects(&targets).resolve();

            let mut answered = false;
            for _ in 0..4 {
                let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for
                else {
                    break;
                };
                if candidates.iter().any(|c| c.source_id == commander) {
                    let wanted = if send_commander_to_command_zone {
                        "command zone"
                    } else {
                        "hand"
                    };
                    let index = candidates
                        .iter()
                        .position(|c| c.description.to_ascii_lowercase().contains(wanted))
                        .unwrap_or_else(|| {
                            panic!("expected a {wanted:?} candidate, got {candidates:?}")
                        });
                    runner
                        .act(GameAction::ChooseReplacement { index })
                        .expect("commander hand-or-command-zone choice must be accepted");
                    answered = true;
                }
            }
            assert!(
                answered,
                "{target_order}: commander target must get its CR 903.9b choice"
            );
            runner.advance_until_stack_empty();

            assert_eq!(
                runner.state().objects[&memnite].zone,
                Zone::Hand,
                "{target_order}: Memnite must be returned to hand"
            );
            assert_eq!(
                runner.state().objects[&commander].zone,
                if send_commander_to_command_zone {
                    Zone::Command
                } else {
                    Zone::Hand
                },
                "{target_order}: commander lands in the chosen zone"
            );
            let returned_to_hand = if send_commander_to_command_zone { 1 } else { 2 };
            let expected_draws = returned_to_hand;
            assert_eq!(
                runner.state().players[0].hand.len(),
                hand_before - 1 + returned_to_hand + expected_draws,
                "{target_order} / command zone={send_commander_to_command_zone}: \
                 only cards that reached hand count as returned this way"
            );
        }
    }
}

/// CR 730.3 + CR 903.9b: Returning a merged permanent to hand puts every
/// component card there, so "for each card returned to your hand this way"
/// counts the component too even when the return batch paused for a commander
/// choice.
#[test]
fn paradoxical_outcome_counts_mutated_component_after_commander_pause() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let outcome = scenario
        .add_spell_to_hand_from_oracle(P0, "Paradoxical Outcome", true, PARADOXICAL_OUTCOME)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        })
        .id();
    for _ in 0..6 {
        scenario.add_basic_land(P0, ManaColor::Blue);
    }
    let caelorna = scenario.add_real_card(P0, "Caelorna, Coral Tyrant", Zone::Battlefield, db);
    let memnite = scenario.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let octopus = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db);
    scenario.with_library_top(P0, &["Draw One", "Draw Two", "Draw Three"]);
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
        .state_mut()
        .objects
        .get_mut(&caelorna)
        .unwrap()
        .is_commander = true;

    let mutate = runner
        .cast(octopus)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(memnite)
        .resolve();
    assert!(
        matches!(
            mutate.final_waiting_for(),
            WaitingFor::MutateMergeChoice { player: P0, .. }
        ),
        "reach-guard: Sea-Dasher Octopus must offer its mutate merge choice"
    );
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .expect("mutate Sea-Dasher Octopus under Memnite");
    assert_eq!(
        runner.state().objects[&memnite].merged_components,
        vec![memnite, octopus]
    );
    runner.advance_until_stack_empty();

    let hand_before = runner.state().players[0].hand.len();
    runner
        .cast(outcome)
        .target_objects(&[memnite, caelorna])
        .resolve();
    let mut answered = false;
    for _ in 0..4 {
        let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
            break;
        };
        if let Some(index) = candidates.iter().position(|c| {
            c.source_id == caelorna && c.description.to_ascii_lowercase().contains("command zone")
        }) {
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("commander hand-or-command-zone choice must be accepted");
            answered = true;
        }
    }
    assert!(
        answered,
        "Caelorna must get its CR 903.9b hand-or-command-zone choice"
    );
    runner.advance_until_stack_empty();

    assert_eq!(runner.state().objects[&memnite].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&octopus].zone,
        Zone::Hand,
        "the mutated component card must reach hand with Memnite"
    );
    assert_eq!(runner.state().objects[&caelorna].zone, Zone::Command);
    assert_eq!(
        runner.state().players[0].hand.len(),
        hand_before - 1 + 2 + 2,
        "both Memnite and its mutated component are returned cards, so Paradoxical Outcome draws 2"
    );
}

/// CR 614.6 + CR 903.9b: "If a permanent was returned this way" is satisfied
/// only by an arrival in the declared destination; replacing the commander's
/// return to hand with the command zone does not satisfy it.
#[test]
fn nurturing_pixie_counter_depends_on_commander_actually_returning_to_hand() {
    for commander_to_command_zone in [true, false] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let pixie = scenario
            .add_creature_to_hand_from_oracle(P0, "Nurturing Pixie", 1, 1, NURTURING_PIXIE)
            .with_subtypes(vec!["Faerie", "Rogue"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::White],
                generic: 0,
            })
            .id();
        scenario.add_basic_land(P0, ManaColor::White);
        let commander = scenario
            .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
            .commander()
            .id();
        scenario.with_library_top(P0, &["Filler", "Filler"]);
        let mut runner = scenario.build();

        runner.cast(pixie).target_object(commander).resolve();
        let mut answered = false;
        for _ in 0..4 {
            let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for
            else {
                break;
            };
            let wanted = if commander_to_command_zone {
                "command zone"
            } else {
                "hand"
            };
            if let Some(index) = candidates.iter().position(|c| {
                c.source_id == commander && c.description.to_ascii_lowercase().contains(wanted)
            }) {
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .expect("commander hand-or-command-zone choice must be accepted");
                answered = true;
            }
        }
        assert!(
            answered,
            "Isamaru must get its CR 903.9b hand-or-command-zone choice"
        );
        runner.advance_until_stack_empty();

        assert_eq!(
            runner.state().objects[&commander].zone,
            if commander_to_command_zone {
                Zone::Command
            } else {
                Zone::Hand
            }
        );
        assert_eq!(runner.state().objects[&pixie].zone, Zone::Battlefield);
        let counters = runner.state().objects[&pixie]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0);
        assert_eq!(
            counters,
            if commander_to_command_zone { 0 } else { 1 },
            "command zone={commander_to_command_zone}: only a return to hand is 'returned this way'"
        );
    }
}

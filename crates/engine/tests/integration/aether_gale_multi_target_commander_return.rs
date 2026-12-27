//! CR 903.9b: Aether Gale returns all six targets even when a target is a
//! commander whose owner is offered the hand-or-command-zone replacement choice.
//!
//! Constructed 4-player Commander board: two of the six targets are commanders.
//! The resolver used to return on the first target's replacement pause and
//! abandon every remaining target.
//!
//! The last section covers one "return" whose targets are listed separately
//! ("target A and target B"): Peel from Reality, Churning Eddy, Wizard Mentor
//! and Retrieve.

use crate::support::shared_card_db;
use engine::game::effects::attach::attach_to;
use engine::game::merge::{merge_object_onto, MergeSide};
use engine::game::object_reads::Reader;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastingVariant, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const AETHER_GALE: &str = "Return six target nonland permanents to their owners' hands.";
const PARADOXICAL_OUTCOME: &str = "Return any number of target nonland, nontoken permanents you control to their owners' hands. Draw a card for each card returned to your hand this way.";
const NURTURING_PIXIE: &str = "Flying\nWhen this creature enters, return up to one target non-Faerie, nonland permanent you control to its owner's hand. If a permanent was returned this way, put a +1/+1 counter on this creature.";
const PEEL_FROM_REALITY: &str = "Return target creature you control and target creature you don't control to their owners' hands.";
const CHURNING_EDDY: &str = "Return target creature and target land to their owners' hands.";
const RETRIEVE: &str = "Return up to one target creature card and up to one target noncreature permanent card from your graveyard to your hand. Exile Retrieve.";
const MURDER: &str = "Destroy target creature.";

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

// --- One "return" with separately listed targets --------------------------

/// A spell in P0's hand parsed from its Oracle text, with no mana cost to pay.
fn free_spell(scenario: &mut GameScenario, name: &str, is_instant: bool, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, is_instant, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// The open hand-or-command-zone offer: who is asked, about which commander.
fn asked_commander(runner: &GameRunner) -> (PlayerId, ObjectId) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a commander's owner to be asked, got {:?}",
            runner.state().waiting_for
        );
    };
    (*player, candidates[0].source_id)
}

/// Answers the open offer with the option labelled `wanted`; returns the events.
fn answer_commander(runner: &mut GameRunner, wanted: &str) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("no offer is open: {:?}", runner.state().waiting_for);
    };
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == wanted)
        .unwrap_or_else(|| panic!("{wanted:?} is not offered: {candidates:?}"));
    runner
        .act(GameAction::ChooseReplacement { index })
        .expect("the offer is answered")
        .events
}

/// Saves the game at the open prompt and reopens it.
fn round_trip(runner: &mut GameRunner) {
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the prompt serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the prompt decodes")
        .into_game_state()
        .expect("the prompt restores");
    assert_eq!(restored.waiting_for, runner.state().waiting_for);
    *runner.state_mut() = restored;
}

fn assert_resolved(runner: &GameRunner) {
    let state = runner.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "the resolution must finish without a prompt, got {:?}",
        state.waiting_for
    );
    assert!(state.stack.is_empty(), "the stack must be empty");
    assert!(
        state.resolution_stack.is_empty(),
        "no suspended resolution may remain: {:?}",
        state.resolution_stack
    );
}

/// How many times `id` moved to `destination`.
fn moves_to(events: &[GameEvent], id: ObjectId, destination: Zone) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ZoneChanged { object_id, to, .. }
                if *object_id == id && *to == destination)
        })
        .count()
}

/// G1. CR 101.4 + CR 616.1 + CR 903.9b: Peel from Reality returns P1's commander, which P0
/// controls, and P0's commander, which P1 controls. Each owner, not each controller, makes
/// the choice; P0 is the active player and chooses first although P1's card is the first
/// target, and neither creature moves until both have chosen.
#[test]
fn peel_from_reality_asks_both_commander_owners_before_moving_either() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let yargle = scenario
        .add_creature(P1, "Yargle, Glutton of Urborg", 9, 3)
        .commander()
        .controlled_by(P0)
        .id();
    let caelorna = scenario
        .add_creature(P0, "Caelorna, Coral Tyrant", 0, 8)
        .commander()
        .controlled_by(P1)
        .id();
    let peel = free_spell(&mut scenario, "Peel from Reality", true, PEEL_FROM_REALITY);
    let mut runner = scenario.build();

    runner
        .cast(peel)
        .target_objects(&[yargle, caelorna])
        .resolve();

    assert_eq!(
        asked_commander(&runner),
        (P0, caelorna),
        "the active player is asked first, about the commander they own"
    );
    for id in [yargle, caelorna] {
        assert_eq!(zone(&runner, id), Zone::Battlefield, "{id:?} has not moved");
    }
    round_trip(&mut runner);
    answer_commander(&mut runner, "Move to command zone");

    assert_eq!(asked_commander(&runner), (P1, yargle));
    for id in [yargle, caelorna] {
        assert_eq!(zone(&runner, id), Zone::Battlefield, "{id:?} has not moved");
    }
    round_trip(&mut runner);
    answer_commander(&mut runner, "Put into hand");

    assert_resolved(&runner);
    assert_eq!(zone(&runner, caelorna), Zone::Command);
    assert!(
        runner.state().players[1].hand.contains(&yargle),
        "Yargle is in its owner's hand"
    );
}

/// G2. CR 608.2f + CR 603.10a: Churning Eddy returns Dour Port-Mage and Dryad Arbor, a land
/// creature, at the same time. Dour Port-Mage ("Whenever one or more other creatures you
/// control leave the battlefield without dying, draw a card") sees the Arbor leave with it.
#[test]
fn churning_eddy_creature_sees_the_land_leave_with_it() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let port_mage = scenario.add_real_card(P0, "Dour Port-Mage", Zone::Battlefield, db);
    let arbor = scenario.add_real_card(P0, "Dryad Arbor", Zone::Battlefield, db);
    let top_card = scenario.add_card_to_library_top(P0, "Island");
    let second_card = scenario.add_card_to_library_top(P0, "Forest");
    let eddy = free_spell(&mut scenario, "Churning Eddy", false, CHURNING_EDDY);
    let mut runner = scenario.build();

    runner
        .cast(eddy)
        .target_objects(&[port_mage, arbor])
        .resolve();

    assert_resolved(&runner);
    for id in [port_mage, arbor] {
        assert_eq!(
            zone(&runner, id),
            Zone::Hand,
            "reach-guard: {id:?} returned"
        );
    }
    let drawn = [top_card, second_card]
        .into_iter()
        .filter(|id| zone(&runner, *id) == Zone::Hand)
        .count();
    assert_eq!(drawn, 1, "Dour Port-Mage draws one card for the Arbor");
}

/// G3. CR 601.2c + CR 400.7: Wizard Mentor ("{T}: Return this creature and target creature you
/// control to their owner's hand.") can target itself. It is one object, so it is returned
/// once, and nothing else is returned.
#[test]
fn wizard_mentor_targeting_itself_is_returned_once() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mentor = scenario.add_real_card(P0, "Wizard Mentor", Zone::Battlefield, db);
    let other = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();

    let outcome = runner.activate(mentor, 0).target_object(mentor).resolve();

    assert_resolved(&runner);
    assert_eq!(moves_to(outcome.events(), mentor, Zone::Hand), 1);
    assert_eq!(zone(&runner, mentor), Zone::Hand);
    assert_eq!(zone(&runner, other), Zone::Battlefield);
}

/// G4. CR 608.2c: "Exile Retrieve." follows the whole return and happens once. When the
/// creature card is P0's commander, neither card has moved and Retrieve is not yet exiled
/// while P0 chooses.
#[test]
fn retrieve_runs_its_exile_once_after_the_whole_return() {
    for with_commander in [false, true] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let creature = if with_commander {
            scenario
                .add_creature(P0, "Caelorna, Coral Tyrant", 0, 8)
                .commander()
                .id()
        } else {
            scenario
                .add_creature_to_graveyard(P0, "Runeclaw Bear", 2, 2)
                .id()
        };
        let forest = scenario.add_land_to_graveyard(P0, "Forest").id();
        let murder = free_spell(&mut scenario, "Murder", true, MURDER);
        let retrieve = free_spell(&mut scenario, "Retrieve", false, RETRIEVE);
        let mut runner = scenario.build();
        if with_commander {
            // CR 903.9a: P0 leaves the destroyed commander in the graveyard.
            runner.cast(murder).target_object(creature).resolve();
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::CommanderZoneChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: false })
                .expect("P0 leaves the commander in the graveyard");
        }
        assert_eq!(zone(&runner, creature), Zone::Graveyard);

        let outcome = runner
            .cast(retrieve)
            .target_objects(&[creature, forest])
            .resolve();
        let mut events = outcome.events().to_vec();
        if with_commander {
            assert_eq!(asked_commander(&runner), (P0, creature));
            for id in [creature, forest] {
                assert_eq!(zone(&runner, id), Zone::Graveyard, "{id:?} has not moved");
            }
            assert_eq!(moves_to(&events, retrieve, Zone::Exile), 0);
            events.extend(answer_commander(&mut runner, "Put into hand"));
        }

        assert_resolved(&runner);
        for id in [creature, forest] {
            assert_eq!(
                moves_to(&events, id, Zone::Hand),
                1,
                "{id:?} is returned once"
            );
            assert_eq!(zone(&runner, id), Zone::Hand);
        }
        assert_eq!(
            moves_to(&events, retrieve, Zone::Exile),
            1,
            "with_commander={with_commander}: Retrieve is exiled once"
        );
        assert_eq!(zone(&runner, retrieve), Zone::Exile);
    }
}

/// G5. CR 903.9c + CR 101.4: Peel from Reality returns Arcades, P0's commander with
/// Gemrazer mutated underneath, and then P1's commander Yargle. P0 is the active player and
/// is asked first, although that choice is about one card of a merged permanent, and nothing
/// moves until P1 has chosen too. Gemrazer goes to P0's hand either way.
#[test]
fn peel_from_reality_asks_the_active_player_first_about_a_merged_commander() {
    let db = shared_card_db().expect("integration card fixture must load");
    for (wanted, arcades_to) in [
        ("Move to command zone", Zone::Command),
        ("Put into hand", Zone::Hand),
    ] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for _ in 0..3 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        let arcades = scenario.add_real_card(P0, "Arcades, the Strategist", Zone::Battlefield, db);
        let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
        let yargle = scenario.add_real_card(P1, "Yargle, Glutton of Urborg", Zone::Battlefield, db);
        let peel = free_spell(&mut scenario, "Peel from Reality", true, PEEL_FROM_REALITY);
        let mut runner = scenario.build();
        for commander in [arcades, yargle] {
            runner
                .state_mut()
                .objects
                .get_mut(&commander)
                .expect("the commander exists")
                .is_commander = true;
        }
        runner
            .cast(gemrazer)
            .alternative_cast(AlternativeCastDecision::Alternative)
            .casting_variant(CastingVariant::Mutate)
            .target_object(arcades)
            .resolve();
        runner
            .act(GameAction::ChooseMutateMergeSide {
                side: MergeSide::Bottom,
            })
            .expect("Gemrazer mutates under Arcades");
        runner.advance_until_stack_empty();
        assert_resolved(&runner);
        assert_eq!(
            runner.state().objects[&arcades].merged_components,
            [arcades, gemrazer]
        );

        runner
            .cast(peel)
            .target_objects(&[arcades, yargle])
            .resolve();

        assert_eq!(
            asked_commander(&runner),
            (P0, arcades),
            "the active player is asked first, about Arcades"
        );
        round_trip(&mut runner);
        answer_commander(&mut runner, wanted);

        assert_eq!(asked_commander(&runner), (P1, yargle));
        for id in [arcades, yargle] {
            assert!(
                runner.state().battlefield.contains(&id),
                "{id:?} has not moved"
            );
        }
        assert!(!runner.state().players[0].hand.contains(&gemrazer));
        round_trip(&mut runner);
        answer_commander(&mut runner, "Put into hand");

        assert_resolved(&runner);
        assert_eq!(zone(&runner, arcades), arcades_to);
        let hands = [0, 1].map(|player| &runner.state().players[player].hand);
        assert_eq!(hands[0].contains(&arcades), arcades_to == Zone::Hand);
        assert!(hands[0].contains(&gemrazer), "Gemrazer is in P0's hand");
        assert!(hands[1].contains(&yargle), "Yargle is in P1's hand");
    }
}

/// G6. CR 101.4 + CR 903.9c: P0 casts Peel from Reality on P1's turn, and both creatures it
/// returns are merged permanents with a commander. P1 is asked first although their creature
/// is the second target. Brokkos has Circuit Mender's leaves-the-battlefield ability from
/// under it, and that one departure draws one card (CR 730.3). The merges are staged with
/// `merge_object_onto`.
#[test]
fn peel_from_reality_asks_about_two_merged_commanders_before_moving_either() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let [(arcades, gemrazer), (brokkos, mender)] = [
        (P0, "Arcades, the Strategist", "Gemrazer"),
        (P1, "Brokkos, Apex of Forever", "Circuit Mender"),
    ]
    .map(|(player, commander, other)| {
        (
            scenario.add_real_card(player, commander, Zone::Battlefield, db),
            scenario.add_real_card(player, other, Zone::Battlefield, db),
        )
    });
    scenario.with_library_top(P1, &["Forest", "Island"]);
    let peel = free_spell(&mut scenario, "Peel from Reality", true, PEEL_FROM_REALITY);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    for (commander, other) in [(arcades, gemrazer), (brokkos, mender)] {
        let state = runner.state_mut();
        merge_object_onto(state, other, commander, MergeSide::Bottom, &mut Vec::new());
        state.battlefield.retain(|id| *id != other);
        state
            .objects
            .get_mut(&commander)
            .expect("the commander exists")
            .is_commander = true;
    }

    runner
        .cast(peel)
        .target_objects(&[arcades, brokkos])
        .resolve();

    for (asked, wanted) in [
        ((P1, brokkos), "Move to command zone"),
        ((P0, arcades), "Put into hand"),
    ] {
        assert_eq!(asked_commander(&runner), asked);
        for id in [arcades, brokkos] {
            assert!(
                runner.state().battlefield.contains(&id),
                "{id:?} has not moved"
            );
        }
        round_trip(&mut runner);
        answer_commander(&mut runner, wanted);
    }

    assert_eq!(zone(&runner, brokkos), Zone::Command);
    for id in [arcades, gemrazer, mender] {
        assert_eq!(zone(&runner, id), Zone::Hand, "{id:?} is returned");
    }
    runner.advance_until_stack_empty();
    assert_resolved(&runner);
    assert_eq!(
        runner.state().players[1].hand.len(),
        2,
        "P1 holds Circuit Mender and the one card its ability drew"
    );
}

/// G7. CR 603.10a: both creatures Peel from Reality returns are merged permanents, and P1's
/// wears P2's Bonesplitter. If P2 concedes while P0 is asked about Arcades, the Equipment is
/// gone before the creatures leave, so P1's Costume Closet ("Whenever a modified creature you
/// control leaves the battlefield, ...") does not trigger. Without the concession it does.
#[test]
fn peel_from_reality_merged_departures_look_back_to_just_before_the_move() {
    let db = shared_card_db().expect("integration card fixture must load");
    for concede in [false, true] {
        let p2 = PlayerId(2);
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let [(arcades, gemrazer), (brokkos, mender)] = [
            (P0, "Arcades, the Strategist", "Gemrazer"),
            (P1, "Brokkos, Apex of Forever", "Circuit Mender"),
        ]
        .map(|(player, top, under)| {
            (
                scenario.add_real_card(player, top, Zone::Battlefield, db),
                scenario.add_real_card(player, under, Zone::Battlefield, db),
            )
        });
        let closet = scenario.add_real_card(P1, "Costume Closet", Zone::Battlefield, db);
        let bonesplitter = scenario.add_real_card(p2, "Bonesplitter", Zone::Battlefield, db);
        scenario.with_library_top(P1, &["Forest", "Island"]);
        let peel = free_spell(&mut scenario, "Peel from Reality", true, PEEL_FROM_REALITY);
        let mut runner = scenario.build();
        for (top, under) in [(arcades, gemrazer), (brokkos, mender)] {
            let state = runner.state_mut();
            merge_object_onto(state, under, top, MergeSide::Bottom, &mut Vec::new());
            state.battlefield.retain(|id| *id != under);
        }
        let state = runner.state_mut();
        state
            .objects
            .get_mut(&arcades)
            .expect("Arcades exists")
            .is_commander = true;
        attach_to(state, bonesplitter, brokkos);
        let counters = |runner: &GameRunner| {
            runner.state().objects[&closet]
                .counters(Reader::Rule)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0)
        };
        let before = counters(&runner);

        runner
            .cast(peel)
            .target_objects(&[arcades, brokkos])
            .resolve();
        assert_eq!(asked_commander(&runner), (P0, arcades));
        assert!(runner.state().battlefield.contains(&brokkos));
        if concede {
            engine::game::engine::apply(
                runner.state_mut(),
                p2,
                GameAction::Concede { player_id: p2 },
            )
            .expect("a player may concede at any time");
            assert_eq!(asked_commander(&runner), (P0, arcades));
        }
        answer_commander(&mut runner, "Put into hand");
        // Costume Closet and Circuit Mender trigger together for P1.
        for _ in 0..8 {
            match runner.state().waiting_for.clone() {
                WaitingFor::OrderTriggers { triggers, .. } => {
                    runner
                        .act(GameAction::OrderTriggers {
                            order: (0..triggers.len()).collect(),
                        })
                        .expect("P1 orders their triggers");
                }
                _ => runner.advance_until_stack_empty(),
            }
        }

        assert_resolved(&runner);
        for id in [arcades, gemrazer, brokkos, mender] {
            assert_eq!(zone(&runner, id), Zone::Hand, "{id:?} is returned");
        }
        assert_eq!(
            counters(&runner) - before,
            u32::from(!concede),
            "concede={concede}: Costume Closet sees an equipped creature leave"
        );
    }
}

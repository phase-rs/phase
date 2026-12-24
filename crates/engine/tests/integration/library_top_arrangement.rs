use engine::game::engine::apply;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::actions::{GameAction, LibraryTopArrangement};
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::{LibraryTopSet, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionLibraryTopArrangement, InteractionOpportunityResponse, InteractionResponse,
    InteractionResponseSpec, InteractionSessionId, InteractionSubmission,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const RANSACK: &str = "Look at the top five cards of target player's library. Put any number of them on the bottom of that library in any order and the rest on top of the library in any order.";
const INZERVA: &str = "[−2]: Look at the top two cards of each other player's library, then put any number of them on the bottom of that library and the rest on top in any order. Scry 2.";
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn library(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.state().library_of(player).iter().copied().collect()
}

fn prompt(waiting: &WaitingFor, expected_chooser: PlayerId) -> &[LibraryTopSet] {
    let WaitingFor::LibraryTopArrangement { chooser, sets } = waiting else {
        panic!("expected library arrangement, got {waiting:?}");
    };
    assert_eq!(*chooser, expected_chooser);
    sets
}

fn ransack_scenario(names: &[&str]) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, names);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Ransack", false, RANSACK)
        .id();
    (scenario.build(), spell)
}

fn ransack_prompt() -> (GameRunner, Vec<ObjectId>) {
    let (mut runner, spell) = ransack_scenario(&["A", "B", "C", "D", "E", "Untouched"]);
    let original = library(&runner, P1);
    runner.state_mut().public_revealed_cards.insert(original[2]);
    runner.cast(spell).target_player(P1).resolve();
    assert_eq!(
        prompt(&runner.state().waiting_for, P0),
        &[LibraryTopSet {
            holder: P1,
            cards: original[..5].to_vec(),
        }]
    );
    (runner, original)
}

fn arrange(holder: PlayerId, top: &[ObjectId], bottom: &[ObjectId]) -> GameAction {
    GameAction::ArrangeLibraryTop {
        arrangements: vec![LibraryTopArrangement {
            holder,
            top: top.to_vec(),
            bottom: bottom.to_vec(),
        }],
    }
}

#[test]
fn ransack_settles_both_piles_and_retires_a_reordered_reveal() {
    let (mut runner, original) = ransack_prompt();
    let [a, b, c, d, e, untouched] = original[..] else {
        panic!("fixture library")
    };
    assert!(runner.state().public_revealed_cards.contains(&c));
    let result = runner.act(arrange(P1, &[b, a], &[e, d, c])).unwrap();
    assert_eq!(library(&runner, P1), [b, a, untouched, e, d, c]);
    assert!(!runner.state().public_revealed_cards.contains(&c));
    assert!(runner.state().stack.is_empty());
    assert!(!result.events.iter().any(is_scry));
}

#[test]
fn invalid_partitions_and_a_stale_prefix_leave_the_library_unchanged() {
    let (mut runner, original) = ransack_prompt();
    let [a, b, c, d, e, untouched] = original[..] else {
        panic!("fixture library")
    };
    for action in [
        arrange(P1, &[a, b], &[c, d, a]),
        arrange(P1, &[a, b], &[c, d, untouched]),
        arrange(P1, &[a, b], &[c, d]),
    ] {
        assert!(runner.act(action).is_err());
        assert_eq!(library(&runner, P1), original);
        assert_eq!(
            prompt(&runner.state().waiting_for, P0)[0].cards,
            original[..5]
        );
    }
    let prefix_card = runner.state_mut().library_of_mut(P1).remove(1);
    runner
        .state_mut()
        .library_of_mut(P1)
        .push_front(prefix_card);
    let stale = library(&runner, P1);
    assert!(runner.act(arrange(P1, &[a, b], &[c, d, e])).is_err());
    assert_eq!(library(&runner, P1), stale);
    assert_ne!(stale, original);
}

#[test]
fn ransack_skips_an_empty_library() {
    let (mut runner, spell) = ransack_scenario(&[]);
    runner.cast(spell).target_player(P1).resolve();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

#[test]
fn only_the_looking_seat_sees_the_offer_and_the_actor_must_be_authorized() {
    let (mut runner, original) = ransack_prompt();
    let chooser = filter_state_for_viewer(runner.state(), P0);
    let holder = filter_state_for_viewer(runner.state(), P1);
    let spectator = filter_state_for_unseated_viewer(runner.state());
    assert_eq!(prompt(&chooser.waiting_for, P0)[0].cards, original[..5]);
    for filtered in [&holder, &spectator] {
        assert_eq!(prompt(&filtered.waiting_for, P0)[0].cards, [ObjectId(0); 5]);
    }
    assert!(runner.state().viewer_knows_card_identity(P0, original[0]));
    assert!(!runner.state().viewer_knows_card_identity(P1, original[0]));
    let attempted = arrange(P1, &original[..5], &[]);
    assert!(apply(runner.state_mut(), P1, attempted).is_err());
    assert_eq!(library(&runner, P1), original);
}

#[test]
fn controlled_chooser_uses_a_typed_interaction_and_old_capability_is_retired() {
    let (mut runner, original) = ransack_prompt();
    let state = runner.state_mut();
    bind_interaction_authority(state, InteractionSessionId("arrangement".to_owned())).unwrap();
    let id = state.active_interaction_slots[0].interaction_id.clone();
    let response = InteractionResponse::LibraryTopArrangement {
        arrangements: vec![InteractionLibraryTopArrangement {
            holder: P1.0,
            top: original[..4].iter().map(|id| id.0).collect(),
            bottom: vec![original[4].0],
        }],
    };
    let answer = InteractionSubmission {
        interaction_id: id,
        response,
    };
    assert!(submit_interaction(state, P1, answer.clone()).is_err());
    state.turn_decision_controller = Some(P1);
    let filtered = filter_state_for_viewer(state, P1);
    let interaction = derive_viewer_interaction(state, &filtered, P1);
    assert!(interaction.opportunities.iter().any(|opportunity| {
        opportunity.interaction_id == answer.interaction_id
            && matches!(&opportunity.response, InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::LibraryTopArrangement { sets, .. }, ..
            } if sets[0].cards[0] == original[0].0)
    }));
    submit_interaction(state, P1, answer.clone()).unwrap();
    assert_eq!(state.library_of(P1).back(), Some(&original[4]));
    assert!(submit_interaction(state, P1, answer).is_err());
}

/// CR 115.1: an announced opponent names the one library arranged, in a
/// three-player game. Synthetic fixture: no printed card arranges "target
/// opponent's library" this way; the nearest printed card is Ransack ("target
/// player's library"), whose text is reused here with the opponent restriction.
#[test]
fn library_arrangement_uses_the_announced_opponent() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Other opponent"])
        .with_library_top(P2, &["Announced opponent"]);
    let oracle = RANSACK.replace("target player's library", "target opponent's library");
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Opponent Arrangement", false, &oracle)
        .id();
    let mut runner = scenario.build();
    let cards = library(&runner, P2);

    runner.cast(spell).target_player(P2).resolve();
    assert_eq!(
        prompt(&runner.state().waiting_for, P0),
        &[LibraryTopSet {
            holder: P2,
            cards: cards.clone()
        }],
    );
    runner.act(arrange(P2, &cards, &[])).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

#[test]
fn engine_ai_candidate_is_a_legal_cross_player_partition() {
    let (mut runner, original) = ransack_prompt();
    let candidates = engine::ai_support::validated_candidate_actions(runner.state());
    let [candidate] = candidates.as_slice() else {
        panic!("expected one bounded candidate")
    };
    let GameAction::ArrangeLibraryTop { arrangements } = &candidate.action else {
        panic!("expected an arrangement candidate");
    };
    assert_eq!(arrangements[0].holder, P1);
    assert!(!arrangements[0].bottom.is_empty());
    runner.act(candidate.action.clone()).unwrap();
    assert_eq!(library(&runner, P1).len(), original.len());
}

fn is_scry(event: &GameEvent) -> bool {
    matches!(
        event,
        GameEvent::PlayerPerformedAction {
            action: PlayerActionKind::Scry,
            ..
        }
    )
}

#[test]
fn inzerva_arranges_every_other_seat_including_teammate_then_scries_once() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for holder in [P0, P1, P2, P3] {
        scenario.with_library_top(holder, &["First", "Second", "Untouched"]);
    }
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Inzerva, Master of Insights", "Inzerva", 4, INZERVA)
        .id();
    scenario.add_creature_from_oracle(
        P1,
        "Kenessos, Priest of Thassa",
        1,
        3,
        "If you would scry a number of cards, scry that many cards plus one instead.",
    );
    let adept = scenario
        .add_creature_from_oracle(
            P1,
            "Flamespeaker Adept",
            2,
            3,
            "Whenever you scry, this creature gets +2/+0 and gains first strike until end of turn.",
        )
        .with_subtypes(vec!["Human", "Shaman"])
        .id();
    let mut runner = scenario.build();
    assert_eq!(runner.state().active_player, P0);
    let original_libraries: Vec<_> = [P0, P2, P3]
        .into_iter()
        .map(|holder| (holder, library(&runner, holder)))
        .collect();

    apply(
        runner.state_mut(),
        P1,
        GameAction::ActivateAbility {
            source_id: walker,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        },
    )
    .unwrap();
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.pass_holding_team().unwrap();
    }
    let sets = prompt(&runner.state().waiting_for, P1);
    assert_eq!(sets.len(), 3);
    let arrangements: Vec<_> = original_libraries
        .iter()
        .map(|(holder, cards)| {
            assert_eq!(
                sets.iter().find(|set| set.holder == *holder).unwrap().cards,
                cards[..2]
            );
            LibraryTopArrangement {
                holder: *holder,
                top: vec![],
                bottom: vec![cards[1], cards[0]],
            }
        })
        .collect();
    let arranged = runner
        .act(GameAction::ArrangeLibraryTop { arrangements })
        .unwrap();
    assert!(!arranged.events.iter().any(is_scry));
    let state = runner.state();
    assert!(!state.stack.iter().any(|entry| entry.source_id == adept));
    assert!(state.pending_trigger.is_none());
    assert!(state.deferred_triggers.is_empty());
    assert!(state.pending_trigger_order.is_none());
    for (holder, cards) in original_libraries {
        assert_eq!(library(&runner, holder), [cards[2], cards[1], cards[0]]);
    }

    let WaitingFor::ScryChoice { player, cards } = runner.state().waiting_for.clone() else {
        panic!("must reach the printed scry tail");
    };
    assert_eq!(player, P1);
    assert_eq!(
        cards.len(),
        3,
        "the scry replacement applies only to the tail"
    );
    let result = runner.act(GameAction::SelectCards { cards }).unwrap();
    assert_eq!(
        result.events.iter().filter(|event| is_scry(event)).count(),
        1
    );
    // CR 701.22d: The Adept triggers once after the printed scry is complete.
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, adept);
}

#[test]
fn inzerva_rejects_an_invalid_second_arrangement_before_settling_either_library() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Scry A", "Scry B"])
        .with_library_top(P1, &["First A", "First B", "First untouched"])
        .with_library_top(P2, &["Second A", "Second B", "Second untouched"]);
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Inzerva, Master of Insights", "Inzerva", 4, INZERVA)
        .id();
    let mut runner = scenario.build();
    let first = library(&runner, P1);
    let second = library(&runner, P2);
    runner.activate(walker, 0).resolve();
    let offered = prompt(&runner.state().waiting_for, P0).to_vec();
    assert_eq!(
        offered,
        [
            LibraryTopSet {
                holder: P1,
                cards: first[..2].to_vec(),
            },
            LibraryTopSet {
                holder: P2,
                cards: second[..2].to_vec(),
            },
        ]
    );

    let mut arrangements = vec![
        LibraryTopArrangement {
            holder: P1,
            top: vec![first[1], first[0]],
            bottom: vec![],
        },
        LibraryTopArrangement {
            holder: P2,
            top: vec![second[1]],
            bottom: vec![second[2]],
        },
    ];
    assert!(runner
        .act(GameAction::ArrangeLibraryTop {
            arrangements: arrangements.clone(),
        })
        .is_err());
    assert_eq!(library(&runner, P1), first);
    assert_eq!(library(&runner, P2), second);
    assert_eq!(prompt(&runner.state().waiting_for, P0), offered.as_slice());

    arrangements[1].bottom = vec![second[0]];
    runner
        .act(GameAction::ArrangeLibraryTop { arrangements })
        .unwrap();
    assert_eq!(library(&runner, P1), [first[1], first[0], first[2]]);
    assert_eq!(library(&runner, P2), [second[1], second[2], second[0]]);
    let WaitingFor::ScryChoice { player: P0, cards } = runner.state().waiting_for.clone() else {
        panic!("the corrected arrangement must resume the scry tail");
    };
    let result = runner.act(GameAction::SelectCards { cards }).unwrap();
    assert_eq!(
        result.events.iter().filter(|event| is_scry(event)).count(),
        1
    );
}

#[test]
fn concession_drops_the_holders_set_and_preserves_the_scry_tail() {
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["First", "Second"])
        .with_library_top(P1, &["Leaves A", "Leaves B"])
        .with_library_top(P2, &["Stays A", "Stays B", "Untouched"]);
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Inzerva, Master of Insights", "Inzerva", 4, INZERVA)
        .id();
    let mut runner = scenario.build();
    runner.activate(walker, 0).resolve();
    let offered = prompt(&runner.state().waiting_for, P0);
    assert_eq!(offered.len(), 2, "the empty seat was skipped");
    let departed = library(&runner, P1);
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    let remaining = prompt(&runner.state().waiting_for, P0);
    assert_eq!(remaining.len(), 1);
    let surviving = remaining[0].cards.clone();
    assert_eq!(remaining[0].holder, P2);
    runner.act(arrange(P2, &surviving, &[])).unwrap();

    let WaitingFor::ScryChoice { player: P0, cards } = runner.state().waiting_for.clone() else {
        panic!("must reach scry after a holder leaves");
    };
    let settled = runner.act(GameAction::SelectCards { cards }).unwrap();
    assert_eq!(
        settled.events.iter().filter(|event| is_scry(event)).count(),
        1
    );
    assert!(library(&runner, P1).is_empty());
    assert!(departed.iter().all(|id| !library(&runner, P2).contains(id)));
}

#[test]
fn ransack_has_one_announced_slot_and_does_nothing_if_that_target_leaves() {
    use engine::types::ability::TargetRef;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::zones::Zone;

    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Will leave"])
        .with_library_top(P2, &["Must not look"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Ransack", false, RANSACK)
        .id();
    let mut runner = scenario.build();
    let original = library(&runner, P2);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!("Ransack must announce a player target");
    };
    assert_eq!(target_slots.len(), 1);
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P1)],
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert_eq!(library(&runner, P2), original);
}

#[test]
fn concession_of_the_only_holder_resumes_the_scry_without_an_empty_prompt() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["First", "Second"])
        .with_library_top(P1, &["Leaves"]);
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Inzerva, Master of Insights", "Inzerva", 4, INZERVA)
        .id();
    let mut runner = scenario.build();
    runner.activate(walker, 0).resolve();
    assert_eq!(prompt(&runner.state().waiting_for, P0)[0].cards.len(), 1);
    apply(
        runner.state_mut(),
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    let WaitingFor::ScryChoice { player: P0, cards } = runner.state().waiting_for.clone() else {
        panic!("the last holder's departure must resume the tail");
    };
    let settled = runner.act(GameAction::SelectCards { cards }).unwrap();
    assert_eq!(
        settled.events.iter().filter(|event| is_scry(event)).count(),
        1
    );
}

#[test]
fn concession_by_the_chooser_discards_the_arrangement_and_scry_tail() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Would scry"])
        .with_library_top(P1, &["Must stay first", "Must stay second"]);
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "Inzerva, Master of Insights", "Inzerva", 4, INZERVA)
        .id();
    let mut runner = scenario.build();
    runner.activate(walker, 0).resolve();
    assert_eq!(prompt(&runner.state().waiting_for, P0).len(), 1);
    let original = library(&runner, P1);
    let result = runner.act(GameAction::Concede { player_id: P0 }).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(library(&runner, P1), original);
    assert!(!result.events.iter().any(is_scry));
}

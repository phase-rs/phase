//! Regression for Memory Jar's delayed per-player discard.
//!
//! The delayed end-step effect is part of the same "each player" ability as
//! the immediate hand exile and draw. Its quantity and target references must
//! retain the player being iterated when the delayed trigger resolves.
//!
//! Also covers CR 406.3 for the cards that exile a whole hand face down.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
    HIDDEN_CARD_NAME,
};
use engine::types::ability::{
    AbilityDefinition, Effect, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MEMORY_JAR_ORACLE: &str = "{T}, Sacrifice this artifact: Each player exiles all cards from their hand face down and draws seven cards. At the beginning of the next end step, each player discards their hand and returns to their hand each card they exiled this way.";

const DUPLICITY_ORACLE: &str = "When this enchantment enters, exile the top five cards of your library face down.\nAt the beginning of your upkeep, you may exile all cards from your hand face down. If you do, put all other cards you own exiled with this enchantment into your hand.\nAt the beginning of your end step, discard a card.\nWhen you lose control of this enchantment, put all cards exiled with this enchantment into their owner's graveyard.";

fn object_zone(runner: &engine::game::scenario::GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn graveyard_contains(
    runner: &engine::game::scenario::GameRunner,
    player: PlayerId,
    object: ObjectId,
) -> bool {
    runner
        .state()
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .is_some_and(|candidate| candidate.graveyard.contains(&object))
}

fn assert_no_unimplemented(effect: &Effect) {
    match effect {
        Effect::Unimplemented { name, .. } => {
            panic!("Memory Jar parsed an unimplemented effect: {name}")
        }
        Effect::CreateDelayedTrigger { effect, .. } => {
            assert_no_unimplemented_ability(effect);
        }
        _ => {}
    }
}

fn assert_no_unimplemented_ability(ability: &AbilityDefinition) {
    assert_no_unimplemented(ability.effect.as_ref());
    if let Some(sub_ability) = ability.sub_ability.as_deref() {
        assert_no_unimplemented_ability(sub_ability);
    }
    if let Some(else_ability) = ability.else_ability.as_deref() {
        assert_no_unimplemented_ability(else_ability);
    }
}

fn find_delayed_ability(ability: &AbilityDefinition) -> Option<&AbilityDefinition> {
    if matches!(ability.effect.as_ref(), Effect::CreateDelayedTrigger { .. }) {
        return Some(ability);
    }
    ability
        .sub_ability
        .as_deref()
        .and_then(find_delayed_ability)
        .or_else(|| {
            ability
                .else_ability
                .as_deref()
                .and_then(find_delayed_ability)
        })
}

/// CR 406.3: each card is face down in exile and neither player, owner
/// included, nor a spectator is shown it.
fn assert_hidden_in_exile(state: &GameState, cards: &[ObjectId]) {
    assert!(!cards.is_empty());
    for id in cards {
        let real = &state.objects[id];
        assert_eq!(real.zone, Zone::Exile, "{}", real.name);
        assert!(real.face_down, "{} is face up", real.name);
        assert_ne!(real.name, HIDDEN_CARD_NAME);
        assert_eq!(
            filter_state_for_unseated_viewer(state).objects[id].name,
            HIDDEN_CARD_NAME,
            "{} shown to a spectator",
            real.name
        );
        for viewer in [P0, P1] {
            assert_eq!(
                filter_state_for_viewer(state, viewer).objects[id].name,
                HIDDEN_CARD_NAME,
                "{} shown to {viewer:?}",
                real.name
            );
        }
    }
}

/// The cards are back in `owner`'s hand, face up and private to that player.
fn assert_returned(state: &GameState, owner: PlayerId, cards: &[ObjectId]) {
    let opponent = if owner == P0 { P1 } else { P0 };
    for id in cards {
        let real = &state.objects[id];
        assert_eq!(real.zone, Zone::Hand, "{}", real.name);
        assert!(!real.face_down);
        assert_eq!(
            filter_state_for_viewer(state, owner).objects[id].name,
            real.name
        );
        assert_eq!(
            filter_state_for_viewer(state, opponent).objects[id].name,
            HIDDEN_CARD_NAME
        );
        assert_eq!(
            filter_state_for_unseated_viewer(state).objects[id].name,
            HIDDEN_CARD_NAME
        );
    }
}

fn hand(scenario: &mut GameScenario, player: PlayerId, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|index| scenario.add_card_to_hand(player, &format!("{player:?} original {index}")))
        .collect()
}

fn libraries(scenario: &mut GameScenario) {
    for index in 0..40 {
        scenario.add_card_to_library_top(P0, &format!("P0 library {index}"));
        scenario.add_card_to_library_top(P1, &format!("P1 library {index}"));
    }
}

/// Answer prompts and pass priority until `done` holds with an empty stack.
fn drive(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() && done(runner.state()) {
                    return;
                }
                GameAction::PassPriority
            }
            WaitingFor::OrderTriggers { .. } => {
                runner.advance_until_stack_empty();
                continue;
            }
            WaitingFor::DiscardChoice { cards, count, .. }
            | WaitingFor::EffectZoneChoice { cards, count, .. } => GameAction::SelectCards {
                cards: cards.into_iter().take(count).collect(),
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::TargetSelection { .. } | WaitingFor::TriggerTargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("driver action");
    }
    panic!("condition never reached: {:?}", runner.state().phase);
}

fn drive_to(runner: &mut GameRunner, turn: u32, phase: Phase) {
    drive(runner, |state| {
        state.turn_number == turn && state.phase == phase
    });
}

#[test]
fn memory_jar_delayed_discard_stays_scoped_to_each_player() {
    assert_jar_scenario("Memory Jar");
}

#[test]
fn magus_of_the_jar_hides_and_returns_each_hand() {
    assert_jar_scenario("Magus of the Jar");
}

fn assert_jar_scenario(name: &str) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let jar = if name == "Memory Jar" {
        scenario
            .add_creature_from_oracle(P0, name, 0, 0, MEMORY_JAR_ORACLE)
            .as_artifact()
            .id()
    } else {
        let oracle = MEMORY_JAR_ORACLE.replace("artifact", "creature");
        scenario
            .add_creature_from_oracle(P0, name, 3, 3, &oracle)
            .id()
    };

    let p0_hand: Vec<_> = (0..7)
        .map(|index| scenario.add_card_to_hand(P0, &format!("P0 original {index}")))
        .collect();
    let p1_hand: Vec<_> = (0..7)
        .map(|index| scenario.add_card_to_hand(P1, &format!("P1 original {index}")))
        .collect();
    for index in 0..20 {
        scenario.add_card_to_library_top(P0, &format!("P0 library padding {index}"));
        scenario.add_card_to_library_top(P1, &format!("P1 library padding {index}"));
    }
    let p0_draws: Vec<_> = (0..7)
        .map(|index| scenario.add_card_to_library_top(P0, &format!("P0 draw {index}")))
        .collect();
    let p1_draws: Vec<_> = (0..7)
        .map(|index| scenario.add_card_to_library_top(P1, &format!("P1 draw {index}")))
        .collect();

    let mut runner = scenario.build();
    let jar_ability = runner.state().objects[&jar].abilities[0].clone();
    assert_no_unimplemented_ability(&jar_ability);
    let delayed_ability = find_delayed_ability(&jar_ability).expect("Memory Jar delayed ability");
    let Effect::CreateDelayedTrigger {
        effect,
        uses_tracked_set: true,
        ..
    } = delayed_ability.effect.as_ref()
    else {
        unreachable!("find_delayed_ability returned a non-delayed ability");
    };
    assert!(matches!(
        effect.effect.as_ref(),
        Effect::Discard {
            count: QuantityExpr::Ref {
                qty: QuantityRef::HandSize {
                    player: engine::types::ability::PlayerScope::ScopedPlayer
                }
            },
            ..
        }
    ));
    let Some(return_effect) = effect.sub_ability.as_deref() else {
        panic!("Memory Jar delayed return");
    };
    assert!(matches!(
        return_effect.effect.as_ref(),
        Effect::ChangeZoneAll {
            origin: Some(Zone::Exile),
            destination: Zone::Hand,
            target: TargetFilter::TrackedSetFiltered {
                caused_by: Some(engine::types::ability::ThisWayCause::Exiled),
                ..
            },
            ..
        }
    ));

    let outcome = runner.activate(jar, 0).pay_with(&[jar]).resolve();
    let originals: Vec<_> = p0_hand.iter().chain(p1_hand.iter()).copied().collect();
    let moved_original = |event: &GameEvent| {
        matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. }
            if originals.contains(object_id))
    };
    assert!(outcome.events().iter().any(moved_original));
    for viewer in [P0, P1] {
        assert!(
            !filter_events_for_viewer(outcome.events(), runner.state(), viewer)
                .iter()
                .any(moved_original)
        );
    }
    assert_hidden_in_exile(runner.state(), &originals);
    for (viewer, draws) in [(P0, &p0_draws), (P1, &p1_draws)] {
        let seen = filter_state_for_viewer(runner.state(), viewer);
        for id in draws {
            assert_eq!(seen.objects[id].name, runner.state().objects[id].name);
        }
    }

    assert_eq!(runner.state().delayed_triggers.len(), 1);
    for object in p0_hand.iter().chain(p1_hand.iter()) {
        assert_eq!(object_zone(&runner, *object), Zone::Exile);
    }
    for object in p0_draws.iter().chain(p1_draws.iter()) {
        assert_eq!(object_zone(&runner, *object), Zone::Hand);
    }

    runner.advance_to_end_step();
    runner.advance_until_stack_empty();

    assert_returned(runner.state(), P0, &p0_hand);
    assert_returned(runner.state(), P1, &p1_hand);
    for object in &p0_hand {
        assert_eq!(object_zone(&runner, *object), Zone::Hand);
        assert!(!graveyard_contains(&runner, P0, *object));
    }
    for object in &p1_hand {
        assert_eq!(object_zone(&runner, *object), Zone::Hand);
        assert!(!graveyard_contains(&runner, P1, *object));
    }
    for object in &p0_draws {
        assert_eq!(object_zone(&runner, *object), Zone::Graveyard);
        assert!(graveyard_contains(&runner, P0, *object));
    }
    for object in &p1_draws {
        assert_eq!(object_zone(&runner, *object), Zone::Graveyard);
        assert!(graveyard_contains(&runner, P1, *object));
    }

    assert_eq!(
        runner.state().players[0].graveyard.len(),
        p0_draws.len() + 1
    );
    assert_eq!(runner.state().players[1].graveyard.len(), p1_draws.len());
}

fn add_jar(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Memory Jar", 0, 0, MEMORY_JAR_ORACLE)
        .as_artifact()
        .id()
}

#[test]
fn memory_jar_returns_nothing_to_a_player_who_had_no_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jar = add_jar(&mut scenario, P0);
    let p0_hand = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(jar, 0).pay_with(&[jar]).resolve();
    assert_hidden_in_exile(runner.state(), &p0_hand);
    let turn = runner.state().turn_number;
    drive_to(&mut runner, turn, Phase::End);

    assert_returned(runner.state(), P0, &p0_hand);
    assert_eq!(runner.state().players[0].hand.len(), 3);
    assert!(runner.state().players[1].hand.is_empty());
    assert_eq!(runner.state().players[1].graveyard.len(), 7);
}

#[test]
fn two_memory_jars_each_return_their_own_exiled_cards() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = add_jar(&mut scenario, P0);
    let second = add_jar(&mut scenario, P0);
    let p0_hand = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(first, 0).pay_with(&[first]).resolve();
    let first_draws: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    runner.activate(second, 0).pay_with(&[second]).resolve();
    assert_hidden_in_exile(runner.state(), &p0_hand);
    assert_hidden_in_exile(runner.state(), &first_draws);
    let second_draws: Vec<_> = runner.state().players[0].hand.iter().copied().collect();

    for _ in 0..50 {
        if matches!(runner.state().waiting_for, WaitingFor::OrderTriggers { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("reach end step");
    }
    let WaitingFor::OrderTriggers { triggers, .. } = runner.state().waiting_for.clone() else {
        panic!("expected both delayed triggers to be ordered");
    };
    let index_of = |jar| {
        triggers
            .iter()
            .position(|trigger| trigger.source_id == jar)
            .expect("delayed trigger of this Jar")
    };
    // Index 0 goes on the bottom, so the first Jar's trigger resolves first.
    let order = vec![index_of(second), index_of(first)];
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("order triggers");
    assert_eq!(runner.state().stack.len(), 2);
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("resolve first");
    }
    assert_eq!(runner.state().stack.len(), 1);

    assert_returned(runner.state(), P0, &p0_hand);
    assert_hidden_in_exile(runner.state(), &first_draws);
    let in_zone = |runner: &GameRunner, ids: &[ObjectId], zone| {
        ids.iter().all(|id| object_zone(runner, *id) == zone)
    };
    assert!(in_zone(&runner, &second_draws, Zone::Graveyard));

    runner.advance_until_stack_empty();

    // The later trigger discards what the earlier one returned.
    assert_returned(runner.state(), P0, &first_draws);
    assert!(in_zone(&runner, &p0_hand, Zone::Graveyard));
}

#[test]
fn memory_jar_activated_by_the_nonactive_player_hides_both_hands() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let jar = add_jar(&mut scenario, P1);
    let p0_hand = hand(&mut scenario, P0, 2);
    let p1_hand = hand(&mut scenario, P1, 2);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.activate(jar, 0).pay_with(&[jar]).resolve();
    let originals: Vec<_> = p0_hand.iter().chain(p1_hand.iter()).copied().collect();
    assert_hidden_in_exile(runner.state(), &originals);
    let turn = runner.state().turn_number;
    drive_to(&mut runner, turn, Phase::End);

    assert_returned(runner.state(), P0, &p0_hand);
    assert_returned(runner.state(), P1, &p1_hand);
}

#[test]
#[ignore = "known limitation (tracked in the PR description): Duplicity leaving the battlefield leaves its cards in exile (CR 603.10d)"]
fn duplicity_leaving_puts_the_pile_into_the_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let duplicity = scenario
        .add_spell_to_hand_from_oracle(P0, "Duplicity", false, DUPLICITY_ORACLE)
        .as_enchantment()
        .id();
    let destroy = scenario
        .add_spell_to_hand_from_oracle(P0, "Test Removal", true, "Destroy target enchantment.")
        .id();
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(duplicity).resolve();
    drive(&mut runner, |_| true);
    let pile: Vec<_> = runner.state().exile.iter().copied().collect();
    assert_eq!(pile.len(), 5);

    runner.cast(destroy).target_object(duplicity).resolve();
    drive(&mut runner, |_| true);

    assert_eq!(object_zone(&runner, duplicity), Zone::Graveyard);
    for id in &pile {
        assert_eq!(object_zone(&runner, *id), Zone::Graveyard);
    }
}

fn cast_ignorant_bliss() -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bliss = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Ignorant Bliss",
            true,
            "Exile all cards from your hand face down. At the beginning of the next end step, return those cards to your hand, then draw a card.",
        )
        .id();
    let originals = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(bliss).resolve();
    (runner, originals)
}

#[test]
fn ignorant_bliss_hides_the_hand() {
    let (runner, originals) = cast_ignorant_bliss();

    assert_hidden_in_exile(runner.state(), &originals);
}

#[test]
#[ignore = "known limitation (tracked in the PR description): Ignorant Bliss's delayed return leaves the cards in exile, as at base (CR 603.7)"]
fn ignorant_bliss_returns_the_hand_at_the_end_step() {
    let (mut runner, originals) = cast_ignorant_bliss();
    let turn = runner.state().turn_number;
    drive_to(&mut runner, turn, Phase::End);

    assert_returned(runner.state(), P0, &originals);
}

#[test]
fn bottled_cloister_hides_the_hand_until_the_controllers_upkeep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(
            P0,
            "Bottled Cloister",
            0,
            0,
            "At the beginning of each opponent's upkeep, exile all cards from your hand face down.\nAt the beginning of your upkeep, return all cards you own exiled with this artifact to your hand, then draw a card.",
        )
        .as_artifact();
    let originals = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    drive_to(&mut runner, turn + 1, Phase::Upkeep);
    assert_hidden_in_exile(runner.state(), &originals);
    drive_to(&mut runner, turn + 2, Phase::Upkeep);

    assert_returned(runner.state(), P0, &originals);
}

/// Duplicity and Moonring Mirror: the upkeep swap brings the older face-down
/// cards to hand and leaves the newly exiled hand hidden.
fn assert_hand_swap(runner: &mut GameRunner, originals: &[ObjectId]) {
    let turn = runner.state().turn_number;
    drive_to(runner, turn + 1, Phase::Upkeep);
    let pile: Vec<_> = runner.state().exile.iter().copied().collect();
    assert_hidden_in_exile(runner.state(), &pile);
    let in_hand: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    assert!(originals.iter().all(|id| in_hand.contains(id)));
    let sorted = |mut ids: Vec<ObjectId>| {
        ids.sort_by_key(|id| id.0);
        ids
    };

    drive_to(runner, turn + 2, Phase::Upkeep);

    let newly_exiled: Vec<_> = runner.state().exile.iter().copied().collect();
    // The whole hand moved, and nothing else stayed behind.
    assert_eq!(sorted(newly_exiled.clone()), sorted(in_hand));
    assert_hidden_in_exile(runner.state(), &newly_exiled);
    assert_returned(runner.state(), P0, &pile);
}

#[test]
fn duplicity_keeps_swapped_hands_hidden() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let duplicity = scenario
        .add_spell_to_hand_from_oracle(P0, "Duplicity", false, DUPLICITY_ORACLE)
        .as_enchantment()
        .id();
    let originals = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(duplicity).resolve();
    drive(&mut runner, |_| true);
    assert_eq!(runner.state().exile.len(), 5);
    // The end-step trigger discards one original before the swap.
    let turn = runner.state().turn_number;
    drive_to(&mut runner, turn, Phase::End);
    let kept: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|id| originals.contains(id)));

    assert_hand_swap(&mut runner, &kept);
}

#[test]
fn moonring_mirror_keeps_swapped_hands_hidden() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(
            P0,
            "Moonring Mirror",
            0,
            0,
            "Whenever you draw a card, exile the top card of your library face down.\nAt the beginning of your upkeep, you may exile all cards from your hand face down. If you do, put all other cards you own exiled with this artifact into your hand.",
        )
        .as_artifact();
    let originals = hand(&mut scenario, P0, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();
    // The first upkeep swaps with an empty pile, so drive past it: the draw on
    // that turn is what stocks the pile for the next upkeep.
    let turn = runner.state().turn_number;
    drive_to(&mut runner, turn + 2, Phase::PreCombatMain);
    let pile: Vec<_> = runner
        .state()
        .exile
        .iter()
        .copied()
        .filter(|id| !originals.contains(id))
        .collect();
    assert_hidden_in_exile(runner.state(), &originals);
    assert_hidden_in_exile(runner.state(), &pile);
    let drawn: Vec<_> = runner.state().players[0].hand.iter().copied().collect();
    assert_eq!(drawn.len(), 1);

    drive_to(&mut runner, turn + 4, Phase::Upkeep);

    assert_hidden_in_exile(runner.state(), &drawn);
    assert_returned(runner.state(), P0, &originals);
    assert_returned(runner.state(), P0, &pile);
}

fn resolve_induced_amnesia() -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let amnesia = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Induced Amnesia",
            false,
            "When this enchantment enters, target player exiles all cards from their hand face down, then draws that many cards.\nWhen this enchantment is put into a graveyard from the battlefield, return the exiled cards to their owner's hand.",
        )
        .as_enchantment()
        .id();
    let destroy = scenario
        .add_spell_to_hand_from_oracle(P0, "Test Removal", true, "Destroy target enchantment.")
        .id();
    let originals = hand(&mut scenario, P1, 3);
    libraries(&mut scenario);
    let mut runner = scenario.build();

    runner.cast(amnesia).target_player(P1).resolve();
    drive(&mut runner, |_| true);
    (runner, amnesia, destroy, originals)
}

#[test]
fn induced_amnesia_hides_the_hand_and_draws_that_many() {
    let (runner, _, _, originals) = resolve_induced_amnesia();

    assert_hidden_in_exile(runner.state(), &originals);
    assert_eq!(runner.state().players[1].hand.len(), originals.len());
}

#[test]
#[ignore = "known limitation (tracked in the PR description): Induced Amnesia's graveyard trigger leaves the cards in exile, as at base (CR 603.2)"]
fn induced_amnesia_graveyard_trigger_returns_the_hand() {
    let (mut runner, amnesia, destroy, originals) = resolve_induced_amnesia();

    runner.cast(destroy).target_object(amnesia).resolve();
    drive(&mut runner, |_| true);

    assert_eq!(object_zone(&runner, amnesia), Zone::Graveyard);
    assert_returned(runner.state(), P1, &originals);
}

#[test]
fn suppress_hides_the_targeted_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let suppress = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Suppress",
            false,
            "Target player exiles all cards from their hand face down. At the beginning of the end step of that player's next turn, that player returns those cards to their hand.",
        )
        .id();
    let originals = hand(&mut scenario, P1, 3);
    let mut runner = scenario.build();

    runner.cast(suppress).target_player(P1).resolve();

    assert_hidden_in_exile(runner.state(), &originals);
}

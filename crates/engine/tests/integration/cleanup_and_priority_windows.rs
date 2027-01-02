//! Cleanup's turn-based transaction: choose all, consult all, deliver, expire,
//! then perform SBAs and place the waiting batch (CR 514.1 + CR 514.3a + CR 805.6).

use engine::game::engine::apply;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::match_flow::apply_trusted_match_forfeit;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, ReplacementDefinition, ReplacementMode};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    ActivePlayerControl, GameState, PersistedGameState, PriorityPassingMode,
    StagedBatchMemberState, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::match_config::{MatchConfig, MatchForfeitCause, MatchPhase, MatchType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::resolution::LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION;
use engine::types::zones::Zone;
use serde_json::Value;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);
const SEATS: [PlayerId; 4] = [P0, P1, P2, P3];
const HEROES: [PlayerId; 4] = [P1, P2, P3, P0];
// Verbatim Scryfall Oracle text; fixture-backed cards below use the committed MTGJSON export.
const TOWER: &str = "You have no maximum hand size.\n{T}: Add {C}.";
const PROFUSION: &str =
    "Skip your draw step.\nWhenever you play a card, draw a card.\nYour maximum hand size is two.";
const NIBBLER: &str = "Flying\nYour maximum hand size is reduced by two.";
const GNAT: &str = "Each opponent's maximum hand size is reduced by one.";
const OIL: &str = "This enchantment enters with seven hour counters on it.\nAt the beginning of your draw step, draw an additional card and remove two hour counters from this enchantment.\nYour maximum hand size is equal to the number of hour counters on this enchantment.\nWhenever you discard a card, you lose 1 life.";
const RIP: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";
const MADNESS: &str = "Up to two target creatures each get +1/+0 and gain first strike until end of turn. (They deal combat damage before creatures without first strike.)\nMadness {1}{R} (If you discard this card, discard it into exile. When you do, cast it for its madness cost or put it into your graveyard.)";
const NERD_RAGE: &str = "Enchant creature\nWhen this Aura enters, draw two cards.\nEnchanted creature has \"You have no maximum hand size\" and \"Whenever this creature attacks, if you have ten or more cards in hand, it gets +10/+10 until end of turn.\"";
const SEA_GATE: &str = "Draw cards equal to the number of cards in your hand plus one. You have no maximum hand size for the rest of the game.";

fn passing_mode(runner: &mut GameRunner, seat: PlayerId) {
    apply(
        runner.state_mut(),
        seat,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .unwrap();
}

fn full_control(mut runner: GameRunner) -> GameRunner {
    let seats: Vec<_> = runner.state().players.iter().map(|p| p.id).collect();
    for seat in seats {
        passing_mode(&mut runner, seat);
    }
    runner
}

fn pass_cycle(state: &mut GameState, seats: &[PlayerId]) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for &seat in seats {
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{seat:?} is to pass at {:?} in {:?}",
            state.waiting_for,
            state.phase
        );
        events.extend(apply(state, seat, GameAction::PassPriority).unwrap().events);
    }
    events
}

fn wire(state: &GameState) -> Value {
    serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap()
}

fn decode(value: Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(value)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| error.to_string())
}

fn checked(state: &GameState) -> GameState {
    decode(wire(state)).expect("checked cleanup save restores")
}

fn order_prompt(actor: PlayerId, seats: &[PlayerId]) -> WaitingFor {
    WaitingFor::NamedChoice {
        substituted_quality: None,
        purpose: None,
        prior_quality_choices: vec![],
        player: actor,
        choice_type: ChoiceType::player(),
        options: seats.iter().map(|seat| seat.0.to_string()).collect(),
        source: None,
        persist_player: None,
        free_entry: None,
        decision_subject_id: None,
    }
}

fn choose_head(state: &mut GameState, actor: PlayerId, offered: &[PlayerId], first: PlayerId) {
    assert_eq!(state.waiting_for, order_prompt(actor, offered));
    let action = GameAction::ChooseOption {
        choice: first.0.to_string(),
    };
    assert!(engine::ai_support::legal_actions(state).contains(&action));
    apply(state, actor, action).unwrap();
}

fn check_discard(state: &GameState, seat: PlayerId, hand: &[ObjectId], excess: usize) {
    let WaitingFor::DiscardToHandSize {
        player,
        count,
        cards,
    } = &state.waiting_for
    else {
        panic!("expected discard, got {:?}", state.waiting_for);
    };
    assert_eq!((*player, *count), (seat, excess));
    assert_eq!(cards.as_slice(), hand);
}

fn islands(sc: &mut GameScenario, seat: PlayerId, count: usize) -> Vec<ObjectId> {
    let db = crate::support::shared_card_db().unwrap();
    (0..count)
        .map(|_| sc.add_real_card(seat, "Island", Zone::Hand, db))
        .collect()
}

fn discard(state: &mut GameState, seat: PlayerId, cards: &[ObjectId]) -> Vec<GameEvent> {
    apply(
        state,
        seat,
        GameAction::SelectCards {
            cards: cards.to_vec(),
        },
    )
    .unwrap()
    .events
}

fn assert_private(state: &GameState) {
    assert!(state.pending_cleanup_discards.is_some());
    let before = wire(state);
    for view in state
        .players
        .iter()
        .map(|p| engine::game::visibility::filter_state_for_viewer(state, p.id))
        .chain(std::iter::once(
            engine::game::visibility::filter_state_for_unseated_viewer(state),
        ))
    {
        assert!(view.pending_cleanup_discards.is_none());
        assert!(view.resolution_stack.is_empty());
        assert!(serde_json::to_value(view)
            .unwrap()
            .get("pending_cleanup_discards")
            .is_none());
    }
    for viewer in [P2, P3]
        .into_iter()
        .filter(|seat| usize::from(seat.0) < state.players.len())
    {
        let view = engine::game::visibility::filter_state_for_viewer(state, viewer);
        for seat in [P0, P1] {
            for id in &state.players[usize::from(seat.0)].hand {
                assert!(view
                    .objects
                    .get(id)
                    .is_none_or(|object| object.name != "Island"));
            }
        }
        if let Some(batch) = &state.pending_cleanup_discards {
            for (_, card) in &batch.selected {
                assert!(view
                    .objects
                    .get(&card.object_id)
                    .is_none_or(|object| object.name != "Island"));
            }
        }
    }
    assert_eq!(wire(state), before, "projection does not mutate authority");
}

// Answers only the staged replacement/order surfaces, not arbitrary card effects.
fn finish_replacements(state: &mut GameState) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..100 {
        let action = match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => GameAction::ChooseOption {
                choice: options[0].clone(),
            },
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::ReplacementDecisionOrder { .. } => engine::ai_support::legal_actions(state)
                .into_iter()
                .next()
                .expect("published held-decision reply"),
            WaitingFor::Priority { .. } => return events,
            other => panic!("unexpected staged completion {other:?}"),
        };
        let actor = state.waiting_for.acting_player().unwrap();
        events.extend(apply(state, actor, action).unwrap().events);
    }
    panic!("staged replacement cohort did not complete");
}

fn once(events: &[GameEvent], card: ObjectId, owner: PlayerId) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event,
        GameEvent::Discarded { player_id, object_id, source_id: None }
            if *player_id == owner && *object_id == card))
            .count(),
        1
    );
}

#[test]
fn shared_cleanup_uses_each_heads_maximum_and_waits_for_all_choices() {
    for tower in [false, true] {
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::End);
        if tower {
            sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
        }
        let first = islands(&mut sc, P0, 9);
        let second = islands(&mut sc, P1, 8);
        islands(&mut sc, P2, 9);
        let mut runner = full_control(sc.build());
        let turn = runner.state().turn_number;
        pass_cycle(runner.state_mut(), &SEATS);
        let start = runner.state().clone();
        for [head, tail] in [[P0, P1], [P1, P0]] {
            let mut state = start.clone();
            if !tower {
                assert_eq!(state.waiting_for, order_prompt(P0, &[P0, P1]));
                assert!(apply(
                    &mut state,
                    P2,
                    GameAction::ChooseOption { choice: "0".into() }
                )
                .is_err());
                assert!(apply(
                    &mut state,
                    P0,
                    GameAction::ChooseOption { choice: "2".into() }
                )
                .is_err());
                choose_head(&mut state, P0, &[P0, P1], head);
                let (cards, count) = if head == P0 {
                    (&first, 2)
                } else {
                    (&second, 1)
                };
                check_discard(&state, head, cards, count);
                let mut reversed = cards.clone();
                reversed.reverse();
                apply(
                    &mut state,
                    head,
                    GameAction::ReorderHand { order: reversed },
                )
                .unwrap();
                let mut duplicate = wire(&state);
                let offered = duplicate["state"]["waiting_for"]["data"]["cards"]
                    .as_array_mut()
                    .unwrap();
                offered[0] = offered[1].clone();
                assert!(decode(duplicate).is_err());
                state = checked(&state);
                let chosen = &cards[..count];
                assert!(apply(
                    &mut state,
                    head,
                    GameAction::SelectCards {
                        cards: vec![chosen[0]; count + 1]
                    }
                )
                .is_err());
                discard(&mut state, head, chosen);
                assert_eq!(state.players[0].hand.len(), 9);
                assert_eq!(state.players[1].hand.len(), 8);
                assert_private(&state);
                state = checked(&state);
                let (cards, count) = if tail == P0 {
                    (&first, 2)
                } else {
                    (&second, 1)
                };
                check_discard(&state, tail, cards, count);
                discard(&mut state, tail, &cards[..count]);
            } else {
                check_discard(&state, P1, &second, 1);
                assert!(state.pending_cleanup_discards.is_some());
                state = checked(&state);
                discard(&mut state, P1, &second[..1]);
            }
            assert_eq!(state.players[0].hand.len(), if tower { 9 } else { 7 });
            assert_eq!(state.players[1].hand.len(), 7);
            assert_eq!(state.players[2].hand.len(), 9);
            assert_eq!((state.active_player, state.turn_number), (P2, turn + 1));
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P2 });
            assert!(state.pending_cleanup_discards.is_none());
        }
    }
}

#[test]
fn shared_cleanup_finishes_both_hands_across_discard_replacements() {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    for seat in [P2, P3] {
        sc.add_enchantment_from_oracle(seat, "Rest in Peace", RIP);
    }
    let hands = [islands(&mut sc, P0, 8), islands(&mut sc, P1, 8)];
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    let start = runner.state().clone();
    for [first, second] in [[P0, P1], [P1, P0]] {
        let mut state = start.clone();
        choose_head(&mut state, P0, &[P0, P1], first);
        for seat in [first, second] {
            let events = discard(&mut state, seat, &hands[usize::from(seat.0)][..1]);
            assert!(!events.iter().any(|event| matches!(
                event,
                GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
            )));
            assert!(hands
                .iter()
                .all(|hand| state.objects[&hand[0]].zone == Zone::Hand));
        }
        assert_private(&state);
        choose_head(&mut state, P0, &[P0, P1], second);
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == second)
        );
        let partial = apply(
            &mut state,
            second,
            GameAction::ChooseReplacement { index: 0 },
        )
        .unwrap();
        assert!(!partial.events.iter().any(|event| matches!(
            event,
            GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
        )));
        assert!(hands
            .iter()
            .all(|hand| state.objects[&hand[0]].zone == Zone::Hand));
        assert!(
            matches!(state.waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == first)
        );
        let mut missing = state.clone();
        missing.pending_cleanup_discards = None;
        assert!(decode(wire(&missing)).is_err());
        let mut populated = state.clone();
        populated
            .pending_cleanup_discards
            .as_mut()
            .unwrap()
            .legacy_offered = Some((first, 1));
        assert!(decode(wire(&populated)).is_err());
        let mut frozen = state.clone();
        frozen
            .pending_cleanup_discards
            .as_mut()
            .unwrap()
            .requirements
            .push((first, 1));
        assert!(decode(wire(&frozen)).is_err());
        let mut outstanding = state.clone();
        outstanding
            .pending_cleanup_discards
            .as_mut()
            .unwrap()
            .choices
            .push_back((first, 1));
        assert!(decode(wire(&outstanding)).is_err());
        let mut selected = state.clone();
        let pin = ObjectIncarnationRef::from_object(&selected.objects[&hands[0][0]]);
        selected
            .pending_cleanup_discards
            .as_mut()
            .unwrap()
            .selected
            .push_back((P0, pin));
        assert!(decode(wire(&selected)).is_err());
        for (field, value) in [
            (
                "expected_origin",
                serde_json::to_value(Zone::Battlefield).unwrap(),
            ),
            ("owner", serde_json::to_value(P2).unwrap()),
        ] {
            // Mutate the admitted wire, not the validating writer's native input.
            let mut bad = wire(&state);
            let frame = bad["state"]["resolution_frames"]["frames"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|frame| frame["type"] == "BatchDelivery")
                .unwrap();
            frame["data"]["staged"]["members"][0][field] = value;
            assert!(decode(bad).is_err());
        }
        let mut restored = checked(&state);
        for candidate in [&mut state, &mut restored] {
            let events = apply(candidate, first, GameAction::ChooseReplacement { index: 1 })
                .unwrap()
                .events;
            for (hand, seat) in hands.iter().zip([P0, P1]) {
                assert_eq!(candidate.objects[&hand[0]].zone, Zone::Exile);
                assert_eq!(candidate.players[usize::from(seat.0)].hand.len(), 7);
                once(&events, hand[0], seat);
            }
            assert!(candidate.pending_cleanup_discards.is_none());
            assert_eq!(candidate.active_player, P2);
            assert_eq!(candidate.waiting_for, WaitingFor::Priority { player: P2 });
            checked(candidate);
        }
    }
}

#[test]
fn checked_restore_rejects_mixed_cleanup_request_families() {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    for seat in [P2, P3] {
        sc.add_enchantment_from_oracle(seat, "Rest in Peace", RIP);
    }
    let hands = [islands(&mut sc, P0, 8), islands(&mut sc, P1, 8)];
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    choose_head(runner.state_mut(), P0, &[P0, P1], P0);
    for seat in [P0, P1] {
        check_discard(runner.state(), seat, &hands[usize::from(seat.0)], 1);
        discard(runner.state_mut(), seat, &hands[usize::from(seat.0)][..1]);
    }
    choose_head(runner.state_mut(), P0, &[P0, P1], P1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    let partial = apply(
        runner.state_mut(),
        P1,
        GameAction::ChooseReplacement { index: 0 },
    )
    .unwrap();
    assert!(!partial.events.iter().any(|event| matches!(
        event,
        GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
    )));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let staged = runner
        .state()
        .active_batch_delivery()
        .unwrap()
        .staged
        .as_ref()
        .unwrap();
    assert_eq!(staged.members.len(), 2);
    let approved = staged
        .members
        .iter()
        .position(|member| member.state == StagedBatchMemberState::Approved)
        .expect("one consulted member is approved while its teammate is still asking");
    assert_eq!(staged.members[approved].identity.object_id, hands[1][0]);
    for legacy in [false, true] {
        let mut valid = wire(runner.state());
        if legacy {
            // A legacy label does not exempt an already-present current cohort.
            valid["state"]["resolution_state_version"] =
                LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION.into();
        }
        let mut restored = decode(valid.clone()).expect("unmodified cohort restores");
        let mut bad = valid;
        let frame = bad["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|frame| frame["type"] == "BatchDelivery")
            .unwrap();
        frame["data"]["staged"]["members"][approved]["request"]["cause"] = serde_json::to_value(
            engine::types::game_state::PendingBatchZoneChangeCause::StateBasedAction,
        )
        .unwrap();
        assert!(
            decode(bad).is_err(),
            "mixed cleanup/ordinary requests must be refused"
        );
        // CR 701.9a + CR 614.6: Rest in Peace redirects both discards, not their bookkeeping.
        let events = apply(
            &mut restored,
            P0,
            GameAction::ChooseReplacement { index: 1 },
        )
        .unwrap()
        .events;
        for (hand, seat) in hands.iter().zip([P0, P1]) {
            assert_eq!(restored.objects[&hand[0]].zone, Zone::Exile);
            assert_eq!(restored.players[usize::from(seat.0)].hand.len(), 7);
            once(&events, hand[0], seat);
        }
        assert!(restored.pending_cleanup_discards.is_none());
        assert_eq!(restored.waiting_for, WaitingFor::Priority { player: P2 });
    }
}

#[test]
fn same_hand_order_and_interrupted_multi_discard_survive_restore() {
    let db = crate::support::shared_card_db().unwrap();
    for replacements in [false, true] {
        for reverse in [false, true] {
            let mut sc = GameScenario::new();
            sc.at_phase(Phase::End);
            let mut hand = islands(&mut sc, P0, 8);
            hand.push(sc.add_real_card(P0, "Forest", Zone::Hand, db));
            if replacements {
                for _ in 0..2 {
                    sc.add_enchantment_from_oracle(P1, "Rest in Peace", RIP);
                }
            }
            let mut runner = full_control(sc.build());
            pass_cycle(runner.state_mut(), &[P0, P1]);
            check_discard(runner.state(), P0, &hand, 2);
            let mut state = checked(runner.state());
            let picks = if reverse {
                vec![hand[8], hand[0]]
            } else {
                vec![hand[0], hand[8]]
            };
            let mut events = discard(&mut state, P0, &picks);
            if replacements {
                assert!(picks.iter().all(|id| state.objects[id].zone == Zone::Hand));
                state = checked(&state);
                events.extend(finish_replacements(&mut state));
            } else {
                assert!(state.players[0]
                    .graveyard
                    .iter()
                    .rev()
                    .take(2)
                    .copied()
                    .eq(picks.iter().rev().copied()));
            }
            for id in picks {
                assert_eq!(
                    state.objects[&id].zone,
                    if replacements {
                        Zone::Exile
                    } else {
                        Zone::Graveyard
                    }
                );
                once(&events, id, P0);
            }
            assert_eq!(state.players[0].hand.len(), 7);
            assert!(state.pending_cleanup_discards.is_none());
            assert_eq!(state.active_player, P1);
        }
    }
}

fn synthetic_optional_discard_runner(
    mut sc: GameScenario,
    hand_size: usize,
) -> (GameRunner, Vec<ObjectId>) {
    // No printed card has an optional no-op discard replacement. Abandon Reason's
    // printed madness (MADNESS above) is the nearest containing-event shape.
    sc.at_phase(Phase::End);
    let source = sc
        .add_artifact_from_oracle(P0, "Synthetic optional discard consultation", "")
        .id();
    let hand = islands(&mut sc, P0, hand_size);
    let mut runner = full_control(sc.build());
    let definition = ReplacementDefinition::new(ReplacementEvent::Discard)
        .mode(ReplacementMode::Optional { decline: None })
        .description("synthetic optional no-op discard".into());
    let object = runner.state_mut().objects.get_mut(&source).unwrap();
    // Checked restore rebuilds live characteristics from base, including this fixture.
    std::sync::Arc::make_mut(&mut object.base_replacement_definitions).push(definition.clone());
    object.replacement_definitions.push(definition);
    (runner, hand)
}

#[test]
fn outer_discard_accept_and_decline_restore_without_early_delivery() {
    // No printed card has an optional no-op discard replacement. Madness
    // (Abandon Reason below) is the nearest printed containing-event shape.
    for index in [0, 1] {
        let (mut runner, hand) = synthetic_optional_discard_runner(GameScenario::new(), 8);
        pass_cycle(runner.state_mut(), &[P0, P1]);
        let events = discard(runner.state_mut(), P0, &hand[..1]);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })));
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        let staged = runner
            .state()
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        assert_eq!(
            staged.members[0].state,
            StagedBatchMemberState::OuterConsulting
        );
        let mut state = checked(runner.state());
        let events = apply(&mut state, P0, GameAction::ChooseReplacement { index })
            .unwrap()
            .events;
        once(&events, hand[0], P0);
        assert_eq!(state.objects[&hand[0]].zone, Zone::Graveyard);
        assert_eq!(state.players[0].hand.len(), 7);
        assert_eq!(state.active_player, P1);
        assert!(state.pending_cleanup_discards.is_none());
    }
}

#[test]
fn outer_discard_cohort_accept_and_decline_wait_for_every_consultation() {
    for index in [0, 1] {
        for inner_replacements in [false, true] {
            let mut sc = GameScenario::new();
            if inner_replacements {
                for _ in 0..2 {
                    sc.add_enchantment_from_oracle(P1, "Rest in Peace", RIP);
                }
            }
            let (mut runner, hand) = synthetic_optional_discard_runner(sc, 9);
            pass_cycle(runner.state_mut(), &[P0, P1]);
            check_discard(runner.state(), P0, &hand, 2);
            let picks = &hand[..2];
            let selected = discard(runner.state_mut(), P0, picks);
            assert!(!selected.iter().any(|event| matches!(
                event,
                GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
            )));
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::ReplacementDecisionOrder {
                    player: P0,
                    objects: picks.to_vec(),
                }
            );
            let consultations = if inner_replacements {
                vec![
                    (picks[0], index),
                    (picks[1], index),
                    (picks[0], 0),
                    (picks[1], 1),
                ]
            } else {
                vec![(picks[0], index), (picks[1], index)]
            };
            for restore in [false, true] {
                let mut state = if restore {
                    checked(runner.state())
                } else {
                    runner.state().clone()
                };
                let mut events = Vec::new();
                for (position, &(card, answer)) in consultations.iter().enumerate() {
                    if let WaitingFor::ReplacementDecisionOrder { player, objects } =
                        &state.waiting_for
                    {
                        assert_eq!(*player, P0);
                        assert!(objects.contains(&card));
                        events.extend(discard(&mut state, P0, &[card]));
                    }
                    assert!(matches!(
                        state.waiting_for,
                        WaitingFor::ReplacementChoice { player: P0, .. }
                    ));
                    assert_eq!(
                        state
                            .pending_replacement
                            .as_ref()
                            .unwrap()
                            .proposed
                            .affected_object_id(),
                        Some(card)
                    );
                    if restore {
                        state = checked(&state);
                    }
                    // No selection or checked restore may deliver before this answer.
                    assert!(picks.iter().all(|id| state.objects[id].zone == Zone::Hand));
                    assert!(!events.iter().any(|event| matches!(
                        event,
                        GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
                    )));
                    events.extend(
                        apply(
                            &mut state,
                            P0,
                            GameAction::ChooseReplacement { index: answer },
                        )
                        .unwrap()
                        .events,
                    );
                    if position + 1 < consultations.len() {
                        // CR 101.4 + CR 616.1g: consult all outer/inner events before delivery.
                        assert!(picks.iter().all(|id| state.objects[id].zone == Zone::Hand));
                        assert!(!events.iter().any(|event| matches!(
                            event,
                            GameEvent::Discarded { .. } | GameEvent::ZoneChanged { .. }
                        )));
                        if restore {
                            state = checked(&state);
                        }
                    }
                }
                for &card in picks {
                    assert_eq!(
                        state.objects[&card].zone,
                        if inner_replacements {
                            Zone::Exile
                        } else {
                            Zone::Graveyard
                        }
                    );
                    once(&events, card, P0);
                }
                assert_eq!(state.players[0].hand.len(), 7);
                assert!(state.pending_cleanup_discards.is_none());
                assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
                checked(&state);
            }
        }
    }
}

#[test]
fn cleanup_madness_is_a_discard_and_library_of_leng_is_effect_only() {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let madness = sc
        .add_spell_to_hand_from_oracle(P0, "Abandon Reason", true, MADNESS)
        .from_oracle_text_with_keywords(&["Madness"], MADNESS)
        .id();
    let hand = islands(&mut sc, P0, 8);
    let mut runner = full_control(sc.build());
    assert!(!runner.state().objects[&madness]
        .replacement_definitions
        .is_empty());
    pass_cycle(runner.state_mut(), &[P0, P1]);
    let events = discard(runner.state_mut(), P0, &[madness, hand[0]]);
    once(&events, madness, P0);
    once(&events, hand[0], P0);
    assert_eq!(runner.state().objects[&madness].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&hand[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "CR 702.35a: the linked trigger waits until cleanup settlement"
    );
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer { .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert_eq!(runner.state().objects[&madness].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let library = sc.add_real_card(P0, "Library of Leng", Zone::Battlefield, db);
    sc.add_enchantment_from_oracle(P0, "Null Profusion", PROFUSION);
    let hand = islands(&mut sc, P0, 8);
    let mut runner = full_control(sc.build());
    assert!(!runner.state().objects[&library]
        .replacement_definitions
        .is_empty());
    pass_cycle(runner.state_mut(), &[P0, P1]);
    check_discard(runner.state(), P0, &hand, 6);
    let events = discard(runner.state_mut(), P0, &hand[..6]);
    for id in &hand[..6] {
        once(&events, *id, P0);
        assert_eq!(runner.state().objects[id].zone, Zone::Graveyard);
    }
    assert_eq!(runner.state().players[0].hand.len(), 2);
    assert_eq!(runner.state().active_player, P1);
}

#[test]
fn cleanup_sba_without_a_trigger_opens_priority_with_or_without_discard() {
    let db = crate::support::shared_card_db().unwrap();
    for hand_size in [0, 8] {
        for scarred in [false, true] {
            let mut sc = GameScenario::new();
            sc.at_phase(Phase::End);
            let elves = sc.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
            let growth = sc.add_real_card(P0, "Giant Growth", Zone::Hand, db);
            let scar = scarred.then(|| sc.add_real_card(P0, "Scar", Zone::Hand, db));
            let hand = islands(&mut sc, P0, hand_size);
            sc.with_mana_pool(
                P0,
                [ManaType::Green, ManaType::Black]
                    .map(|color| ManaUnit::new(color, elves, false, Vec::new()))
                    .to_vec(),
            );
            let mut runner = full_control(sc.build());
            runner.cast(growth).target_object(elves).resolve();
            if let Some(scar) = scar {
                runner.cast(scar).target_object(elves).resolve();
            }
            let turn = runner.state().turn_number;
            assert_eq!(
                runner.state().objects[&elves].toughness(Reader::Outside),
                Some(if scarred { 3 } else { 4 })
            );
            pass_cycle(runner.state_mut(), &[P0, P1]);
            if !hand.is_empty() {
                check_discard(runner.state(), P0, &hand, 1);
                discard(runner.state_mut(), P0, &hand[..1]);
            }
            assert!(runner.state().stack.is_empty());
            if scarred {
                assert_eq!(
                    (runner.state().phase, runner.state().turn_number),
                    (Phase::Cleanup, turn)
                );
                assert_eq!(runner.state().objects[&elves].zone, Zone::Graveyard);
                assert_eq!(
                    runner.state().waiting_for,
                    WaitingFor::Priority { player: P0 }
                );
                pass_cycle(runner.state_mut(), &[P0, P1]);
            } else {
                assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
            }
            assert_eq!(runner.state().turn_number, turn + 1);
            assert_eq!(runner.state().active_player, P1);
        }
    }
}

#[test]
fn wicked_role_sba_trigger_joins_the_cleanup_batch() {
    let db = crate::support::shared_card_db().unwrap();
    for hand_size in [0, 8] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PostCombatMain);
        let elves = sc.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
        let mark = sc.add_real_card(P0, "Witch's Mark", Zone::Hand, db);
        let growth = sc.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let scars = [
            sc.add_real_card(P0, "Scar", Zone::Hand, db),
            sc.add_real_card(P0, "Scar", Zone::Hand, db),
        ];
        let hand = islands(&mut sc, P0, hand_size);
        sc.with_mana_pool(
            P0,
            [
                ManaType::Red,
                ManaType::Colorless,
                ManaType::Green,
                ManaType::Black,
                ManaType::Black,
            ]
            .map(|color| ManaUnit::new(color, elves, false, Vec::new()))
            .to_vec(),
        );
        let mut runner = full_control(sc.build());
        runner
            .cast(mark)
            .target_object(elves)
            .commit()
            .stop_at_optional()
            .resolve();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        runner.advance_until_stack_empty();
        for spell in [growth, scars[0], scars[1]] {
            runner.cast(spell).target_object(elves).resolve();
        }
        let role = *runner.state().objects[&elves]
            .attachments
            .first()
            .expect("Wicked Role attached");
        assert_eq!(
            runner.state().objects[&elves].toughness(Reader::Outside),
            Some(3)
        );
        pass_cycle(runner.state_mut(), &[P0, P1]);
        assert_eq!(runner.state().phase, Phase::End);
        pass_cycle(runner.state_mut(), &[P0, P1]);
        if !hand.is_empty() {
            check_discard(runner.state(), P0, &hand, 1);
            discard(runner.state_mut(), P0, &hand[..1]);
        }
        assert_eq!(runner.state().phase, Phase::Cleanup);
        assert_eq!(runner.state().objects[&elves].zone, Zone::Graveyard);
        assert!(!runner.state().objects.contains_key(&role));
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == role)
                .count(),
            1
        );
        let life = runner.state().players[1].life;
        runner.advance_until_stack_empty();
        assert_eq!(runner.state().players[1].life, life - 1);
        assert_eq!(runner.state().phase, Phase::Cleanup);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn discard_observers_are_captured_before_control_expires() {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    let observer = sc.add_real_card(P1, "Magmakin Artillerist", Zone::Battlefield, db);
    let treason = sc.add_real_card(P0, "Act of Treason", Zone::Hand, db);
    let hand = islands(&mut sc, P0, 9);
    sc.with_mana_pool(
        P0,
        [ManaType::Red, ManaType::Colorless, ManaType::Colorless]
            .map(|color| ManaUnit::new(color, observer, false, Vec::new()))
            .to_vec(),
    );
    let mut runner = full_control(sc.build());
    runner.cast(treason).target_object(observer).resolve();
    assert_eq!(runner.state().objects[&observer].controller, P0);
    pass_cycle(runner.state_mut(), &[P0, P1]);
    pass_cycle(runner.state_mut(), &[P0, P1]);
    check_discard(runner.state(), P0, &hand, 2);
    discard(runner.state_mut(), P0, &hand[..2]);
    assert_eq!(runner.state().objects[&observer].controller, P1);
    let entries: Vec<_> = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == observer)
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].controller, P0);
    // PB1: do not pin the pre-existing multi-card damage-amount defect.
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::Cleanup);
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().active_player, P1);
}

fn tap_plains(runner: &mut GameRunner) {
    let action =
        engine::game::mana_sources::activatable_mana_actions_for_player(runner.state(), P0)
            .into_iter()
            .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            .unwrap();
    runner.act(action).unwrap();
}

#[test]
fn waylay_repeated_cleanup_drains_mana_before_the_second_exile_trigger() {
    let db = crate::support::shared_card_db().unwrap();
    for mana_replacements in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        let first = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
        let second = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
        for _ in 0..7 {
            sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        if mana_replacements {
            sc.add_real_card(P0, "Horizon Stone", Zone::Battlefield, db);
            sc.add_real_card(P0, "Omnath, Locus of All", Zone::Battlefield, db);
        }
        let mut runner = full_control(sc.build());
        for _ in 0..3 {
            tap_plains(&mut runner);
        }
        runner.cast(first).resolve();
        pass_cycle(runner.state_mut(), &[P0, P1]);
        assert_eq!(runner.state().stack.back().unwrap().source_id, first);
        runner.advance_until_stack_empty();
        for _ in 0..3 {
            tap_plains(&mut runner);
        }
        runner.cast(second).resolve();
        tap_plains(&mut runner);
        assert_eq!(runner.state().players[0].mana_pool.total(), 1);
        let turn = runner.state().turn_number;
        let count = runner.state().steps_started_this_turn.count(Phase::Cleanup);
        let mut events = pass_cycle(runner.state_mut(), &[P0, P1]);
        if mana_replacements {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ));
            let mut state = checked(runner.state());
            events.extend(finish_replacements(&mut state));
            *runner.state_mut() = state;
        }
        assert_eq!(
            (runner.state().phase, runner.state().turn_number),
            (Phase::Cleanup, turn)
        );
        assert_eq!(
            runner.state().steps_started_this_turn.count(Phase::Cleanup),
            count + 1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::PhaseChanged {
                        phase: Phase::Cleanup
                    }
                ))
                .count(),
            1
        );
        assert_eq!(runner.state().stack.back().unwrap().source_id, second);
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            usize::from(mana_replacements)
        );
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
    }
}

#[test]
fn yurlok_mana_loss_triggers_exquisite_blood_in_the_repeated_cleanup() {
    // Yurlok of Scorch Thrash: "A player losing unspent mana causes that player to lose that
    // much life.\n{1}, {T}: Each player adds {B}{R}{G}." Exquisite Blood: "Whenever an
    // opponent loses life, you gain that much life."
    // CR 106.4 + CR 500.5: pools empty when the cleanup step ends; CR 514.3a: the next
    // cleanup step then checks for waiting triggers, so Exquisite Blood must be placed.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let waylay = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
    for _ in 0..4 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let blood = sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
    let mut runner = full_control(sc.build());
    for _ in 0..3 {
        tap_plains(&mut runner);
    }
    runner.cast(waylay).resolve();
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().phase, Phase::Cleanup);
    runner.advance_until_stack_empty();
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    let state = runner.state();
    assert_eq!(
        state.players[1].mana_pool.total(),
        3,
        "P1 holds the unspent B R G"
    );
    let turn = state.turn_number;
    let (p0_life, p1_life) = (state.players[0].life, state.players[1].life);
    pass_cycle(runner.state_mut(), &[P0, P1]);
    let state = runner.state();
    assert_eq!(state.players[1].life, p1_life - 3);
    assert_eq!((state.phase, state.turn_number), (Phase::Cleanup, turn));
    assert_eq!(state.stack.back().map(|entry| entry.source_id), Some(blood));
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, p0_life - 3 + 3);
}

#[test]
fn yurlok_cleanup_observers_survive_a_paused_mana_drain_and_checked_restore() {
    // Horizon Stone: "If you would lose unspent mana, that mana becomes colorless instead."
    // Omnath, Locus of All: "If you would lose unspent mana, that mana becomes black instead."
    // Waylay opens the initial cleanup window. Its exile trigger is already resolved:
    // another waiting Waylay trigger would mask the lost Blood observer on the old code.
    // CR 106.4 + CR 514.3a + CR 603.3b: losses on both sides of the pause wait for
    // cleanup's single settlement; the checked restore must retain the earlier observers.
    let db = crate::support::shared_card_db().unwrap();
    for retaining_player in [P0, P2] {
        for restore in [false, true] {
            let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 4, 42);
            sc.at_phase(Phase::End);
            let first = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
            for _ in 0..4 {
                sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
            }
            let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
            let blood = sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
            sc.add_real_card(retaining_player, "Horizon Stone", Zone::Battlefield, db);
            sc.add_real_card(
                retaining_player,
                "Omnath, Locus of All",
                Zone::Battlefield,
                db,
            );
            let mut runner = full_control(sc.build());
            for _ in 0..3 {
                tap_plains(&mut runner);
            }
            runner.cast(first).resolve();
            pass_cycle(runner.state_mut(), &SEATS);
            assert_eq!(runner.state().phase, Phase::Cleanup);
            runner.advance_until_stack_empty();
            tap_plains(&mut runner);
            runner
                .act(GameAction::ActivateAbility {
                    source_id: yurlok,
                    ability_index: 0,
                    payment_mode: Default::default(),
                })
                .unwrap();
            for player in &runner.state().players {
                assert_eq!(player.mana_pool.total(), 3);
            }
            let turn = runner.state().turn_number;
            let cleanup_count = runner.state().steps_started_this_turn.count(Phase::Cleanup);
            let lives: Vec<_> = runner
                .state()
                .players
                .iter()
                .map(|player| player.life)
                .collect();
            pass_cycle(runner.state_mut(), &SEATS);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { player, .. } if player == retaining_player
            ));
            assert!(runner.state().pending_phase_transition_progress.is_some());
            if retaining_player == P2 {
                assert_eq!(runner.state().players[1].life, lives[1] - 3);
                assert_eq!(runner.state().players[3].life, lives[3]);
                assert!(runner.state().stack.is_empty());
            }
            if restore {
                *runner.state_mut() = checked(runner.state());
            }
            for _ in 0..8 {
                let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for
                else {
                    break;
                };
                assert_eq!(player, retaining_player);
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .unwrap();
            }
            assert!(runner.state().pending_phase_transition_progress.is_none());
            assert_eq!(
                (runner.state().phase, runner.state().turn_number),
                (Phase::Cleanup, turn)
            );
            assert_eq!(
                runner.state().steps_started_this_turn.count(Phase::Cleanup),
                cleanup_count + 1
            );
            if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
                assert_eq!(*player, P0);
                let order = (0..triggers.len()).rev().collect();
                runner.act(GameAction::OrderTriggers { order }).unwrap();
            }
            let blood_count = if retaining_player == P0 { 3 } else { 2 };
            assert_eq!(
                runner
                    .state()
                    .stack
                    .iter()
                    .filter(|entry| entry.source_id == blood)
                    .count(),
                blood_count
            );
            assert_eq!(runner.state().stack.len(), blood_count);
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
            for (index, player) in runner.state().players.iter().enumerate() {
                let retained = player.id == retaining_player;
                assert_eq!(player.mana_pool.total(), if retained { 3 } else { 0 });
                assert_eq!(player.life, lives[index] - if retained { 0 } else { 3 });
            }
            let p0_after_loss = runner.state().players[0].life;
            runner.advance_until_stack_empty();
            assert_eq!(
                runner.state().players[0].life,
                p0_after_loss + 3 * blood_count as i32
            );
            assert_eq!(
                (runner.state().phase, runner.state().turn_number),
                (Phase::Cleanup, turn)
            );
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
        }
    }
}

#[test]
fn yurlok_cleanup_observers_survive_two_pauses_of_one_mana_drain() {
    // Horizon Stone: "If you would lose unspent mana, that mana becomes colorless instead."
    // Omnath, Locus of All: "If you would lose unspent mana, that mana becomes black instead."
    // Yurlok of Scorch Thrash: "A player losing unspent mana causes that player to lose that much life."
    // Exquisite Blood: "Whenever an opponent loses life, you gain that much life."
    // CR 106.4 + CR 514.3a + CR 603.3b: P0 and P2 each hold two competing mana
    // replacements, so the cleanup-entry drain pauses once for each of them. P1's
    // loss falls between the two pauses, in an answer action that ends at the
    // second prompt; it must still wait for cleanup's single settlement.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 4, 42);
    sc.at_phase(Phase::End);
    let first = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
    for _ in 0..4 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let blood = sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
    for retaining in [P0, P2] {
        sc.add_real_card(retaining, "Horizon Stone", Zone::Battlefield, db);
        sc.add_real_card(retaining, "Omnath, Locus of All", Zone::Battlefield, db);
    }
    let mut runner = full_control(sc.build());
    for _ in 0..3 {
        tap_plains(&mut runner);
    }
    runner.cast(first).resolve();
    pass_cycle(runner.state_mut(), &SEATS);
    assert_eq!(runner.state().phase, Phase::Cleanup);
    runner.advance_until_stack_empty();
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    for player in &runner.state().players {
        assert_eq!(player.mana_pool.total(), 3);
    }
    let turn = runner.state().turn_number;
    let lives: Vec<_> = runner
        .state()
        .players
        .iter()
        .map(|player| player.life)
        .collect();
    pass_cycle(runner.state_mut(), &SEATS);
    let mut prompts = Vec::new();
    for _ in 0..8 {
        let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for else {
            break;
        };
        prompts.push(player);
        // P1's loss happens in the answer to P0's prompt and ends at P2's prompt.
        if player == P2 && prompts.len() == 2 {
            assert_eq!(runner.state().players[1].life, lives[1] - 3);
            assert_eq!(runner.state().players[3].life, lives[3]);
        }
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
    }
    assert_eq!(prompts, vec![P0, P2]);
    assert!(runner.state().pending_phase_transition_progress.is_none());
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn)
    );
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        let order = (0..triggers.len()).rev().collect();
        runner.act(GameAction::OrderTriggers { order }).unwrap();
    }
    // Both opponents that lost mana (P1 before the second pause, P3 after it)
    // are observed; the two players who kept theirs lose nothing.
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == blood)
            .count(),
        2
    );
    assert_eq!(runner.state().stack.len(), 2);
    assert_eq!(runner.state().players[1].life, lives[1] - 3);
    assert_eq!(runner.state().players[3].life, lives[3] - 3);
    let p0_after_loss = runner.state().players[0].life;
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, p0_after_loss + 6);
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn)
    );
}

#[test]
fn yurlok_mana_loss_triggers_exquisite_blood_in_the_first_cleanup() {
    // Yurlok: "{1}, {T}: Each player adds {B}{R}{G}."
    // Exquisite Blood: "Whenever an opponent loses life, you gain that much life."
    // CR 106.4 + CR 500.5 + CR 514.3a: End-step mana loss is waiting at the first
    // cleanup's check, not only at a repeated cleanup.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let blood = sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
    let mut runner = full_control(sc.build());
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);
    assert_eq!(runner.state().players[1].mana_pool.total(), 3);
    let turn = runner.state().turn_number;
    let p0_life = runner.state().players[0].life;
    let p1_life = runner.state().players[1].life;
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().players[0].life, p0_life - 3);
    assert_eq!(runner.state().players[1].life, p1_life - 3);
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn)
    );
    assert_eq!(
        runner.state().steps_started_this_turn.count(Phase::Cleanup),
        1
    );
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack.back().unwrap().source_id, blood);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, p0_life);
    assert_eq!(runner.state().players[1].life, p1_life - 3);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn the_end_step_pass_destination_is_unknown_while_unspent_mana_can_feed_a_cleanup_trigger() {
    // Yurlok: "{1}, {T}: Each player adds {B}{R}{G}."
    // Exquisite Blood: "Whenever an opponent loses life, you gain that much life."
    // CR 106.4 + CR 500.5 + CR 514.3a: passing from the end step empties the
    // pools, and the loss can put a trigger on the stack in cleanup. The engine
    // must not promise "To next turn" there; with nothing to lose it does.
    use engine::game::derived_views::{derive_views, PassDestination};

    let db = crate::support::shared_card_db().unwrap();
    let build = |with_mana: bool| {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
        let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
        sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
        let mut runner = full_control(sc.build());
        if with_mana {
            tap_plains(&mut runner);
            runner
                .act(GameAction::ActivateAbility {
                    source_id: yurlok,
                    ability_index: 0,
                    payment_mode: Default::default(),
                })
                .unwrap();
        }
        runner
    };

    // Nothing to lose: the cleanup is quiet and the engine says so.
    let quiet = build(false);
    assert_eq!(quiet.state().players[0].mana_pool.total(), 0);
    assert_eq!(
        derive_views(quiet.state(), Some(P0)).pass_destination,
        Some(PassDestination::NextTurn)
    );

    // Unspent mana: the projection cannot tell, and the pass does open cleanup priority.
    let mut loaded = build(true);
    assert_eq!(loaded.state().players[0].mana_pool.total(), 3);
    assert_eq!(
        derive_views(loaded.state(), Some(P0)).pass_destination,
        Some(PassDestination::Unknown),
        "unspent mana can cause a cleanup trigger, so the engine does not say NextTurn"
    );
    let turn = loaded.state().turn_number;
    pass_cycle(loaded.state_mut(), &[P0, P1]);
    assert_eq!(
        (loaded.state().phase, loaded.state().turn_number),
        (Phase::Cleanup, turn)
    );
    assert_eq!(loaded.state().stack.len(), 1, "the Exquisite Blood trigger");
}

#[test]
fn yurlok_without_a_life_loss_observer_does_not_open_cleanup_priority() {
    // Yurlok: "A player losing unspent mana causes that player to lose that much life."
    // CR 106.4 + CR 514.3: life loss alone, without an SBA or waiting trigger, does not
    // grant cleanup priority.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let mut runner = full_control(sc.build());
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    assert_eq!(runner.state().players[0].mana_pool.total(), 3);
    assert_eq!(runner.state().players[1].mana_pool.total(), 3);
    let turn = runner.state().turn_number;
    let p0_life = runner.state().players[0].life;
    let p1_life = runner.state().players[1].life;
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().players[0].life, p0_life - 3);
    assert_eq!(runner.state().players[1].life, p1_life - 3);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
}

#[test]
fn yurlok_three_player_cleanup_places_one_blood_trigger_per_opponent_loss() {
    // Exquisite Blood: "Whenever an opponent loses life, you gain that much life."
    // CR 106.4 + CR 514.3a + CR 603.3b: two opponent loss events produce two
    // waiting abilities in the first cleanup; the controller's own loss produces none.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    sc.at_phase(Phase::End);
    sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let blood = sc.add_real_card(P0, "Exquisite Blood", Zone::Battlefield, db);
    let mut runner = full_control(sc.build());
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    let turn = runner.state().turn_number;
    let lives: Vec<_> = runner
        .state()
        .players
        .iter()
        .map(|player| player.life)
        .collect();
    for player in &runner.state().players {
        assert_eq!(player.mana_pool.total(), 3);
    }
    pass_cycle(runner.state_mut(), &[P0, P1, P2]);
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn)
    );
    for (index, player) in runner.state().players.iter().enumerate() {
        assert_eq!(player.life, lives[index] - 3);
        assert_eq!(player.mana_pool.total(), 0);
    }
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        let order = (0..triggers.len()).rev().collect();
        runner.act(GameAction::OrderTriggers { order }).unwrap();
    }
    assert_eq!(runner.state().stack.len(), 2);
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id == blood));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, lives[0] - 3 + 6);
    assert_eq!(runner.state().players[1].life, lives[1] - 3);
    assert_eq!(runner.state().players[2].life, lives[2] - 3);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn damage_removal_and_expiry_are_atomic_and_ordinary_cleanup_has_no_priority() {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let elves = sc.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
    let growth = sc.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, elves, false, Vec::new())],
    );
    let mut runner = full_control(sc.build());
    runner.cast(growth).target_object(elves).resolve();
    runner
        .state_mut()
        .objects
        .get_mut(&elves)
        .unwrap()
        .set_damage_marked(2);
    let turn = runner.state().turn_number;
    assert_eq!(
        runner.state().objects[&elves].toughness(Reader::Outside),
        Some(4)
    );
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().objects[&elves].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&elves].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&elves].toughness(Reader::Outside),
        Some(1)
    );
}

#[test]
fn current_single_hand_restore_requires_the_exact_head_count_and_full_offer() {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
    let p0 = islands(&mut sc, P0, 9);
    let p1 = islands(&mut sc, P1, 9);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    check_discard(runner.state(), P1, &p1, 2);
    assert_eq!(
        runner
            .state()
            .pending_cleanup_discards
            .as_ref()
            .unwrap()
            .requirements,
        vec![(P1, 2)]
    );
    let original = runner.state().clone();
    let mut missing = original.clone();
    missing.pending_cleanup_discards = None;
    assert!(decode(wire(&missing)).is_err());
    for count in [0, 1, 3, 10] {
        let mut bad = original.clone();
        bad.waiting_for = WaitingFor::DiscardToHandSize {
            player: P1,
            count,
            cards: p1.clone(),
        };
        assert!(decode(wire(&bad)).is_err());
    }
    let mut bad = original.clone();
    bad.waiting_for = WaitingFor::DiscardToHandSize {
        player: P0,
        count: 1,
        cards: p0,
    };
    assert!(decode(wire(&bad)).is_err());
    for cards in [p1[..8].to_vec(), vec![p1[0]; 9]] {
        let mut bad = original.clone();
        bad.waiting_for = WaitingFor::DiscardToHandSize {
            player: P1,
            count: 2,
            cards,
        };
        assert!(decode(wire(&bad)).is_err());
    }
    let mut forged = original.clone();
    forged.waiting_for = order_prompt(P0, &[P1]);
    forged.pending_cleanup_discards = None;
    assert!(decode(wire(&forged)).is_err());
    let mut state = checked(&original);
    let mut reverse = p1.clone();
    reverse.reverse();
    apply(&mut state, P1, GameAction::ReorderHand { order: reverse }).unwrap();
    state = checked(&state);
    assert!(apply(
        &mut state,
        P1,
        GameAction::SelectCards {
            cards: vec![p1[0], p1[0]]
        }
    )
    .is_err());
    discard(&mut state, P1, &p1[..2]);
    assert_eq!(state.players[1].hand.len(), 7);
    assert_eq!(state.active_player, P2);
}

fn legacy_prepick(state: &GameState, seat: PlayerId, hand: &[ObjectId], count: usize) -> Value {
    // Synthetic source-shaped v17 snapshot, not an archived historical save.
    let mut old = state.clone();
    old.pending_cleanup_discards = None;
    old.waiting_for = WaitingFor::DiscardToHandSize {
        player: seat,
        count,
        cards: hand.to_vec(),
    };
    let mut value = wire(&old);
    value["state"]["resolution_state_version"] =
        LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION.into();
    value["state"]
        .as_object_mut()
        .unwrap()
        .remove("pending_cleanup_discards");
    value
}

#[test]
fn legacy_frozen_counts_survive_current_resaves_and_retire_at_delivery() {
    for (shared, teammate, replacements) in [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let mut sc = if shared {
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42)
        } else {
            GameScenario::new()
        };
        sc.at_phase(Phase::End);
        sc.add_creature_from_oracle(P0, "Thought Nibbler", 1, 1, NIBBLER);
        sc.add_enchantment_from_oracle(P0, "Null Profusion", PROFUSION);
        if replacements {
            for _ in 0..2 {
                sc.add_enchantment_from_oracle(P2, "Rest in Peace", RIP);
            }
        }
        let hand = islands(&mut sc, P0, 8);
        let peer = if teammate {
            islands(&mut sc, P1, 8)
        } else {
            Vec::new()
        };
        let mut runner = full_control(sc.build());
        pass_cycle(runner.state_mut(), if shared { &SEATS } else { &[P0, P1] });
        if teammate {
            choose_head(runner.state_mut(), P0, &[P0, P1], P0);
        }
        check_discard(runner.state(), P0, &hand, 6);
        let mut fresh = runner.state().clone();
        fresh.waiting_for = WaitingFor::DiscardToHandSize {
            player: P0,
            count: 8,
            cards: hand.clone(),
        };
        assert!(decode(wire(&fresh)).is_err());
        if teammate {
            // Round 3 F3: the old build saved only the representative's prompt, so
            // the teammate's discard cannot be recovered from the later board.
            let Err(error) = decode(legacy_prepick(runner.state(), P0, &hand, 8)) else {
                panic!("an old team prompt with a teammate discard must be refused");
            };
            assert!(error.contains("RESTORE_INCOMPATIBLE_CLEANUP_DISCARD: old save: a teammate's cleanup discard cannot be recovered"));
            continue;
        }
        let mut state = decode(legacy_prepick(runner.state(), P0, &hand, 8)).unwrap();
        assert_eq!(
            state
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .legacy_offered,
            Some((P0, 8))
        );
        state = checked(&state);
        for marker in [(P1, 8), (P0, 7)] {
            let mut bad = state.clone();
            bad.pending_cleanup_discards
                .as_mut()
                .unwrap()
                .legacy_offered = Some(marker);
            assert!(decode(wire(&bad)).is_err());
        }
        let mut events = discard(&mut state, P0, &hand);
        if teammate {
            assert_eq!(
                state
                    .pending_cleanup_discards
                    .as_ref()
                    .unwrap()
                    .legacy_offered,
                Some((P0, 8))
            );
            assert_eq!(
                state
                    .pending_cleanup_discards
                    .as_ref()
                    .unwrap()
                    .selected
                    .len(),
                8
            );
            assert_eq!(state.players[0].hand.len(), 8);
            state = checked(&state);
            let mut bad = state.clone();
            bad.pending_cleanup_discards.as_mut().unwrap().choices[0].1 = 2;
            assert!(decode(wire(&bad)).is_err());
            events.extend(discard(&mut state, P1, &peer[..1]));
        }
        if replacements {
            let batch = state.pending_cleanup_discards.as_ref().unwrap();
            assert!(
                batch.requirements.is_empty()
                    && batch.choices.is_empty()
                    && batch.selected.is_empty()
                    && batch.legacy_offered.is_none()
            );
            assert!(state.active_batch_delivery().is_some());
            state = checked(&state);
            events.extend(finish_replacements(&mut state));
        }
        assert_eq!(state.players[0].hand.len(), 0);
        if teammate {
            assert_eq!(state.players[1].hand.len(), 7);
            once(&events, peer[0], P1);
        }
        for id in hand {
            once(&events, id, P0);
            assert_eq!(
                state.objects[&id].zone,
                if replacements {
                    Zone::Exile
                } else {
                    Zone::Graveyard
                }
            );
        }
        assert!(state.pending_cleanup_discards.is_none());
        assert_eq!(state.active_player, if shared { P2 } else { P1 });
        checked(&state);
    }
}

#[test]
fn carrier_corruptions_do_not_turn_legacy_version_into_a_blanket_exemption() {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    let hand = islands(&mut sc, P0, 8);
    islands(&mut sc, P1, 8);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    let original = runner.state().clone();
    checked(&original);
    let mut missing = original.clone();
    missing.pending_cleanup_discards = None;
    assert!(decode(wire(&missing)).is_err());
    let mut outside = original.clone();
    outside.phase = Phase::End;
    assert!(decode(wire(&outside)).is_err());
    let mut empty = original.clone();
    empty.pending_cleanup_discards = Some(Box::default());
    assert!(decode(wire(&empty)).is_err());
    for requirements in [
        vec![],
        vec![(P0, 1), (P0, 1)],
        vec![(P2, 1)],
        vec![(P0, 0)],
        vec![(P0, 9)],
    ] {
        let mut bad = original.clone();
        bad.pending_cleanup_discards.as_mut().unwrap().requirements = requirements;
        assert!(decode(wire(&bad)).is_err());
    }
    for seat in [P0, P2] {
        let mut repeated = original.clone();
        repeated
            .pending_cleanup_discards
            .as_mut()
            .unwrap()
            .choices
            .push_back((seat, 1));
        assert!(decode(wire(&repeated)).is_err());
    }
    let mut state = original;
    choose_head(&mut state, P0, &[P0, P1], P0);
    discard(&mut state, P0, &hand[..1]);
    checked(&state);
    for corruption in 0..4 {
        let mut bad = state.clone();
        let batch = bad.pending_cleanup_discards.as_mut().unwrap();
        match corruption {
            0 => batch.selected.push_back(batch.selected[0]),
            1 => batch.selected[0].0 = P2,
            2 => batch.selected[0].1.incarnation += 1,
            3 => batch.choices[0].1 = 2,
            _ => unreachable!(),
        }
        let mut old = wire(&bad);
        old["state"]["resolution_state_version"] =
            LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION.into();
        assert!(decode(old).is_err());
    }
}

#[test]
fn legacy_interrupted_replacement_keeps_its_historical_incomplete_tail() {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    for _ in 0..2 {
        sc.add_enchantment_from_oracle(P2, "Rest in Peace", RIP);
    }
    let hand = islands(&mut sc, P0, 9);
    let peer = islands(&mut sc, P1, 8);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    let mut state = runner.state().clone();
    let turn = state.turn_number;
    // Historical cleanup called discard_as_cost with no source and installed
    // no PendingSingleDiscard. Its local loop lost the remaining selections
    // when the first inner move paused; do not invent that missing tail.
    // F6: the previous fixture fails the None/source-less assertions below:
    // it injected PendingSingleDiscard and used the card itself as the cause.
    state.pending_cleanup_discards = None;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    let zones: Vec<_> = state
        .objects
        .iter()
        .map(|(&id, object)| (id, object.zone))
        .collect();
    let mut events = Vec::new();
    assert_eq!(
        engine::game::effects::discard::discard_as_cost_for_test(
            &mut state,
            hand[0],
            P0,
            &mut events,
        ),
        Some(P0)
    );
    assert!(state.pending_single_discard.is_none());
    assert!(matches!(
        state.pending_replacement.as_ref().unwrap().proposed,
        engine::types::proposed_event::ProposedEvent::ZoneChange {
            object_id,
            from: Zone::Hand,
            to: Zone::Graveyard,
            cause: None,
            discard_frame: None,
            ..
        } if object_id == hand[0]
    ));
    state.waiting_for = engine::game::replacement::replacement_choice_waiting_for(P0, &state);
    assert!(state.active_batch_delivery().is_none());
    assert!(state.resolving_stack_entry.is_none());
    assert_eq!(state.players[0].hand.len(), 9);
    assert_eq!(state.players[1].hand.len(), 8);
    assert!(events.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    let mut value = wire(&state);
    value["state"]["resolution_state_version"] =
        LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION.into();
    let mut restored = decode(value).unwrap();
    assert!(restored.pending_cleanup_discards.is_none());
    assert!(restored.pending_single_discard.is_none());
    apply(
        &mut restored,
        P0,
        GameAction::ChooseReplacement { index: 0 },
    )
    .unwrap();
    assert_eq!(restored.objects[&hand[0]].zone, Zone::Exile);
    assert_eq!(restored.players[0].hand.len(), 8);
    assert_eq!(restored.players[1].hand.len(), 8);
    assert!(restored.pending_cleanup_discards.is_none());
    // Regression assertion: a broken legacy resume leaves hand[0] in hand or
    // a replacement carrier live; the old synthetic fixture's carrier cannot
    // mask that failure now. No single-discard record is needed for delivery.
    assert!(restored.pending_single_discard.is_none());
    assert!(restored.pending_replacement.is_none());
    assert!(restored
        .pending_zone_change_delivery_from_replacement()
        .is_none());
    assert!(restored.resolution_stack.is_empty());
    for (id, zone) in zones {
        assert_eq!(
            restored.objects[&id].zone,
            if id == hand[0] { Zone::Exile } else { zone },
            "only the paused card moves"
        );
    }
    assert!(restored.players[0]
        .hand
        .iter()
        .copied()
        .eq(hand[1..].iter().copied()));
    assert!(restored.players[1]
        .hand
        .iter()
        .copied()
        .eq(peer.iter().copied()));
    assert_eq!(restored.phase, Phase::Cleanup);
    assert_eq!((restored.active_player, restored.turn_number), (P0, turn));
    assert_eq!(restored.waiting_for, WaitingFor::Priority { player: P0 });
    // The old loop skipped its tail. A fresh cleanup, reached by real passes,
    // must independently offer both still-overfull hands.
    pass_cycle(&mut restored, &SEATS);
    choose_head(&mut restored, P0, &[P0, P1], P0);
    check_discard(&restored, P0, &hand[1..], 1);
}

#[test]
fn exceptional_priority_overfull_hands_restore_and_only_the_new_step_collects() {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    let waylay = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
    let bell = sc
        .add_artifact_from_oracle(P0, "Temple Bell", "{T}: Each player draws a card.")
        .id();
    for _ in 0..3 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    islands(&mut sc, P0, 7);
    islands(&mut sc, P1, 7);
    for seat in SEATS {
        sc.with_library_top(seat, &["Library 1", "Library 2", "Library 3"]);
    }
    let mut runner = full_control(sc.build());
    for _ in 0..3 {
        tap_plains(&mut runner);
    }
    runner.cast(waylay).resolve();
    pass_cycle(runner.state_mut(), &SEATS);
    assert_eq!(runner.state().stack.back().unwrap().source_id, waylay);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().pending_cleanup_discards.is_none());
    let zero = checked(runner.state());
    let mut forged = zero.clone();
    forged.waiting_for = order_prompt(P0, &[]);
    assert!(decode(wire(&forged)).is_err());
    assert!(!zero.objects[&bell].tapped);
    runner
        .act(GameAction::ActivateAbility {
            source_id: bell,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    crate::support::pass_until_prompt(&mut runner);
    for [a, b] in [[P0, P1], [P2, P3]] {
        crate::support::draw_order(&runner, a, &[a, b]);
        runner.act(crate::support::pick_drawer(a)).unwrap();
    }
    assert_eq!(runner.state().players[0].hand.len(), 8);
    assert_eq!(runner.state().players[1].hand.len(), 8);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty() && runner.state().resolving_stack_entry.is_none());
    assert!(
        runner.state().pending_replacement.is_none() && runner.state().pending_trigger.is_none()
    );
    assert!(runner.state().pending_cleanup_discards.is_none());
    assert_eq!(runner.state().turn_number, zero.turn_number);
    assert_eq!(
        runner.state().steps_started_this_turn.count(Phase::Cleanup),
        zero.steps_started_this_turn.count(Phase::Cleanup)
    );
    let start = checked(runner.state());
    let mut forged = start.clone();
    forged.waiting_for = order_prompt(P0, &[P0, P1]);
    assert!(decode(wire(&forged)).is_err());
    for mut state in [runner.state().clone(), start] {
        let events = pass_cycle(&mut state, &SEATS);
        assert_eq!(state.turn_number, zero.turn_number);
        assert_eq!(
            state.steps_started_this_turn.count(Phase::Cleanup),
            zero.steps_started_this_turn.count(Phase::Cleanup) + 1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::PhaseChanged {
                        phase: Phase::Cleanup
                    }
                ))
                .count(),
            1
        );
        choose_head(&mut state, P0, &[P0, P1], P1);
        let picks = [state.players[0].hand[0], state.players[1].hand[0]];
        discard(&mut state, P1, &picks[1..]);
        assert_eq!(state.players[1].hand.len(), 8);
        let events = discard(&mut state, P0, &picks[..1]);
        once(&events, picks[0], P0);
        once(&events, picks[1], P1);
        assert_eq!(state.players[0].hand.len(), 7);
        assert_eq!(state.players[1].hand.len(), 7);
        assert_eq!(state.active_player, P2);
    }
}

#[test]
fn live_exact_shape_player_choice_remains_gluntchs_real_continuation() {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::PostCombatMain);
    let gluntch = sc.add_real_card(P0, "Gluntch, the Bestower", Zone::Battlefield, db);
    islands(&mut sc, P0, 8);
    islands(&mut sc, P1, 8);
    sc.with_library_top(P2, &["Library 1", "Library 2"]);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(runner.state().stack.back().unwrap().source_id, gluntch);
    pass_cycle(runner.state_mut(), &SEATS);
    assert_eq!(runner.state().waiting_for, order_prompt(P0, &SEATS));
    assert!(runner.state().resolving_stack_entry.is_some());
    let authentic = checked(runner.state());
    let mut baseline = authentic.clone();
    baseline.phase = Phase::Cleanup;
    let baseline = checked(&baseline);
    let mut exact = baseline.clone();
    exact.waiting_for = order_prompt(P0, &[P0, P1]);
    assert!(
        exact.stack.is_empty()
            && exact.pending_replacement.is_none()
            && exact.pending_trigger.is_none()
    );
    assert!(exact.pending_cleanup_discards.is_none() && exact.resolving_stack_entry.is_some());
    let exact = checked(&exact);
    for mut state in [authentic, baseline, exact] {
        let phase = state.phase;
        let hand = state.players[2].hand.len();
        for (seat, excluded) in [(P0, vec![]), (P2, vec!["0"]), (P3, vec!["0", "2"])] {
            let WaitingFor::NamedChoice { options, .. } = &state.waiting_for else {
                panic!("required Gluntch player choice");
            };
            assert!(options.contains(&seat.0.to_string()));
            for prior in excluded {
                assert!(!options.iter().any(|option| option == prior));
            }
            apply(
                &mut state,
                P0,
                GameAction::ChooseOption {
                    choice: seat.0.to_string(),
                },
            )
            .unwrap();
        }
        assert_eq!(
            state.objects[&gluntch]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&2)
        );
        assert_eq!(state.players[2].hand.len(), hand + 1);
        assert_eq!(
            state
                .battlefield
                .iter()
                .filter(
                    |id| state.objects[id].controller == P3 && state.objects[id].name == "Treasure"
                )
                .count(),
            2
        );
        assert_eq!(state.players[0].hand.len(), 8);
        assert_eq!(state.players[1].hand.len(), 8);
        assert_eq!(state.phase, phase);
        assert!(state.stack.is_empty() && state.pending_cleanup_discards.is_none());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

#[test]
fn nonterminal_opponent_departure_preserves_the_frozen_single_hand_discard() {
    let mut sc = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 42);
    sc.at_phase(Phase::End);
    let miser = sc
        .add_creature_from_oracle(P1, "Gnat Miser", 1, 1, GNAT)
        .id();
    let hand = islands(&mut sc, P0, 8);
    let mut runner = full_control(sc.build());
    let turn = runner.state().turn_number;
    pass_cycle(runner.state_mut(), &[P0, P1, P2]);
    check_discard(runner.state(), P0, &hand, 2);
    let prompt = runner.state().waiting_for.clone();
    let mut state = checked(runner.state());
    // Gnat Miser: "Each opponent's maximum hand size is reduced by one."
    // CR 800.4a removes the source immediately, but CR 514.1's offer is fixed.
    let departure = apply(&mut state, P1, GameAction::Concede { player_id: P1 }).unwrap();
    assert!(state.players[1].is_eliminated);
    assert!(!state.players[0].is_eliminated && !state.players[2].is_eliminated);
    assert!(!state.battlefield.contains(&miser));
    assert_eq!((state.phase, state.turn_number), (Phase::Cleanup, turn));
    assert_eq!(state.waiting_for, prompt);
    assert!(!departure
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { .. })));
    let mut restored = checked(&state);
    assert_eq!(restored.waiting_for, prompt);
    assert_eq!(
        restored
            .pending_cleanup_discards
            .as_ref()
            .unwrap()
            .requirements,
        vec![(P0, 2)]
    );
    let mut forged = restored.clone();
    forged.waiting_for = WaitingFor::DiscardToHandSize {
        player: P0,
        count: 1,
        cards: hand.clone(),
    };
    assert!(
        decode(wire(&forged)).is_err(),
        "live excess cannot replace the offer"
    );
    for candidate in [&mut state, &mut restored] {
        check_discard(candidate, P0, &hand, 2);
        let events = discard(candidate, P0, &hand[..2]);
        for &card in &hand[..2] {
            once(&events, card, P0);
            assert_eq!(candidate.objects[&card].zone, Zone::Graveyard);
        }
        assert_eq!(candidate.players[0].hand.len(), 6);
        assert!(candidate.pending_cleanup_discards.is_none());
        assert_eq!(
            (candidate.active_player, candidate.turn_number),
            (P2, turn + 1)
        );
        assert_eq!(candidate.waiting_for, WaitingFor::Priority { player: P2 });
        checked(candidate);
    }
}

#[test]
fn shared_collection_preserves_outstanding_and_selected_counts_after_a_source_owner_leaves() {
    let db = crate::support::shared_card_db().unwrap();
    for pause in 0..3 {
        let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
        sc.at_phase(Phase::PostCombatMain);
        let nibbler = sc
            .add_creature_from_oracle(P2, "Thought Nibbler", 1, 1, NIBBLER)
            .id();
        let control = sc.add_real_card(P1, "Control Magic", Zone::Hand, db);
        let hand = islands(&mut sc, P1, 8);
        islands(&mut sc, P2, 8);
        let peer = islands(&mut sc, P3, 8);
        sc.with_mana_pool(
            P1,
            [
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
            ]
            .map(|color| ManaUnit::new(color, control, false, Vec::new()))
            .to_vec(),
        );
        let mut runner = full_control(sc.build());
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        // Control Magic: "Enchant creature\nYou control enchanted creature."
        // CR 613.1b: the real Aura makes P1 subject to Nibbler's self-relative maximum.
        runner.cast(control).target_object(nibbler).resolve();
        assert_eq!(runner.state().objects[&nibbler].controller, P1);
        assert_eq!(runner.state().objects[&nibbler].owner, P2);
        pass_cycle(runner.state_mut(), &HEROES);
        pass_cycle(runner.state_mut(), &HEROES);
        assert_eq!(runner.state().waiting_for, order_prompt(P1, &[P1, P2, P3]));
        assert_eq!(
            runner
                .state()
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .requirements,
            vec![(P1, 3), (P2, 1), (P3, 1)]
        );
        if pause != 0 {
            choose_head(runner.state_mut(), P1, &[P1, P2, P3], P1);
            check_discard(runner.state(), P1, &hand, 3);
        }
        if pause == 2 {
            discard(runner.state_mut(), P1, &hand[..3]);
        }
        let mut state = checked(runner.state());
        let turn = state.turn_number;
        let prompt = state.waiting_for.clone();
        let departure = apply(&mut state, P2, GameAction::Concede { player_id: P2 }).unwrap();
        assert!(state.players[2].is_eliminated);
        assert!(!state.players[0].is_eliminated && !state.players[1].is_eliminated);
        assert!(!state.players[3].is_eliminated);
        // Thought Nibbler: "Flying\nYour maximum hand size is reduced by two."
        // CR 800.4a removes P2's Nibbler, not P1's already-frozen three-card choice.
        assert!(!state.battlefield.contains(&nibbler));
        assert_eq!((state.phase, state.turn_number), (Phase::Cleanup, turn));
        assert!(!departure
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })));
        assert_eq!(
            state
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .requirements,
            vec![(P1, 3), (P3, 1)]
        );
        if pause == 1 {
            // CR 514.1 + CR 800.4a: another head leaving does not rebind this offer.
            assert_eq!(state.waiting_for, prompt);
        }
        state = checked(&state);
        if pause == 0 {
            choose_head(&mut state, P1, &[P1, P3], P1);
        }
        if pause != 2 {
            check_discard(&state, P1, &hand, 3);
            discard(&mut state, P1, &hand[..3]);
        }
        assert_eq!(state.players[1].hand.len(), 8);
        state = checked(&state);
        check_discard(&state, P3, &peer, 1);
        let events = discard(&mut state, P3, &peer[..1]);
        for &card in &hand[..3] {
            once(&events, card, P1);
            assert_eq!(state.objects[&card].zone, Zone::Graveyard);
        }
        once(&events, peer[0], P3);
        assert_eq!(state.players[1].hand.len(), 5);
        assert_eq!(state.players[3].hand.len(), 7);
        assert!(state.pending_cleanup_discards.is_none());
        // CR 514.3a + CR 704.5m: the unattached Aura goes to its owner's graveyard,
        // opening exceptional cleanup priority before another cleanup step.
        assert_eq!(state.objects[&control].zone, Zone::Graveyard);
        assert_eq!(state.phase, Phase::Cleanup);
        assert_eq!(state.active_player, P1);
        assert_eq!(state.turn_number, turn);
        assert!(state.stack.is_empty());
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
        state = checked(&state);
        for seat in [P1, P3, P0] {
            apply(&mut state, seat, GameAction::PassPriority).unwrap();
        }
        assert_eq!((state.active_player, state.turn_number), (P0, turn + 1));
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        checked(&state);
    }
}

#[test]
fn nonterminal_archenemy_departure_prunes_only_the_departed_collection_authority() {
    for legacy in [false, true] {
        for picked in [false, true] {
            let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
            sc.at_phase(Phase::End);
            sc.add_creature_from_oracle(P1, "Thought Nibbler", 1, 1, NIBBLER);
            sc.add_enchantment_from_oracle(P1, "Null Profusion", PROFUSION);
            let hands = [
                islands(&mut sc, P1, 8),
                islands(&mut sc, P2, 8),
                islands(&mut sc, P3, 8),
            ];
            let mut runner = full_control(sc.build());
            runner.state_mut().active_player = P1;
            runner.state_mut().priority_player = P1;
            runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
            let turn = runner.state().turn_number;
            pass_cycle(runner.state_mut(), &HEROES);
            choose_head(runner.state_mut(), P1, &[P1, P2, P3], P1);
            if legacy {
                // Round 3 F3: heroes P2 and P3 hold excess hands the old prompt never
                // recorded, so their discards cannot be recovered from the saved board.
                let Err(error) = decode(legacy_prepick(runner.state(), P1, &hands[0], 8)) else {
                    panic!("an old team prompt with teammate discards must be refused");
                };
                assert!(error.contains("RESTORE_INCOMPATIBLE_CLEANUP_DISCARD: old save: a teammate's cleanup discard cannot be recovered"));
                continue;
            }
            let mut state = checked(runner.state());
            if picked {
                discard(&mut state, P1, &hands[0][..if legacy { 8 } else { 6 }]);
                assert_eq!(state.players[1].hand.len(), 8);
                state = checked(&state);
            }
            let events = apply(&mut state, P1, GameAction::Concede { player_id: P1 })
                .unwrap()
                .events;
            assert!(!events
                .iter()
                .any(|event| matches!(event, GameEvent::Discarded { .. })));
            assert!(state.players[1].is_eliminated);
            for seat in [P0, P2, P3] {
                assert!(!state.players[usize::from(seat.0)].is_eliminated);
            }
            assert_eq!(
                (state.phase, state.turn_number, state.active_player),
                (Phase::Cleanup, turn, P2)
            );
            let batch = state.pending_cleanup_discards.as_ref().unwrap();
            assert!(batch.legacy_offered.is_none());
            assert!(batch.selected.iter().all(|(seat, _)| *seat != P1));
            assert!(batch.choices.iter().all(|(seat, _)| *seat != P1));
            assert_eq!(state.waiting_for, order_prompt(P2, &[P2, P3]));
            state = checked(&state);
            choose_head(&mut state, P2, &[P2, P3], P3);
            discard(&mut state, P3, &hands[2][..1]);
            assert_eq!(state.players[3].hand.len(), 8);
            let events = discard(&mut state, P2, &hands[1][..1]);
            once(&events, hands[1][0], P2);
            once(&events, hands[2][0], P3);
            assert_eq!(state.players[2].hand.len(), 7);
            assert_eq!(state.players[3].hand.len(), 7);
            assert!(state.pending_cleanup_discards.is_none());
            assert_eq!(state.active_player, P0);
        }
    }
}

#[test]
fn nonterminal_cleanup_chooser_without_a_requirement_leaves_surviving_choices_intact() {
    for pause in 0..3 {
        let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
        sc.at_phase(Phase::End);
        sc.add_land_from_oracle(P1, "Reliquary Tower", TOWER);
        islands(&mut sc, P1, 8);
        let hand = islands(&mut sc, P2, 9);
        let peer = islands(&mut sc, P3, 8);
        let mut runner = full_control(sc.build());
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        let turn = runner.state().turn_number;
        pass_cycle(runner.state_mut(), &HEROES);
        // Reliquary Tower: "You have no maximum hand size."
        // CR 514.1 + CR 805.6: P1 orders the team choices without owing a discard.
        assert_eq!(runner.state().waiting_for, order_prompt(P1, &[P2, P3]));
        assert_eq!(
            runner
                .state()
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .requirements,
            vec![(P2, 2), (P3, 1)]
        );
        if pause != 0 {
            choose_head(runner.state_mut(), P1, &[P2, P3], P3);
            check_discard(runner.state(), P3, &peer, 1);
        }
        if pause == 2 {
            discard(runner.state_mut(), P3, &peer[..1]);
        }
        let mut state = checked(runner.state());
        let prompt = state.waiting_for.clone();
        let departure = apply(&mut state, P1, GameAction::Concede { player_id: P1 }).unwrap();
        assert!(state.players[1].is_eliminated);
        for seat in [P0, P2, P3] {
            assert!(!state.players[usize::from(seat.0)].is_eliminated);
        }
        assert_eq!(
            (state.phase, state.turn_number, state.active_player),
            (Phase::Cleanup, turn, P2)
        );
        assert!(!departure
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::Discarded { .. })));
        assert_eq!(
            state
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .requirements,
            vec![(P2, 2), (P3, 1)]
        );
        // CR 800.4a + CR 805.6: only the departed chooser changes; surviving
        // offered hands, frozen counts and collected private picks remain owed.
        if pause == 0 {
            assert_eq!(state.waiting_for, order_prompt(P2, &[P2, P3]));
        } else {
            assert_eq!(state.waiting_for, prompt);
        }
        state = checked(&state);
        if pause == 0 {
            choose_head(&mut state, P2, &[P2, P3], P3);
        }
        if pause != 2 {
            check_discard(&state, P3, &peer, 1);
            discard(&mut state, P3, &peer[..1]);
        }
        assert_eq!(state.players[2].hand.len(), 9);
        assert_eq!(state.players[3].hand.len(), 8);
        state = checked(&state);
        check_discard(&state, P2, &hand, 2);
        let events = discard(&mut state, P2, &hand[..2]);
        for &card in &hand[..2] {
            once(&events, card, P2);
            assert_eq!(state.objects[&card].zone, Zone::Graveyard);
        }
        once(&events, peer[0], P3);
        assert_eq!(state.objects[&peer[0]].zone, Zone::Graveyard);
        assert_eq!(state.players[2].hand.len(), 7);
        assert_eq!(state.players[3].hand.len(), 7);
        assert!(state.pending_cleanup_discards.is_none());
        assert_eq!((state.active_player, state.turn_number), (P0, turn + 1));
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
        checked(&state);
    }
}

#[test]
fn nonterminal_archenemy_departure_reoffers_the_surviving_staged_heads() {
    let mut sc = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    sc.at_phase(Phase::End);
    for _ in 0..2 {
        sc.add_enchantment_from_oracle(P0, "Rest in Peace", RIP);
    }
    let hands = [
        islands(&mut sc, P1, 8),
        islands(&mut sc, P2, 8),
        islands(&mut sc, P3, 8),
    ];
    let mut runner = full_control(sc.build());
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    pass_cycle(runner.state_mut(), &HEROES);
    choose_head(runner.state_mut(), P1, &[P1, P2, P3], P1);
    discard(runner.state_mut(), P1, &hands[0][..1]);
    choose_head(runner.state_mut(), P1, &[P2, P3], P2);
    discard(runner.state_mut(), P2, &hands[1][..1]);
    let events = discard(runner.state_mut(), P3, &hands[2][..1]);
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { .. })));
    assert_eq!(runner.state().waiting_for, order_prompt(P1, &[P1, P2, P3]));
    let turn = runner.state().turn_number;
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(
        (
            runner.state().phase,
            runner.state().turn_number,
            runner.state().active_player
        ),
        (Phase::Cleanup, turn, P2)
    );
    assert_eq!(runner.state().waiting_for, order_prompt(P2, &[P2, P3]));
    *runner.state_mut() = checked(runner.state());
    let batch = runner.state().pending_cleanup_discards.as_ref().unwrap();
    assert!(
        batch.choices.is_empty() && batch.selected.is_empty() && batch.legacy_offered.is_none()
    );
    choose_head(runner.state_mut(), P2, &[P2, P3], P3);
    let events = apply(
        runner.state_mut(),
        P3,
        GameAction::ChooseReplacement { index: 0 },
    )
    .unwrap()
    .events;
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { .. })));
    assert_eq!(runner.state().objects[&hands[1][0]].zone, Zone::Hand);
    let mut state = checked(runner.state());
    let events = finish_replacements(&mut state);
    for (seat, hand) in [(P2, &hands[1]), (P3, &hands[2])] {
        once(&events, hand[0], seat);
        assert_eq!(state.objects[&hand[0]].zone, Zone::Exile);
        assert_eq!(state.players[usize::from(seat.0)].hand.len(), 7);
    }
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { player_id: P1, .. })));
    assert!(state.pending_cleanup_discards.is_none());
    assert_eq!(state.active_player, P0);
}

fn assert_cleanup_match_forfeit(
    mut state: GameState,
    hand: &[ObjectId],
    forfeiting_player: PlayerId,
) {
    assert_eq!(state.players.len(), 2);
    assert_eq!(state.match_config.match_type, MatchType::Bo3);
    assert_eq!(state.match_phase, MatchPhase::InGame);
    assert!(state.pending_cleanup_discards.is_some());
    let zones: Vec<_> = state
        .objects
        .iter()
        .map(|(&id, object)| (id, object.zone))
        .collect();
    let winner = if forfeiting_player == P0 { P1 } else { P0 };
    let events = apply_trusted_match_forfeit(
        &mut state,
        forfeiting_player,
        MatchForfeitCause::MatchConcede,
    )
    .unwrap();
    assert_eq!(
        events,
        vec![GameEvent::GameOver {
            winner: Some(winner)
        }]
    );
    assert!(state.pending_cleanup_discards.is_none());
    assert!(state.pending_replacement.is_none());
    assert!(state.resolution_stack.is_empty());
    let restored = checked(&state);
    for candidate in [&state, &restored] {
        assert_eq!(candidate.match_phase, MatchPhase::Completed);
        assert_eq!(
            candidate.waiting_for,
            WaitingFor::GameOver {
                winner: Some(winner)
            }
        );
        assert!(candidate.pending_cleanup_discards.is_none());
        assert!(candidate.pending_replacement.is_none());
        assert!(candidate.resolution_stack.is_empty());
        assert!(candidate.resolving_stack_entry.is_none());
        assert_eq!(
            candidate.players[0]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            hand
        );
        for &(id, zone) in &zones {
            assert_eq!(
                candidate.objects[&id].zone, zone,
                "forfeit never delivers a card"
            );
        }
    }
}

#[test]
fn trusted_match_forfeit_retires_cleanup_collection_for_either_seat() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    let hand = islands(&mut sc, P0, 8);
    let mut runner = full_control(sc.build());
    runner.state_mut().set_match_config(MatchConfig {
        match_type: MatchType::Bo3,
        ..Default::default()
    });
    pass_cycle(runner.state_mut(), &[P0, P1]);
    // CR 514.1: this is the real, still-unanswered cleanup discard choice.
    check_discard(runner.state(), P0, &hand, 1);
    assert!(runner.state().resolution_stack.is_empty());
    for forfeiting_player in [P0, P1] {
        assert_cleanup_match_forfeit(runner.state().clone(), &hand, forfeiting_player);
    }
}

#[test]
fn trusted_match_forfeit_abandons_cleanup_replacement_cohorts_for_either_seat() {
    for outer in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        for _ in 0..2 {
            sc.add_enchantment_from_oracle(P1, "Rest in Peace", RIP);
        }
        let (mut runner, hand) = if outer {
            synthetic_optional_discard_runner(sc, 9)
        } else {
            let hand = islands(&mut sc, P0, 9);
            (full_control(sc.build()), hand)
        };
        runner.state_mut().set_match_config(MatchConfig {
            match_type: MatchType::Bo3,
            ..Default::default()
        });
        pass_cycle(runner.state_mut(), &[P0, P1]);
        check_discard(runner.state(), P0, &hand, 2);
        discard(runner.state_mut(), P0, &hand[..2]);
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P0,
                objects: hand[..2].to_vec(),
            }
        );
        discard(runner.state_mut(), P0, &hand[..1]);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        let staged = runner
            .state()
            .active_batch_delivery()
            .unwrap()
            .staged
            .as_ref()
            .unwrap();
        assert!(staged.asking.is_some());
        assert!(staged
            .members
            .iter()
            .any(|member| member.held_decision.is_some()));
        assert!(staged.members.iter().all(|member| {
            member.state
                == if outer {
                    StagedBatchMemberState::OuterConsulting
                } else {
                    StagedBatchMemberState::InnerConsulting
                }
        }));
        assert!(hand
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Hand));
        for forfeiting_player in [P0, P1] {
            assert_cleanup_match_forfeit(runner.state().clone(), &hand, forfeiting_player);
        }
    }
}

#[test]
fn terminal_concessions_retire_cleanup_without_delivery_or_resurrection() {
    for (replacement_pause, replacement_head) in [
        (false, None),
        (true, None),
        (true, Some(P0)),
        (true, Some(P1)),
    ] {
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::End);
        for _ in 0..2 {
            sc.add_enchantment_from_oracle(P2, "Rest in Peace", RIP);
        }
        let hands = [islands(&mut sc, P0, 8), islands(&mut sc, P1, 8)];
        let mut runner = full_control(sc.build());
        pass_cycle(runner.state_mut(), &SEATS);
        if replacement_pause {
            choose_head(runner.state_mut(), P0, &[P0, P1], P0);
            discard(runner.state_mut(), P0, &hands[0][..1]);
            discard(runner.state_mut(), P1, &hands[1][..1]);
            if let Some(head) = replacement_head {
                choose_head(runner.state_mut(), P0, &[P0, P1], head);
                assert!(
                    matches!(runner.state().waiting_for, WaitingFor::ReplacementChoice { player, .. } if player == head)
                );
            }
        }
        let start = runner.state().clone();
        for seat in [P0, P2] {
            let mut state = start.clone();
            assert_eq!(state.players[0].hand.len(), 8);
            assert_eq!(state.players[1].hand.len(), 8);
            let events = apply(&mut state, seat, GameAction::Concede { player_id: seat })
                .unwrap()
                .events;
            assert!(matches!(state.waiting_for, WaitingFor::GameOver { .. }));
            assert!(state.pending_cleanup_discards.is_none());
            assert!(state.resolution_stack.is_empty());
            assert!(state.resolving_stack_entry.is_none());
            assert!(!events
                .iter()
                .any(|event| matches!(event, GameEvent::Discarded { .. })));
            assert!(wire(&state)["state"].get("game_end").is_none());
            let mut state = checked(&state);
            assert!(matches!(state.waiting_for, WaitingFor::GameOver { .. }));
            assert!(apply(&mut state, P0, GameAction::PassPriority).is_err());
            assert!(apply(
                &mut state,
                P0,
                GameAction::SelectCards {
                    cards: hands[0][..1].to_vec()
                }
            )
            .is_err());
            assert!(state.pending_cleanup_discards.is_none());
        }
        if !replacement_pause {
            // Reader-shape control only: four-seat sideboarding is not a live 2HG path.
            let mut between = start;
            between.pending_cleanup_discards = None;
            between.match_phase = MatchPhase::BetweenGames;
            between.waiting_for = WaitingFor::BetweenGamesSideboard {
                player: P0,
                game_number: 2,
                score: Default::default(),
                min_main_deck_size: 0,
                max_sideboard_size: None,
            };
            let restored = checked(&between);
            assert_eq!(restored.match_phase, MatchPhase::BetweenGames);
            assert!(matches!(
                restored.waiting_for,
                WaitingFor::BetweenGamesSideboard { .. }
            ));
            assert!(restored.pending_cleanup_discards.is_none());
        }
    }
}

#[test]
fn cleanup_interaction_and_controlled_turn_keep_semantic_hand_ownership() {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, submit_interaction,
    };
    use engine::types::interaction::{
        InteractionAvailability, InteractionOpportunityResponse, InteractionPresentationSurface,
        InteractionResponse, InteractionResponseSpec, InteractionSessionId, InteractionSubmission,
    };
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    islands(&mut sc, P0, 8);
    islands(&mut sc, P1, 8);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("cleanup-roundtrip".into()),
    )
    .unwrap();
    assert_eq!(runner.state().waiting_for, order_prompt(P0, &[P0, P1]));
    for (step, actor) in [P0, P1, P0].into_iter().enumerate() {
        let filtered = engine::game::visibility::filter_state_for_viewer(runner.state(), actor);
        let view = derive_viewer_interaction(runner.state(), &filtered, actor);
        assert!(view.can_submit);
        let witness = if step == 0 {
            // CR 805.6: the team chooses its order; NamedChoice publishes an
            // explicit text schema, not an automatic progress witness.
            assert_eq!(view.availability, InteractionAvailability::InputRequired);
            assert_eq!(view.opportunities.len(), 1);
            let opportunity = &view.opportunities[0];
            let InteractionOpportunityResponse::Schema {
                spec:
                    InteractionResponseSpec::Text {
                        allow_arbitrary: false,
                        count: 1,
                        ..
                    },
                candidates,
            } = &opportunity.response
            else {
                panic!("published cleanup team-order text schema");
            };
            let options: Vec<_> = candidates
                .iter()
                .flat_map(|candidate| &candidate.surfaces)
                .filter_map(|surface| match surface {
                    InteractionPresentationSurface::Value { value, .. } => Some(value.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(options, ["0", "1"]);
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response: InteractionResponse::Text {
                    values: vec![options[1].to_string()],
                },
            }
        } else {
            let InteractionAvailability::ProgressAvailable { witness } = view.availability else {
                panic!("published cleanup card-selection progress witness");
            };
            witness
        };
        let mut wrong = runner.state().clone();
        assert!(submit_interaction(&mut wrong, P2, witness.clone()).is_err());
        let stale = witness.clone();
        submit_interaction(runner.state_mut(), actor, witness).unwrap();
        assert!(submit_interaction(runner.state_mut(), actor, stale).is_err());
        *runner.state_mut() = checked(runner.state());
        if step < 2 {
            // CR 805.6: neither hand moves before the final head answers.
            assert_eq!(runner.state().players[0].hand.len(), 8);
            assert_eq!(runner.state().players[1].hand.len(), 8);
            let expected = if step == 0 { P1 } else { P0 };
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::DiscardToHandSize { player, count: 1, .. } if player == expected)
            );
        }
    }
    assert_eq!(runner.state().players[0].hand.len(), 7);
    assert_eq!(runner.state().players[1].hand.len(), 7);

    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    let first = islands(&mut sc, P0, 8);
    let second = islands(&mut sc, P1, 8);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    let state = runner.state_mut();
    state.turn_decision_controller = Some(P2);
    state.turn_decision_control_timestamp = Some(1);
    state.active_full_turn_control = Some(ActivePlayerControl {
        controller: P2,
        timestamp: 1,
    });
    assert!(apply(state, P2, GameAction::Concede { player_id: P1 }).is_err());
    let mut self_concession = state.clone();
    apply(
        &mut self_concession,
        P1,
        GameAction::Concede { player_id: P1 },
    )
    .unwrap();
    assert!(matches!(
        self_concession.waiting_for,
        WaitingFor::GameOver { .. }
    ));
    assert!(self_concession.pending_cleanup_discards.is_none());
    assert!(apply(state, P0, GameAction::ChooseOption { choice: "1".into() }).is_err());
    apply(state, P2, GameAction::ChooseOption { choice: "1".into() }).unwrap();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::DiscardToHandSize { player: P1, .. }
    ));
    assert!(apply(
        state,
        P1,
        GameAction::SelectCards {
            cards: second[..1].to_vec()
        }
    )
    .is_err());
    apply(
        state,
        P2,
        GameAction::SelectCards {
            cards: second[..1].to_vec(),
        },
    )
    .unwrap();
    assert_eq!(state.players[1].hand.len(), 8);
    apply(
        state,
        P2,
        GameAction::SelectCards {
            cards: first[..1].to_vec(),
        },
    )
    .unwrap();
    assert_eq!(state.players[0].hand.len(), 7);
    assert_eq!(state.players[1].hand.len(), 7);
}

#[test]
fn maximum_setters_adjustments_and_cross_zone_timestamps_compose_in_order() {
    for tower in [false, true] {
        for setter_last in [false, true] {
            let mut sc = GameScenario::new();
            sc.at_phase(Phase::End);
            let add_other = |sc: &mut GameScenario| {
                if tower {
                    sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER).id()
                } else {
                    sc.add_creature_from_oracle(P0, "Thought Nibbler", 1, 1, NIBBLER)
                        .id()
                }
            };
            if setter_last {
                add_other(&mut sc);
            }
            sc.add_enchantment_from_oracle(P0, "Null Profusion", PROFUSION);
            if !setter_last {
                add_other(&mut sc);
            }
            let hand = islands(&mut sc, P0, 8);
            let mut runner = full_control(sc.build());
            pass_cycle(runner.state_mut(), &[P0, P1]);
            if tower && !setter_last {
                assert_eq!(runner.state().active_player, P1);
                assert_eq!(runner.state().players[0].hand.len(), 8);
            } else {
                let count = if setter_last { 6 } else { 8 };
                check_discard(runner.state(), P0, &hand, count);
                *runner.state_mut() = checked(runner.state());
                discard(runner.state_mut(), P0, &hand[..count]);
                assert_eq!(runner.state().players[0].hand.len(), 8 - count);
                assert_eq!(runner.state().active_player, P1);
            }
        }
    }
}

#[test]
fn no_maximum_ignores_later_adjustments_but_removing_its_source_restores_them() {
    for remove in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        let tower = sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER).id();
        let nibbler = sc
            .add_creature_from_oracle(P0, "Thought Nibbler", 1, 1, NIBBLER)
            .id();
        let hand = islands(&mut sc, P0, 8);
        let mut runner = full_control(sc.build());
        assert!(!runner.state().objects[&tower].static_definitions.is_empty());
        assert!(!runner.state().objects[&nibbler]
            .static_definitions
            .is_empty());
        if remove {
            engine::game::zones::move_to_zone(
                runner.state_mut(),
                tower,
                Zone::Graveyard,
                &mut Vec::new(),
            );
        }
        pass_cycle(runner.state_mut(), &[P0, P1]);
        if remove {
            check_discard(runner.state(), P0, &hand, 3);
            discard(runner.state_mut(), P0, &hand[..3]);
        }
        assert_eq!(
            runner.state().players[0].hand.len(),
            if remove { 5 } else { 8 }
        );
        assert_eq!(runner.state().active_player, P1);
    }
}

#[test]
fn maximum_affected_player_and_functioning_gates_remain_live() {
    for controller in [P1, P2] {
        for disabled in 0..3 {
            let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
            sc.at_phase(Phase::End);
            let miser = sc
                .add_creature_from_oracle(controller, "Gnat Miser", 1, 1, GNAT)
                .id();
            if disabled == 2 {
                sc.add_enchantment_from_oracle(
                    P2,
                    "Humility",
                    "All creatures lose all abilities and have base power and toughness 1/1.",
                );
            }
            let hands = [islands(&mut sc, P0, 8), islands(&mut sc, P1, 8)];
            islands(&mut sc, P2, 9);
            islands(&mut sc, P3, 9);
            let mut runner = full_control(sc.build());
            assert!(!runner.state().objects[&miser]
                .base_static_definitions
                .is_empty());
            if disabled == 1 {
                engine::game::phasing::phase_out_object(
                    runner.state_mut(),
                    miser,
                    engine::game::game_object::PhaseOutCause::Directly,
                    &mut Vec::new(),
                );
            }
            pass_cycle(runner.state_mut(), &SEATS);
            let count = if controller == P2 && disabled == 0 {
                2
            } else {
                1
            };
            choose_head(runner.state_mut(), P0, &[P0, P1], P0);
            check_discard(runner.state(), P0, &hands[0], count);
            discard(runner.state_mut(), P0, &hands[0][..count]);
            check_discard(runner.state(), P1, &hands[1], count);
            discard(runner.state_mut(), P1, &hands[1][..count]);
            assert_eq!(runner.state().players[0].hand.len(), 8 - count);
            assert_eq!(runner.state().players[1].hand.len(), 8 - count);
            assert_eq!(runner.state().players[2].hand.len(), 9);
            assert_eq!(runner.state().players[3].hand.len(), 9);
        }
    }
    // The source's own side retains individual maxima of seven, too.
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    sc.add_creature_from_oracle(P2, "Gnat Miser", 1, 1, GNAT);
    let first = islands(&mut sc, P2, 8);
    let second = islands(&mut sc, P3, 8);
    let mut runner = full_control(sc.build());
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };
    pass_cycle(runner.state_mut(), &[P2, P3, P0, P1]);
    choose_head(runner.state_mut(), P2, &[P2, P3], P3);
    check_discard(runner.state(), P3, &second, 1);
    discard(runner.state_mut(), P3, &second[..1]);
    check_discard(runner.state(), P2, &first, 1);
    discard(runner.state_mut(), P2, &first[..1]);
    assert_eq!(runner.state().players[2].hand.len(), 7);
    assert_eq!(runner.state().players[3].hand.len(), 7);
    assert_eq!(runner.state().active_player, P0);
}

#[test]
fn midnight_oil_equal_to_is_timestamp_ordered_and_remeasured_on_the_next_cleanup() {
    for oil_last in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        if oil_last {
            sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
        }
        let oil = sc.add_enchantment_from_oracle(P0, "Midnight Oil", OIL).id();
        sc.with_counter(oil, CounterType::Generic("hour".into()), 7);
        if !oil_last {
            sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
        }
        let hand = islands(&mut sc, P0, 8);
        let mut runner = full_control(sc.build());
        pass_cycle(runner.state_mut(), &[P0, P1]);
        if oil_last {
            check_discard(runner.state(), P0, &hand, 1);
            discard(runner.state_mut(), P0, &hand[..1]);
            assert_eq!(runner.state().phase, Phase::Cleanup);
            assert_eq!(
                runner
                    .state()
                    .stack
                    .iter()
                    .filter(|entry| entry.source_id == oil)
                    .count(),
                1
            );
            runner.advance_until_stack_empty();
            let timestamp = runner.state().objects[&oil].timestamp;
            runner
                .state_mut()
                .objects
                .get_mut(&oil)
                .unwrap()
                .counters_mut(Reader::Outside)
                .insert(CounterType::Generic("hour".into()), 5);
            pass_cycle(runner.state_mut(), &[P0, P1]);
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::DiscardToHandSize {
                    player: P0,
                    count: 2,
                    ..
                }
            ));
            assert_eq!(runner.state().objects[&oil].timestamp, timestamp);
            discard(runner.state_mut(), P0, &hand[1..3]);
            runner.advance_until_stack_empty();
            pass_cycle(runner.state_mut(), &[P0, P1]);
            assert_eq!(runner.state().players[0].hand.len(), 5);
        } else {
            assert_eq!(runner.state().players[0].hand.len(), 8);
        }
        assert_eq!(runner.state().active_player, P1);
    }
}

#[test]
fn collected_owner_graveyard_order_survives_checked_team_save() {
    let db = crate::support::shared_card_db().unwrap();
    for reverse in [false, true] {
        let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        sc.at_phase(Phase::End);
        let mut hand = islands(&mut sc, P0, 8);
        hand.push(sc.add_real_card(P0, "Forest", Zone::Hand, db));
        let peer = islands(&mut sc, P1, 8);
        let mut runner = full_control(sc.build());
        pass_cycle(runner.state_mut(), &SEATS);
        choose_head(runner.state_mut(), P0, &[P0, P1], P0);
        let picks = if reverse {
            vec![hand[8], hand[0]]
        } else {
            vec![hand[0], hand[8]]
        };
        discard(runner.state_mut(), P0, &picks);
        assert!(picks
            .iter()
            .all(|id| runner.state().objects[id].zone == Zone::Hand));
        let mut state = checked(runner.state());
        assert!(state
            .pending_cleanup_discards
            .as_ref()
            .unwrap()
            .selected
            .iter()
            .map(|(_, card)| card.object_id)
            .eq(picks.iter().copied()));
        let events = discard(&mut state, P1, &peer[..1]);
        // CR 404.3: preserve the owner's submitted insertion order, not hand order.
        assert!(state.players[0]
            .graveyard
            .iter()
            .rev()
            .take(2)
            .copied()
            .eq(picks.iter().rev().copied()));
        for id in picks {
            once(&events, id, P0);
        }
        once(&events, peer[0], P1);
        assert!(state.pending_cleanup_discards.is_none());
        assert_eq!(state.players[0].hand.len(), 7);
        assert_eq!(state.players[1].hand.len(), 7);
        assert_eq!(state.active_player, P2);
    }
}

#[test]
fn revealed_cleanup_pick_is_private_through_replacement_order_and_answer() {
    use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    for _ in 0..2 {
        sc.add_enchantment_from_oracle(P1, "Rest in Peace", RIP);
    }
    let hand = islands(&mut sc, P0, 9);
    let mut runner = full_control(sc.build());
    // Durable public-reveal marker used by the engine's reveal journal. Unlike
    // revealed_cards (the current action's reveal lease), this survives passes.
    runner.state_mut().public_revealed_cards.insert(hand[0]);
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&hand[0]].name,
        "Island"
    );
    pass_cycle(runner.state_mut(), &[P0, P1]);
    check_discard(runner.state(), P0, &hand, 2);
    discard(runner.state_mut(), P0, &hand[..2]);
    let prompt = WaitingFor::ReplacementDecisionOrder {
        player: P0,
        objects: hand[..2].to_vec(),
    };
    assert_eq!(runner.state().waiting_for, prompt);
    assert_eq!(
        filter_state_for_viewer(runner.state(), P0).waiting_for,
        prompt
    );
    // Reach guard: the opponent still knows the selected Island's identity.
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).objects[&hand[0]].name,
        "Island"
    );
    for view in [
        filter_state_for_viewer(runner.state(), P1),
        filter_state_for_unseated_viewer(runner.state()),
    ] {
        // F1: fails on old code: the revealed Island survives the identity-only
        // filter even though its membership in the discard selection is private.
        assert_eq!(
            view.waiting_for,
            WaitingFor::ReplacementDecisionOrder {
                player: P0,
                objects: vec![],
            }
        );
        assert!(view.pending_cleanup_discards.is_none());
        assert!(view.resolution_stack.is_empty());
    }
    assert_eq!(
        runner.state().waiting_for,
        prompt,
        "authority retains real ids"
    );
    // Choose the second decision first; the chooser's projected ids round-trip.
    discard(runner.state_mut(), P0, &hand[1..2]);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    assert!(filter_state_for_viewer(runner.state(), P1)
        .pending_replacement
        .is_none());
    finish_replacements(runner.state_mut());
    assert_eq!(runner.state().objects[&hand[0]].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&hand[1]].zone, Zone::Exile);
    assert_eq!(runner.state().players[0].hand.len(), 7);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
}

#[test]
fn nerd_rage_and_null_profusion_use_the_live_grants_timestamp_in_both_orders() {
    let db = crate::support::shared_card_db().unwrap();
    for rage_last in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PostCombatMain);
        let elves = sc.add_real_card(P0, "Llanowar Elves", Zone::Battlefield, db);
        let profusion = sc
            .add_enchantment_to_hand_from_oracle(P0, "Null Profusion", PROFUSION)
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{B}{B}"))
            .id();
        let rage = sc
            .add_spell_to_hand(P0, "Nerd Rage", false)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{2}{U}"))
            .from_oracle_text_with_keywords(&["Enchant"], NERD_RAGE)
            .id();
        islands(&mut sc, P0, 8);
        sc.with_library_top(P0, &["Island"; 32]);
        sc.with_library_top(P1, &["Island"; 4]);
        sc.with_mana_pool(
            P0,
            [
                ManaType::Black,
                ManaType::Black,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
                ManaType::Colorless,
            ]
            .map(|color| ManaUnit::new(color, elves, false, Vec::new()))
            .to_vec(),
        );
        let mut runner = full_control(sc.build());
        if rage_last {
            runner.cast(profusion).resolve();
            runner.cast(rage).target_object(elves).resolve();
        } else {
            runner.cast(rage).target_object(elves).resolve();
            runner.cast(profusion).resolve();
        }
        assert_eq!(
            runner.state().objects[&rage]
                .attached_to
                .as_ref()
                .and_then(|host| host.as_object()),
            Some(elves)
        );
        assert!(
            runner.state().objects[&elves].timestamp < runner.state().objects[&profusion].timestamp
        );
        // Nerd Rage draws two; Profusion additionally draws one for Rage's
        // cast exactly when Profusion was already on the battlefield.
        let count = 10 + usize::from(rage_last);
        assert_eq!(runner.state().players[0].hand.len(), count);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        // Also prove that grant provenance is rebuilt, not persisted.
        let start = checked(runner.state());
        for mut state in [runner.state().clone(), start] {
            let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
            pass_cycle(&mut state, &[P0, P1]); // main -> end
            pass_cycle(&mut state, &[P0, P1]); // end -> cleanup
                                               // CR 613.7a + CR 613.11: the Aura's grant is later than its host.
            if rage_last {
                // F3: fails on old code: the older Elves timestamp incorrectly
                // lets Profusion force a discard instead of ending the turn.
                assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
                assert_eq!(state.players[0].hand.len(), count);
            } else {
                check_discard(&state, P0, &hand, count - 2);
                discard(&mut state, P0, &hand[..count - 2]);
                assert_eq!(state.players[0].hand.len(), 2);
            }
            assert_eq!(state.active_player, P1);
        }
    }
}

#[test]
fn sea_gate_restoration_live_casts_order_emblems_and_refuse_ambiguous_old_saves() {
    for sea_gate_first in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PostCombatMain);
        let profusion = sc
            .add_enchantment_to_hand_from_oracle(P0, "Null Profusion", PROFUSION)
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{B}{B}"))
            .id();
        let sea_gate = sc
            .add_spell_to_hand_from_oracle(P0, "Sea Gate Restoration", false, SEA_GATE)
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{U}{U}{U}"))
            .id();
        islands(&mut sc, P0, 8);
        sc.with_library_top(P0, &["Island"; 32]);
        sc.with_library_top(P1, &["Island"; 4]);
        sc.with_mana_pool(
            P0,
            std::iter::repeat_n(ManaType::Colorless, 8)
                .chain([ManaType::Black; 2])
                .chain([ManaType::Blue; 3])
                .map(|color| ManaUnit::new(color, sea_gate, false, Vec::new()))
                .collect(),
        );
        let mut runner = full_control(sc.build());
        if sea_gate_first {
            runner.cast(sea_gate).resolve();
            runner.cast(profusion).resolve();
        } else {
            runner.cast(profusion).resolve();
            runner.cast(sea_gate).resolve();
        }
        assert_eq!(runner.state().objects[&sea_gate].zone, Zone::Graveyard);
        assert!(runner.state().battlefield.contains(&profusion));
        let emblems: Vec<_> = runner
            .state()
            .command_zone
            .iter()
            .copied()
            .filter(|id| runner.state().objects[id].is_emblem)
            .collect();
        assert_eq!(
            emblems.len(),
            1,
            "the real sorcery created the persistent effect"
        );
        let emblem = emblems[0];
        assert!(runner.state().objects[&emblem].timestamp > 0);
        assert_eq!(
            runner.state().objects[&emblem].timestamp
                < runner.state().objects[&profusion].timestamp,
            sea_gate_first
        );
        let count = if sea_gate_first { 18 } else { 19 };
        assert_eq!(runner.state().players[0].hand.len(), count);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        let current = checked(runner.state());
        let mut old = runner.state().clone();
        old.objects.get_mut(&emblem).unwrap().timestamp = 0;
        // F4: fails by assertion on old code: checked restore accepts this save
        // despite having no evidence for the emblem/Profusion relative order.
        let restored = decode(wire(&old));
        assert!(
            restored.is_err(),
            "ambiguous old hand-size order must be refused"
        );
        let error = restored.err().unwrap();
        assert!(
            error.contains("old save")
                && error.contains("relative hand-size order cannot be known")
        );
        for mut state in [runner.state().clone(), current] {
            let hand: Vec<_> = state.players[0].hand.iter().copied().collect();
            pass_cycle(&mut state, &[P0, P1]);
            pass_cycle(&mut state, &[P0, P1]);
            // CR 613.11: the last rule-changing setter wins across zones.
            if sea_gate_first {
                check_discard(&state, P0, &hand, count - 2);
                discard(&mut state, P0, &hand[..count - 2]);
                assert_eq!(state.players[0].hand.len(), 2);
            } else {
                assert_eq!(state.players[0].hand.len(), count);
            }
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
        }
    }
}

#[test]
fn old_sea_gate_emblem_without_a_competing_source_restores_unchanged() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    let sea_gate = sc
        .add_spell_to_hand_from_oracle(P0, "Sea Gate Restoration", false, SEA_GATE)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{U}{U}{U}"))
        .id();
    islands(&mut sc, P0, 8);
    sc.with_library_top(P0, &["Island"; 32]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P0,
        [ManaType::Colorless; 4]
            .into_iter()
            .chain([ManaType::Blue; 3])
            .map(|color| ManaUnit::new(color, sea_gate, false, Vec::new()))
            .collect(),
    );
    let mut runner = full_control(sc.build());
    runner.cast(sea_gate).resolve();
    let emblem = *runner
        .state()
        .command_zone
        .iter()
        .find(|id| runner.state().objects[id].is_emblem)
        .expect("Sea Gate Restoration created its emblem");
    runner
        .state_mut()
        .objects
        .get_mut(&emblem)
        .unwrap()
        .timestamp = 0;
    let mut state = decode(wire(runner.state())).expect("no competing hand-size source");
    assert_eq!(state.objects[&emblem].timestamp, 0);
    assert_eq!(state.players[0].hand, runner.state().players[0].hand);
    assert_eq!(state.players[0].hand.len(), 17);
    pass_cycle(&mut state, &[P0, P1]);
    pass_cycle(&mut state, &[P0, P1]);
    assert_eq!(state.players[0].hand.len(), 17);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
}

#[test]
fn old_sea_gate_emblem_with_an_order_independent_source_restores_unchanged() {
    // Reliquary Tower: "You have no maximum hand size." Both orders against the
    // emblem's own "no maximum hand size" give no maximum, so nothing is ambiguous.
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
    let sea_gate = sc
        .add_spell_to_hand_from_oracle(P0, "Sea Gate Restoration", false, SEA_GATE)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{U}{U}{U}"))
        .id();
    islands(&mut sc, P0, 8);
    sc.with_library_top(P0, &["Island"; 32]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P0,
        [ManaType::Colorless; 4]
            .into_iter()
            .chain([ManaType::Blue; 3])
            .map(|color| ManaUnit::new(color, sea_gate, false, Vec::new()))
            .collect(),
    );
    let mut runner = full_control(sc.build());
    runner.cast(sea_gate).resolve();
    let emblem = *runner
        .state()
        .command_zone
        .iter()
        .find(|id| runner.state().objects[id].is_emblem)
        .expect("Sea Gate Restoration created its emblem");
    runner
        .state_mut()
        .objects
        .get_mut(&emblem)
        .unwrap()
        .timestamp = 0;
    let mut state = decode(wire(runner.state())).expect("order cannot change the result");
    assert_eq!(state.objects[&emblem].timestamp, 0);
    pass_cycle(&mut state, &[P0, P1]);
    pass_cycle(&mut state, &[P0, P1]);
    assert_eq!(state.players[0].hand.len(), 17);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
}

/// Null Profusion, then Sea Gate Restoration (its emblem, newest), with Reliquary
/// Tower in play. Returns the runner and the Sea Gate emblem's id.
fn profusion_then_sea_gate_with_tower(
    unrelated_emblem_first: bool,
    with_tower: bool,
) -> (GameRunner, ObjectId) {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    let tower = with_tower.then(|| sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER).id());
    let profusion = sc
        .add_enchantment_to_hand_from_oracle(P0, "Null Profusion", PROFUSION)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{B}{B}"))
        .id();
    let sea_gate = sc
        .add_spell_to_hand_from_oracle(P0, "Sea Gate Restoration", false, SEA_GATE)
        .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{4}{U}{U}{U}"))
        .id();
    islands(&mut sc, P0, 8);
    sc.with_library_top(P0, &["Island"; 32]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P0,
        std::iter::repeat_n(ManaType::Colorless, 8)
            .chain([ManaType::Black; 2])
            .chain([ManaType::Blue; 3])
            .map(|color| ManaUnit::new(color, sea_gate, false, Vec::new()))
            .collect(),
    );
    let mut runner = full_control(sc.build());
    if unrelated_emblem_first {
        // An older emblem with no hand-size effect, first in the command zone
        // (the shape of Chandra, Torch of Defiance's emblem).
        let unrelated = engine::game::effects::create_emblem::grant_emblem(
            runner.state_mut(),
            P1,
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        runner
            .state_mut()
            .objects
            .get_mut(&unrelated)
            .unwrap()
            .timestamp = 0;
    }
    runner.cast(profusion).resolve();
    runner.cast(sea_gate).resolve();
    // The Tower is the newest source (played last), so it hides the order.
    if let Some(tower) = tower {
        let newest = runner.state_mut().next_timestamp();
        runner
            .state_mut()
            .objects
            .get_mut(&tower)
            .unwrap()
            .timestamp = newest;
    }
    let emblem = *runner
        .state()
        .command_zone
        .iter()
        .find(|id| {
            let object = &runner.state().objects[id];
            object.is_emblem && object.timestamp > 0
        })
        .expect("Sea Gate Restoration created its emblem");
    runner
        .state_mut()
        .objects
        .get_mut(&emblem)
        .unwrap()
        .timestamp = 0;
    (runner, emblem)
}

#[test]
fn old_save_with_profusion_emblem_and_a_third_no_maximum_source_is_refused() {
    // Matt F1 (2nd review): Null Profusion, then Sea Gate Restoration, then
    // Reliquary Tower. Both old compositions say "no maximum" because of the
    // Tower, but once the Tower leaves the zero emblem would lose to Profusion
    // (CR 613.11: the emblem is newest). The order matters, so refuse.
    // Fails on the previous code: the Tower hid the difference and decode was Ok.
    let (runner, _emblem) = profusion_then_sea_gate_with_tower(false, true);
    let Err(error) = decode(wire(runner.state())) else {
        panic!("an ambiguous old save must be refused whatever else is in play");
    };
    assert!(
        error.contains("old save") && error.contains("relative hand-size order cannot be known"),
        "{error}"
    );
}

#[test]
fn old_save_refusal_names_the_hand_size_emblem_not_an_unrelated_older_one() {
    // Matt F2 (2nd review): an unrelated timestamp-0 emblem listed first must
    // not be named. Fails on the previous code: it reported the first
    // timestamp-0 emblem in the command zone.
    let (runner, emblem) = profusion_then_sea_gate_with_tower(true, false);
    let unrelated = *runner
        .state()
        .command_zone
        .iter()
        .find(|id| **id != emblem && runner.state().objects[id].is_emblem)
        .expect("the unrelated emblem is present");
    assert_ne!(unrelated, emblem);
    let Err(error) = decode(wire(runner.state())) else {
        panic!("the ambiguous hand-size save is refused");
    };
    assert!(
        error.contains(&format!("emblem {emblem:?} with")),
        "names the Sea Gate emblem: {error}"
    );
    assert!(
        !error.contains(&format!("emblem {unrelated:?} with")),
        "must not name the unrelated emblem: {error}"
    );
}

#[test]
fn a_player_at_zero_life_stays_in_the_game_until_the_cleanup_discard_is_done() {
    // Yurlok of Scorch Thrash: "A player losing unspent mana causes that player to lose that
    // much life.\n{1}, {T}: Each player adds {B}{R}{G}." Temple Bell: "{T}: Each player draws
    // a card." Waylay: "Create three 2/2 white Knight creature tokens. Exile them at the
    // beginning of the next cleanup step." CR 514.1 + CR 514.2 + CR 104.3b: the cleanup
    // discard comes before the state-based actions of the repeated cleanup, so P1 (at 3
    // life, losing 3 to the mana drain) is still in the game at P0's discard prompt.
    // Fails on the previous code: the player-loss check ended the game at the prompt.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    sc.with_life(P1, 3);
    let waylay = sc.add_real_card(P0, "Waylay", Zone::Hand, db);
    for _ in 0..4 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let bell = sc.add_real_card(P0, "Temple Bell", Zone::Battlefield, db);
    let hand = islands(&mut sc, P0, 7);
    sc.with_library_top(P0, &["Island"; 4]);
    sc.with_library_top(P1, &["Island"; 4]);
    let mut runner = full_control(sc.build());
    for _ in 0..3 {
        tap_plains(&mut runner);
    }
    runner.cast(waylay).resolve();
    pass_cycle(runner.state_mut(), &[P0, P1]);
    assert_eq!(runner.state().phase, Phase::Cleanup);
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::ActivateAbility {
            source_id: bell,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), 8);
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    pass_cycle(runner.state_mut(), &[P0, P1]);
    let state = runner.state();
    assert_eq!(state.players[1].life, 0);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::DiscardToHandSize {
                player: P0,
                count: 1,
                ..
            }
        ),
        "the discard is offered before the loss: {:?}",
        state.waiting_for
    );
    assert!(!state.players[1].is_eliminated);
    // Conceding still works at the prompt.
    let mut conceded = state.clone();
    apply(&mut conceded, P0, GameAction::Concede { player_id: P0 }).unwrap();
    assert!(matches!(conceded.waiting_for, WaitingFor::GameOver { .. }));
    let mut state = state.clone();
    let hand_now: Vec<_> = state.players[0].hand.iter().copied().collect();
    assert!(hand_now.iter().any(|id| hand.contains(id)));
    discard(&mut state, P0, &hand_now[..1]);
    assert!(
        matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
        "the game ends only after the discard: {:?}",
        state.waiting_for
    );
}

#[test]
fn old_save_with_the_competing_hand_size_card_phased_out_is_refused() {
    // Teferi's Protection phased Null Profusion out (CR 702.26d: it phases back in
    // with its old timestamp, which beats the emblem's 0). Fails on the previous
    // code: a phased-out permanent was not seen and the save was accepted.
    let (mut runner, _emblem) = profusion_then_sea_gate_with_tower(false, false);
    let profusion = *runner
        .state()
        .battlefield
        .iter()
        .find(|id| runner.state().objects[id].name == "Null Profusion")
        .expect("Null Profusion is on the battlefield");
    let mut events = Vec::new();
    engine::game::phasing::phase_out_object(
        runner.state_mut(),
        profusion,
        engine::game::game_object::PhaseOutCause::Directly,
        &mut events,
    );
    assert!(runner.state().objects[&profusion].is_phased_out());
    let Err(error) = decode(wire(runner.state())) else {
        panic!("the phased-out competing source must still make the old save ambiguous");
    };
    assert!(
        error.contains("relative hand-size order cannot be known"),
        "{error}"
    );
}

#[test]
fn old_team_prompt_whose_teammate_discard_cannot_be_recovered_is_refused() {
    // Thought Nibbler: "Your maximum hand size is reduced by two." The old build
    // saved only the representative's prompt, after until-end-of-turn effects had
    // ended; the teammate's discard computed on that later board (here P1 holds
    // seven cards under a Nibbler that the saved board has back) may never have
    // been owed. Fails on the previous code: the save restored and asked P1 to
    // discard two.
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    sc.at_phase(Phase::End);
    sc.add_creature_from_oracle(P1, "Thought Nibbler", 1, 1, NIBBLER);
    let hand = islands(&mut sc, P0, 8);
    islands(&mut sc, P1, 7);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &SEATS);
    choose_head(runner.state_mut(), P0, &[P0, P1], P0);
    check_discard(runner.state(), P0, &hand, 1);
    let Err(error) = decode(legacy_prepick(runner.state(), P0, &hand, 1)) else {
        panic!("an unrecoverable teammate discard must refuse the old team save");
    };
    assert!(
        error.contains("RESTORE_INCOMPATIBLE_CLEANUP_DISCARD: old save: a teammate's cleanup discard cannot be recovered"),
        "{error}"
    );
}

#[test]
fn simultaneous_entry_keeps_no_maximum_whichever_hand_size_card_the_engine_moves_first() {
    // Spellbook: "You have no maximum hand size." Open the Vaults: "Return all artifact
    // and enchantment cards from all graveyards to the battlefield under their owners'
    // control." CR 613.7m: the entry order of simultaneous permanents is the player's
    // choice, which the engine does not offer, so an invented order must not force a
    // discard to Null Profusion's two. Fails on the previous code when Null Profusion
    // is moved last.
    let db = crate::support::shared_card_db().unwrap();
    for profusion_first in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PostCombatMain);
        if profusion_first {
            sc.add_artifact_to_graveyard(P0, "Null Profusion")
                .as_enchantment()
                .from_oracle_text(PROFUSION);
            sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
        } else {
            sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
            sc.add_artifact_to_graveyard(P0, "Null Profusion")
                .as_enchantment()
                .from_oracle_text(PROFUSION);
        }
        let vaults = sc.add_real_card(P0, "Open the Vaults", Zone::Hand, db);
        for _ in 0..6 {
            sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
        }
        islands(&mut sc, P0, 4);
        sc.with_library_top(P0, &["Island"; 8]);
        sc.with_library_top(P1, &["Island"; 4]);
        let mut runner = full_control(sc.build());
        for _ in 0..6 {
            tap_plains(&mut runner);
        }
        runner.cast(vaults).resolve();
        let on_battlefield = |name: &str| {
            runner
                .state()
                .battlefield
                .iter()
                .any(|id| runner.state().objects[id].name == name)
        };
        assert!(on_battlefield("Spellbook") && on_battlefield("Null Profusion"));
        let mut state = runner.state().clone();
        let count = state.players[0].hand.len();
        assert!(count > 2);
        pass_cycle(&mut state, &[P0, P1]);
        pass_cycle(&mut state, &[P0, P1]);
        assert_eq!(state.players[0].hand.len(), count);
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    }
}

/// P1 casts Open the Vaults on their own turn, returning P0's Spellbook ("You have no maximum
/// hand size.") and Null Profusion ("Your maximum hand size is two.") from P0's graveyard in the
/// given order; P0 holds nine Islands.
fn vaults_returned_on_the_opponents_turn(profusion_first: bool) -> GameRunner {
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    if profusion_first {
        sc.add_real_card(P0, "Null Profusion", Zone::Graveyard, db);
        sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
    } else {
        sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
        sc.add_real_card(P0, "Null Profusion", Zone::Graveyard, db);
    }
    let vaults = sc.add_real_card(P1, "Open the Vaults", Zone::Hand, db);
    islands(&mut sc, P0, 9);
    sc.with_library_top(P0, &["Island"; 4]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P1,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::White, vaults, false, Vec::new()))
            .collect(),
    );
    let mut runner = full_control(sc.build());
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner.cast(vaults).resolve();
    runner
}

fn battlefield_id(state: &GameState, name: &str) -> ObjectId {
    *state
        .battlefield
        .iter()
        .find(|id| state.objects[*id].name == name)
        .unwrap_or_else(|| panic!("{name} is on the battlefield"))
}

/// Pass through the rest of P1's turn and all of P0's. Returns the size of the first
/// hand-size discard P0 is asked for, if any.
fn first_discard_through_the_owners_turn(mut state: GameState) -> Option<usize> {
    let start_turn = state.turn_number;
    for _ in 0..120 {
        if state.turn_number >= start_turn + 2 {
            return None;
        }
        if let WaitingFor::DiscardToHandSize { count, .. } = state.waiting_for {
            return Some(count);
        }
        let WaitingFor::Priority { player } = state.waiting_for else {
            panic!("unexpected stop: {:?}", state.waiting_for);
        };
        apply(&mut state, player, GameAction::PassPriority).unwrap();
    }
    panic!("P0's turn was not played through");
}

fn without_key(value: &mut Value, key: &str) {
    match value {
        Value::Object(map) => {
            map.remove(key);
            map.values_mut().for_each(|inner| without_key(inner, key));
        }
        Value::Array(items) => items.iter_mut().for_each(|inner| without_key(inner, key)),
        _ => {}
    }
}

#[test]
fn a_simultaneous_return_on_the_opponents_turn_keeps_the_hand_at_the_owners_cleanup() {
    // CR 613.7m: P0 would order the timestamps, which the engine does not offer, so the pair
    // keeps "no maximum" at P0's own next cleanup, whichever card the engine moved last. Fails
    // on the previous code, which read this turn's zone-change ledger, cleared at the turn
    // boundary, when Null Profusion was moved last.
    for profusion_first in [false, true] {
        let runner = vaults_returned_on_the_opponents_turn(profusion_first);
        let state = runner.state();
        battlefield_id(state, "Spellbook");
        battlefield_id(state, "Null Profusion");
        assert!(state.players[0].hand.len() > 2);
        assert_eq!(
            first_discard_through_the_owners_turn(state.clone()),
            None,
            "no discard with the full hand kept (Profusion first: {profusion_first})"
        );
    }
}

#[test]
fn a_saved_simultaneous_return_keeps_its_pairing_and_an_older_save_follows_timestamps() {
    // Across a save and load the pairing survives, so the hand is still kept at the owner's
    // next cleanup. A save written before the field existed carries no pairing: both cards
    // load with no group and the later timestamp wins (CR 613.7a + CR 613.11), the same answer
    // the engine gave before the field existed. Expected values here are the rule's, not read
    // back from the engine: a discard is owed exactly when Null Profusion is the later one.
    for profusion_first in [false, true] {
        let runner = vaults_returned_on_the_opponents_turn(profusion_first);
        let wired = wire(runner.state());
        let kept = decode(wired.clone()).unwrap();
        let (book, profusion) = (
            battlefield_id(&kept, "Spellbook"),
            battlefield_id(&kept, "Null Profusion"),
        );
        assert!(kept.objects[&book].entry_group.is_some());
        assert_eq!(
            kept.objects[&book].entry_group,
            kept.objects[&profusion].entry_group
        );
        assert_eq!(first_discard_through_the_owners_turn(kept), None);

        let mut old = wired;
        without_key(&mut old, "entry_group");
        let old = decode(old).unwrap();
        assert_eq!(old.objects[&book].entry_group, None);
        assert_eq!(old.objects[&profusion].entry_group, None);
        let profusion_is_later = old.objects[&profusion].timestamp > old.objects[&book].timestamp;
        assert_eq!(
            first_discard_through_the_owners_turn(old).is_some(),
            profusion_is_later,
            "older save, Profusion first: {profusion_first}"
        );
    }
}

#[test]
fn a_permanent_that_leaves_and_returns_alone_carries_no_stale_entry_group() {
    // CR 400.7: a permanent that re-enters is a new object. Both returned cards carry the
    // group of the mass return; once one leaves, its group is gone, and it does not come back
    // with it on a lone re-entry.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    let spellbook = sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
    let profusion = sc.add_real_card(P0, "Null Profusion", Zone::Graveyard, db);
    let vaults = sc.add_real_card(P0, "Open the Vaults", Zone::Hand, db);
    for _ in 0..6 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let mut runner = full_control(sc.build());
    for _ in 0..6 {
        tap_plains(&mut runner);
    }
    runner.cast(vaults).resolve();
    let group = runner.state().objects[&spellbook].entry_group;
    assert!(group.is_some());
    assert_eq!(runner.state().objects[&profusion].entry_group, group);
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), spellbook, Zone::Graveyard, &mut events);
    assert_eq!(runner.state().objects[&spellbook].entry_group, None);
    engine::game::zones::move_to_zone(
        runner.state_mut(),
        spellbook,
        Zone::Battlefield,
        &mut events,
    );
    assert_eq!(runner.state().objects[&spellbook].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&spellbook].entry_group, None);
    assert!(runner.state().objects[&profusion].entry_group.is_some());
}

#[test]
fn two_separate_returns_by_one_permanent_follow_their_own_timestamps() {
    // Tameshi, Reality Architect: "{X}{W}, Return a land you control to its owner's hand:
    // Return target artifact or enchantment card with mana value X or less from your
    // graveyard to the battlefield. Activate only as a sorcery." Two activations by one
    // source are two entries, so Null Profusion ("Your maximum hand size is two"), which
    // entered later than Spellbook ("You have no maximum hand size"), wins (CR 613.7a +
    // CR 613.11). Guards the pairing: it fails if the two activations are grouped as one entry
    // by source and turn (the code before 89201c58a2 did, and kept "no maximum").
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PostCombatMain);
    let spellbook = sc.add_real_card(P0, "Spellbook", Zone::Graveyard, db);
    let profusion = sc.add_real_card(P0, "Null Profusion", Zone::Graveyard, db);
    let tameshi = sc.add_real_card(P0, "Tameshi, Reality Architect", Zone::Battlefield, db);
    let plains: Vec<_> = (0..3)
        .map(|_| sc.add_real_card(P0, "Plains", Zone::Battlefield, db))
        .collect();
    islands(&mut sc, P0, 9);
    sc.with_library_top(P0, &["Island"; 4]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P0,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::White, tameshi, false, Vec::new()))
            .collect(),
    );
    let mut runner = full_control(sc.build());
    runner
        .activate(tameshi, 0)
        .x(0)
        .target_object(spellbook)
        .pay_with(&[plains[0]])
        .resolve();
    runner
        .activate(tameshi, 0)
        .x(6)
        .target_object(profusion)
        .pay_with(&[plains[1]])
        .resolve();
    let on_battlefield =
        |runner: &GameRunner, id: ObjectId| runner.state().battlefield.contains(&id);
    assert!(on_battlefield(&runner, spellbook) && on_battlefield(&runner, profusion));
    let mut state = runner.state().clone();
    let count = state.players[0].hand.len();
    assert!(count > 2);
    pass_cycle(&mut state, &[P0, P1]);
    pass_cycle(&mut state, &[P0, P1]);
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::DiscardToHandSize { player: P0, count: owed, .. } if owed == count - 2
        ),
        "the later setter's maximum of two applies: {:?}",
        state.waiting_for
    );
}

#[test]
fn a_draw_stays_a_draw_when_the_cleanup_discard_precedes_the_losses() {
    // Yurlok of Scorch Thrash: "A player losing unspent mana causes that player to lose that
    // much life. {1}, {T}: Each player adds {B}{R}{G}." Angel's Grace: "You can't lose the
    // game this turn and your opponents can't win the game this turn." Yurlok is activated in
    // the end step right after Angel's Grace, so the unspent mana empties on the way into
    // cleanup and both players (at 2 life) are at -1 at the first discard prompt while Angel's
    // Grace still applies. CR 514.1 + CR 514.2 + CR 514.3a: P0 discards first, the "this turn"
    // effect ends, and only then are the losses checked, so both players lose together and
    // CR 104.4a makes it a draw. Fails on the previous code, which removed the choosing P0 at
    // the prompt, while P1 was still protected, and let P1 win.
    let db = crate::support::shared_card_db().unwrap();
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    sc.with_life(P0, 2);
    sc.with_life(P1, 2);
    let grace = sc.add_real_card(P1, "Angel's Grace", Zone::Hand, db);
    for _ in 0..2 {
        sc.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let yurlok = sc.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    islands(&mut sc, P0, 8);
    sc.with_library_top(P0, &["Island"; 4]);
    sc.with_library_top(P1, &["Island"; 4]);
    sc.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::White, grace, false, Vec::new())],
    );
    let mut runner = full_control(sc.build());
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(grace).resolve();
    assert_eq!(runner.state().phase, Phase::End);
    tap_plains(&mut runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: yurlok,
            ability_index: 0,
            payment_mode: Default::default(),
        })
        .unwrap();
    pass_cycle(runner.state_mut(), &[P0, P1]);
    let state = runner.state();
    assert_eq!(state.phase, Phase::Cleanup);
    assert_eq!((state.players[0].life, state.players[1].life), (-1, -1));
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::DiscardToHandSize {
                player: P0,
                count: 1,
                ..
            }
        ),
        "the discard is offered before any loss: {:?}",
        state.waiting_for
    );
    assert!(!state.players[0].is_eliminated && !state.players[1].is_eliminated);
    // Angel's Grace still applies at the prompt: a state-based check on a copy removes the
    // unprotected P0 and spares the protected P1.
    let mut probe = state.clone();
    engine::game::sba::check_state_based_actions(&mut probe, &mut Vec::new());
    assert!(probe.players[0].is_eliminated && !probe.players[1].is_eliminated);
    // Conceding still works at the prompt.
    let mut conceded = state.clone();
    apply(&mut conceded, P0, GameAction::Concede { player_id: P0 }).unwrap();
    assert!(matches!(conceded.waiting_for, WaitingFor::GameOver { .. }));
    let mut state = state.clone();
    let hand_now: Vec<_> = state.players[0].hand.iter().copied().collect();
    discard(&mut state, P0, &hand_now[..1]);
    assert!(
        matches!(state.waiting_for, WaitingFor::GameOver { winner: None }),
        "both players lose together: {:?}",
        state.waiting_for
    );
}

#[test]
fn legacy_cleanup_prompt_restores_from_v19_through_v21() {
    // Resolution wire v20 is the report-debt format of the terminal-outcome work and
    // v21 records the first unobserved entry. Both predate the cleanup cohort; v22
    // carries it. A v19, v20 or v21 prompt restores through the explicit cleanup
    // migration, while a prompt without the cohort carrier is refused at the
    // current version.
    assert_eq!(LEGACY_CLEANUP_RESOLUTION_STATE_WIRE_VERSION, 21);
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::End);
    sc.add_creature_from_oracle(P0, "Thought Nibbler", 1, 1, NIBBLER);
    sc.add_enchantment_from_oracle(P0, "Null Profusion", PROFUSION);
    let hand = islands(&mut sc, P0, 8);
    let mut runner = full_control(sc.build());
    pass_cycle(runner.state_mut(), &[P0, P1]);
    check_discard(runner.state(), P0, &hand, 6);
    for version in [19, 20, 21] {
        let mut old = legacy_prepick(runner.state(), P0, &hand, 8);
        old["state"]["resolution_state_version"] = version.into();
        let state = decode(old).unwrap_or_else(|error| panic!("v{version} restores: {error}"));
        assert_eq!(
            state
                .pending_cleanup_discards
                .as_ref()
                .unwrap()
                .legacy_offered,
            Some((P0, 8))
        );
    }
    let mut current = legacy_prepick(runner.state(), P0, &hand, 8);
    current["state"]["resolution_state_version"] =
        engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION.into();
    assert_eq!(
        current["state"]["resolution_state_version"],
        engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION
    );
    assert!(
        decode(current).is_err(),
        "a current-version prompt without the cleanup cohort carrier is refused"
    );
}

#[test]
fn revealed_self_replacement_source_does_not_disclose_a_cleanup_pick() {
    use engine::game::visibility::filter_state_for_viewer;
    let mut sc = GameScenario::new();
    let madness = sc
        .add_spell_to_hand_from_oracle(P0, "Abandon Reason", true, MADNESS)
        .from_oracle_text_with_keywords(&["Madness"], MADNESS)
        .id();
    // Reuse the existing optional no-op fixture to make the printed madness
    // replacement compete at the outer Discard boundary. A lowered hand move
    // does not currently consult a Progenitus-class source in hand.
    let (mut runner, hand) = synthetic_optional_discard_runner(sc, 8);
    runner.state_mut().public_revealed_cards.insert(madness);
    pass_cycle(runner.state_mut(), &[P0, P1]);
    discard(runner.state_mut(), P0, &[madness, hand[0]]);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder {
            player: P0,
            objects: vec![madness, hand[0]],
        }
    );
    discard(runner.state_mut(), P0, &[madness]);
    let owner_view = filter_state_for_viewer(runner.state(), P0);
    let WaitingFor::ReplacementChoice { candidates, .. } = &owner_view.waiting_for else {
        panic!("selected madness card has competing discard replacements");
    };
    let private_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == madness)
        .expect("the self-replacement is one of the offered sources");
    let public_index = candidates
        .iter()
        .position(|candidate| candidate.source_name == "Synthetic optional discard consultation")
        .expect("the existing public fixture supplies the competing replacement");
    let opponent_view = filter_state_for_viewer(runner.state(), P1);
    assert_eq!(opponent_view.objects[&madness].name, "Abandon Reason");
    let WaitingFor::ReplacementChoice {
        candidates,
        remember_identity,
        ..
    } = &opponent_view.waiting_for
    else {
        panic!("opponent sees the redacted replacement prompt");
    };
    // F1 sibling: fails on old code because the previously revealed source id
    // names the selected card. Its description must not identify it either.
    assert_eq!(candidates[private_index].source_id, ObjectId(0));
    assert_ne!(candidates[private_index].source_name, "Abandon Reason");
    assert!(!candidates[private_index]
        .description
        .contains("Abandon Reason"));
    assert_eq!(
        candidates[public_index].source_name,
        "Synthetic optional discard consultation"
    );
    assert!(remember_identity.is_none());
    assert!(opponent_view.pending_replacement.is_none());
    apply(
        runner.state_mut(),
        P0,
        GameAction::ChooseReplacement {
            index: private_index,
        },
    )
    .unwrap();
    finish_replacements(runner.state_mut());
    assert_eq!(runner.state().objects[&madness].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&hand[0]].zone, Zone::Graveyard);
    assert_eq!(runner.state().players[0].hand.len(), 7);
    assert!(runner.state().pending_cleanup_discards.is_none());
    // The printed madness trigger, not an unretired replacement, owns the next
    // cleanup priority window. Do not silently drive or decline its cast offer.
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| entry.source_id == madness));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

#[test]
fn end_step_destination_predicts_mandatory_discard_not_uneventful_cleanup() {
    use engine::game::derived_views::{derive_views, PassDestination};

    let db = crate::support::shared_card_db().unwrap();
    for tower in [false, true] {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::End);
        let hand: Vec<_> = (0..9)
            .map(|_| sc.add_real_card(P0, "Island", Zone::Hand, db))
            .collect();
        if tower {
            sc.add_land_from_oracle(P0, "Reliquary Tower", TOWER);
        }
        let mut runner = full_control(sc.build());
        let destination = derive_views(runner.state(), Some(P0)).pass_destination;
        // CR 514.1 + CR 514.3a: a mandatory discard makes cleanup a visible step; with no
        // maximum hand size nothing happens there and the pass leads to the next turn.
        assert_eq!(
            destination,
            Some(if tower {
                PassDestination::NextTurn
            } else {
                PassDestination::Step(Phase::Cleanup)
            })
        );
        for seat in [P0, P1] {
            apply(runner.state_mut(), seat, GameAction::PassPriority).unwrap();
        }
        if !tower {
            check_discard(runner.state(), P0, &hand, 2);
            runner
                .act(GameAction::SelectCards {
                    cards: hand[7..].to_vec(),
                })
                .unwrap();
        }
        assert_eq!(
            runner.state().players[0].hand.len(),
            if tower { 9 } else { 7 }
        );
        assert_eq!(runner.state().active_player, P1);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
    }
}

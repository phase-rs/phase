//! Issue #11393: completed events can trigger even if the spell pauses again.

// The declined-first-tap and Sleep controls also pass without branch-answer retention.

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TapStateChange};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const REWRITE_HISTORY: &str = "Whenever one or more creatures you control become tapped, draw a card, then discard a card and put a plan counter on this enchantment.\nWhen the fourth plan counter is put on this enchantment, sacrifice it. When you do, return up to two target instant and/or sorcery cards from your graveyard to your hand.";

fn board(mana: &[ManaType]) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Plains", "Swamp", "Mountain"]);
    scenario.with_mana_pool(
        P0,
        mana.iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner
        .act(action)
        .expect("the prescribed action succeeds")
        .events
}

fn pass_to_resolve(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert!(!runner.state().stack.is_empty());
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    let _ = act(runner, GameAction::PassPriority);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    act(runner, GameAction::PassPriority)
}

fn tapped_objects<'a>(events: impl IntoIterator<Item = &'a GameEvent>) -> Vec<ObjectId> {
    let mut ids: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            GameEvent::PermanentTapped { object_id, .. } => Some(*object_id),
            _ => None,
        })
        .collect();
    ids.sort_unstable();
    ids
}

fn deferred_taps(runner: &GameRunner, source: ObjectId) -> Vec<ObjectId> {
    tapped_objects(
        runner
            .state()
            .deferred_triggers
            .iter()
            .filter(|context| context.pending.source_id == source)
            .map(|context| context.pending.trigger_event.as_ref().expect("causing tap")),
    )
}

fn assert_observer_waits(runner: &GameRunner, source: ObjectId) {
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id != source));
}

fn counters(runner: &GameRunner, source: ObjectId, kind: &str) -> u32 {
    runner.state().objects[&source]
        .counters(Reader::Outside)
        .get(&CounterType::Generic(kind.into()))
        .copied()
        .unwrap_or_default()
}

fn answer_optional(runner: &mut GameRunner, spell: ObjectId, accept: bool) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == spell
        ),
        "expected a Hidden Strings optional prompt, got {:?}",
        runner.state().waiting_for
    );
    let events = act(runner, GameAction::DecideOptionalEffect { accept });
    assert!(tapped_objects(&events).is_empty());
}

fn choose_tap(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let WaitingFor::ChooseOneOfBranch {
        player: P0,
        source_id,
        branches,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the tap-or-untap choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, spell);
    assert_eq!(branches.len(), 2);
    let tap = branches
        .iter()
        .position(|branch| {
            matches!(
                branch.effect.as_ref(),
                Effect::SetTapState {
                    state: TapStateChange::Tap,
                    ..
                }
            )
        })
        .expect("one of the offered branches taps its target");
    let events = act(runner, GameAction::ChooseBranch { index: tap });
    assert_eq!(tapped_objects(&events), [target]);
    assert!(runner.state().objects[&target].tapped);
}

fn order_observer_triggers(runner: &mut GameRunner, observer: ObjectId) {
    if let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for {
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), 2);
        assert!(triggers.iter().all(|trigger| trigger.source_id == observer));
        let _ = act(runner, GameAction::OrderTriggers { order: vec![0, 1] });
    }
}

fn resolve_rewrite_history(
    runner: &mut GameRunner,
    history: ObjectId,
    discards: &[ObjectId],
) -> Vec<String> {
    let mut draws = Vec::new();
    for &discard in discards {
        if runner.state().stack.is_empty() {
            break;
        }
        let events = pass_to_resolve(runner);
        let drawn: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardDrawn {
                    player_id: P0,
                    object_id,
                    ..
                } => Some(*object_id),
                _ => None,
            })
            .collect();
        let [drawn] = drawn.as_slice() else {
            panic!("the trigger must draw one card before asking for a discard");
        };
        draws.push(runner.state().objects[drawn].name.clone());
        let WaitingFor::DiscardChoice {
            player: P0,
            count: 1,
            cards,
            source_id,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Rewrite History's discard, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*source_id, history);
        assert!(cards.contains(&discard));
        let events = act(
            runner,
            GameAction::SelectCards {
                cards: vec![discard],
            },
        );
        let discarded: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::Discarded {
                    player_id: P0,
                    object_id,
                    ..
                } => Some(*object_id),
                _ => None,
            })
            .collect();
        assert_eq!(discarded, [discard]);
        assert_eq!(runner.state().objects[&discard].zone, Zone::Graveyard);
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(runner.state().stack.is_empty());
    draws
}

fn play_hidden_strings(accept_first: bool) {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = board(&[ManaType::Blue, ManaType::Colorless]);
    let history = scenario
        .add_enchantment_from_oracle(P0, "Rewrite History", REWRITE_HISTORY)
        .id();
    let first = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let second = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let discard_first = scenario.add_land_to_hand(P0, "Forest").id();
    let discard_second = scenario.add_land_to_hand(P0, "Island").id();
    let spell = scenario.add_real_card(P0, "Hidden Strings", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[first, second]).commit();
    let _ = pass_to_resolve(&mut runner);

    answer_optional(&mut runner, spell, accept_first);
    if accept_first {
        choose_tap(&mut runner, spell, first);
    }
    let after_first = deferred_taps(&runner, history);
    assert_observer_waits(&runner, history);

    answer_optional(&mut runner, spell, true);
    choose_tap(&mut runner, spell, second);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CipherEncodeChoice { player: P0, card_id, .. } if card_id == spell
        ),
        "the final branch pauses at Cipher"
    );
    let after_second = deferred_taps(&runner, history);
    assert_observer_waits(&runner, history);
    assert_eq!(runner.state().objects[&first].tapped, accept_first);

    let _ = act(&mut runner, GameAction::CipherEncode { creature: None });
    order_observer_triggers(&mut runner, history);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    assert!(runner.state().resolution_stack.is_empty());
    let mut stacked: Vec<_> = runner
        .state()
        .stack
        .iter()
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id,
                trigger_event: Some(GameEvent::PermanentTapped { object_id, .. }),
                ..
            } if *source_id == history => *object_id,
            other => panic!("expected Rewrite History with its causing tap, got {other:?}"),
        })
        .collect();
    stacked.sort_unstable();

    let discard_ids = [discard_first, discard_second];
    let expected_first = if accept_first { vec![first] } else { vec![] };
    let expected_taps = if accept_first {
        vec![first, second]
    } else {
        vec![second]
    };
    let draws = resolve_rewrite_history(&mut runner, history, &discard_ids[..expected_taps.len()]);
    let expected_draws: Vec<_> = ["Plains", "Swamp"]
        .into_iter()
        .take(expected_taps.len())
        .map(String::from)
        .collect();
    assert_eq!(
        (
            after_first,
            after_second,
            &stacked,
            draws,
            counters(&runner, history, "plan")
        ),
        (
            expected_first,
            expected_taps.clone(),
            &expected_taps,
            expected_draws,
            expected_taps.len() as u32
        ),
        "deferred causes after both answers, stack causes, draws and plan counters"
    );
}

/// CR 603.2c + CR 608.2c: each accepted tap instruction creates its own occurrence.
#[test]
fn hidden_strings_two_taps_two_rewrite_history_triggers() {
    play_hidden_strings(true);
}

/// CR 608.2c: declining the first independent instruction leaves the second available.
#[test]
fn hidden_strings_declined_first_tap_only_triggers_for_the_second() {
    play_hidden_strings(false);
}

/// CR 603.2c + CR 701.26a: one mass tap gives one trigger and omits already tapped objects.
#[test]
fn sleep_two_simultaneous_taps_one_rewrite_history_trigger() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = board(&[
        ManaType::Blue,
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);
    let history = scenario
        .add_enchantment_from_oracle(P0, "Rewrite History", REWRITE_HISTORY)
        .id();
    let first = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let second = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let already_tapped = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let discard = scenario.add_land_to_hand(P0, "Forest").id();
    let spell = scenario.add_real_card(P0, "Sleep", Zone::Hand, db);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&already_tapped)
        .unwrap()
        .tapped = true;

    runner.cast(spell).target_player(P0).commit();
    let events = pass_to_resolve(&mut runner);
    let taps = tapped_objects(&events);
    assert_eq!(taps, [first, second]);
    assert!([first, second, already_tapped]
        .into_iter()
        .all(|id| runner.state().objects[&id].tapped));
    assert_eq!(runner.state().stack.len(), 1);
    let trigger = runner.state().stack.back().expect("one trigger");
    assert_eq!(trigger.source_id, history);
    let causes = &runner.state().stack_trigger_event_batches[&trigger.id];
    assert_eq!(tapped_objects(causes), taps);
    assert_eq!(
        resolve_rewrite_history(&mut runner, history, &[discard]),
        ["Plains"]
    );
    assert_eq!(counters(&runner, history, "plan"), 1);
}

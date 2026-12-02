//! CR 732.2a: the Niv-Mizzet turn-44, Magda turn-21, Sprout Swarm turn-20 and Altar of the Brood
//! mill boards, restored from their dumps, mint a loop shortcut at a P0 priority frame through
//! `apply()`, and the take delivers it.
//!
//! The Niv and Magda fixtures are `scripts/migrate-dump-fixture.sh` output from
//! `NivComboCuriosity.zip` and `Magdacombo.zip` (`--effect-kind DealDamage --deck-size
//! Exactly:100`, Magda also with `--additional-phase` set to the Seize the Day value
//! [`seize_the_day_phase`] parses); regenerating either means re-running that script, which gzips
//! its output. The Sprout Swarm and mill fixtures are current authoritative game-state exports
//! wrapped and gzipped as `jq -c '{gameState: .}' <export> | gzip -9 -n`.

use std::path::{Path, PathBuf};

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::analysis::repetition_delta::repetition_state_diff;
use engine::analysis::resource::ResourceAxis;
use engine::game::engine::apply;
use engine::game::perf_counters::play_trace_counters;
use engine::game::scenario::GameRunner;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::JournalRetention;
use engine::types::zones::Zone;

use crate::committed_dump_walk::restore_committed;
use crate::fantastic_four_bounded_loop::MAX_SHORTCUT_CYCLES_MIRROR;
use crate::loop_shortcut_drain_boards::{committed_document, drive_one_beat};

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Beats either board is driven before its offer must have appeared.
const BEAT_BUDGET: u32 = 80;

const SEIZE_THE_DAY: &str = "Untap target creature. After this main phase, there is an additional combat phase followed by an additional main phase.\nFlashback {2}{R} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

fn niv() -> GameState {
    restore_committed(&fixture("niv_parun_curiosity_turn44_4p.json.gz")).expect("restore Niv")
}

fn magda() -> GameState {
    restore_committed(&fixture("magda_treasure_turn21_4p.json.gz")).expect("restore Magda")
}

fn name_of(state: &GameState, id: ObjectId) -> &str {
    state
        .objects
        .get(&id)
        .map_or("", |object| object.name.as_str())
}

/// Drives `state` with `beat` until a loop shortcut is offered, the game ends, or the budget
/// runs out; whether it was offered.
fn drive_to_offer(state: &mut GameState, mut beat: impl FnMut(&mut GameState)) -> bool {
    for _ in 0..BEAT_BUDGET {
        match state.waiting_for {
            WaitingFor::LoopShortcut { .. } => return true,
            WaitingFor::GameOver { .. } => return false,
            _ => beat(state),
        }
    }
    matches!(state.waiting_for, WaitingFor::LoopShortcut { .. })
}

/// Niv's drive: every damage aimed at P1, latched before the first prompt.
fn niv_offer(state: &mut GameState) -> bool {
    let mut aimed_at = Some(P1);
    drive_to_offer(state, |state| drive_one_beat(state, &mut aimed_at))
}

/// Magda's drive: at P0's empty-stack priority P0 activates Clock of Omens, tapping Battered
/// Golem and Universal Automaton to untap Universal Automaton; every other priority passes.
fn magda_beat(state: &mut GameState) {
    let who = state.waiting_for.acting_player().expect("an acting player");
    let actions = engine::ai_support::legal_actions_for_viewer(state, who).0;
    let chosen = if let WaitingFor::Priority { player } = state.waiting_for {
        let clock = (player == P0 && state.stack.is_empty())
            .then(|| {
                actions.iter().find(|action| {
                    matches!(action, GameAction::ActivateAbility { source_id, .. }
                        if name_of(state, *source_id) == "Clock of Omens")
                })
            })
            .flatten();
        clock.or_else(|| {
            actions
                .iter()
                .find(|action| matches!(action, GameAction::PassPriority))
        })
    } else {
        actions
            .iter()
            .find(|action| {
                matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Player(seat)) } if *seat == P1)
            })
            .or_else(|| {
                actions.iter().find(|action| {
                    matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                        if name_of(state, *id) == "Universal Automaton")
                })
            })
            .or_else(|| {
                actions.iter().find(|action| match action {
                    GameAction::SelectCards { cards } => {
                        let mut names: Vec<&str> =
                            cards.iter().map(|id| name_of(state, *id)).collect();
                        names.sort_unstable();
                        names == ["Battered Golem", "Universal Automaton"]
                    }
                    _ => false,
                })
            })
            .or_else(|| {
                actions
                    .iter()
                    .find(|action| matches!(action, GameAction::DecideOptionalEffect { accept: true }))
            })
            .or_else(|| actions.first())
    }
    .cloned()
    .unwrap_or_else(|| panic!("no action at {:?}", state.waiting_for));
    let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
    apply(state, actor, chosen).expect("the beat applies");
}

/// CR 732.2a + CR 732.2b: the proposer declares `count` and every other player accepts.
fn take(state: &mut GameState, proposer: PlayerId, count: u32) {
    apply(
        state,
        proposer,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .expect("the declaration is accepted");
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for {
        apply(
            state,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("the response is accepted");
    }
}

fn treasures(state: &GameState, controller: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| object.name == "Treasure" && object.controller == controller)
        })
        .count()
}

/// CR 732.2a + CR 104.2a: Niv-Mizzet, Parun and the Firemind each ping on every draw, so P0 is
/// offered the loop at the count that takes every opponent's life, and wins.
#[test]
fn niv_board_offers_p0_the_derived_count_and_the_take_wins() {
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let WaitingFor::LoopShortcut {
        proposer,
        predicted_winner,
        schema,
        ..
    } = &state.waiting_for
    else {
        unreachable!()
    };
    assert_eq!(*proposer, P0);
    assert_eq!(schema.iteration_count, IterationCount::Fixed(40));
    assert_eq!(*predicted_winner, Some(P0));

    take(&mut state, P0, 40);
    assert!(
        matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
        "{:?}",
        state.waiting_for
    );
}

/// CR 732.2a + CR 604.2: a static that reads history ("This spell costs {2} less to cast as long
/// as you've drawn two or more cards this turn.") is read whether or not anything activates it,
/// so the board with Gwaihir the Windlord in P0's hand is refused.
#[test]
fn niv_board_with_a_history_reading_static_is_refused() {
    let mut reach = niv();
    assert!(
        niv_offer(&mut reach),
        "reach guard: the unplanted board offers"
    );

    let mut state = niv();
    let db = crate::support::shared_card_db().expect("card db");
    let face = db
        .get_face_by_name("Gwaihir the Windlord")
        .expect("Gwaihir the Windlord");
    let id = engine::game::deck_loading::create_object_from_card_face(&mut state, face, P0);
    engine::game::zones::remove_from_zone(&mut state, id, Zone::Library, P0);
    engine::game::zones::add_to_zone(&mut state, id, Zone::Hand, P0);
    state.objects.get_mut(&id).expect("planted").zone = Zone::Hand;
    assert!(!niv_offer(&mut state), "offered: {:?}", state.waiting_for);
}

/// CR 732.2a: Magda's loop grows Treasures and loyalty with nothing falling, so it is offered
/// unbounded; the proposer's declared count is the number of repetitions taken, each making
/// four Treasures (two Magda triggers, each doubled by Xorn).
#[test]
fn magda_board_offers_the_unbounded_loop_and_takes_the_declared_count() {
    let mut state = magda();
    assert!(
        drive_to_offer(&mut state, magda_beat),
        "no offer at {:?}",
        state.waiting_for
    );
    let WaitingFor::LoopShortcut {
        proposer,
        predicted_winner,
        schema,
        ..
    } = &state.waiting_for
    else {
        unreachable!()
    };
    assert_eq!(*proposer, P0);
    assert_eq!(state.phase, Phase::PostCombatMain);
    assert!(state.stack.is_empty());
    assert_eq!(
        schema.iteration_count,
        IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR)
    );
    assert!(!schema.is_bounded());
    assert_eq!(*predicted_winner, None);

    let offer = state.clone();
    let before = treasures(&state, P0);
    let counted = engine::game::perf_counters::period_batch_counters();
    let (taken, _, record) = recorded_take(&offer, MAX_SHORTCUT_CYCLES_MIRROR);
    let large = engine::game::perf_counters::period_batch_counters().since(counted);
    assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(taken.phase, Phase::PostCombatMain);
    assert_eq!(
        treasures(&taken, P0),
        before + 4 * MAX_SHORTCUT_CYCLES_MIRROR as usize
    );
    assert!(
        record.cycles.len() < MAX_SHORTCUT_CYCLES_MIRROR as usize && record.applied > 0,
        "the take applies its certified stretch: {} performed, {} applied",
        record.cycles.len(),
        record.applied
    );

    let counted = engine::game::perf_counters::period_batch_counters();
    let (batched, batched_events, _) = recorded_take(&offer, 6);
    let small = engine::game::perf_counters::period_batch_counters().since(counted);
    // CR 613.1: an applied stretch whose delta settles at its end settles no more at 1000
    // repetitions than at 6.
    assert!(large.recorded > 0);
    assert_eq!(large.settled, small.settled);
    let (performed, performed_events, _) = {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        recorded_take(&offer, 6)
    };
    assert_eq!(treasures(&performed, P0), before + 24);
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
    assert_eq!(batched_events, performed_events);
}

/// CR 732.2a + CR 732.2b: from `offer`, the proposer declares `count` and every other player
/// accepts; the board, every event the declaration and the answers emitted, and the take's record.
fn recorded_take(
    offer: &GameState,
    count: u32,
) -> (
    GameState,
    Vec<GameEvent>,
    engine::game::perf_counters::TakeCostRecord,
) {
    let mut state = offer.clone();
    let mut events = apply(
        &mut state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .expect("the declaration is accepted")
    .events;
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for {
        events.extend(
            apply(
                &mut state,
                player,
                GameAction::RespondToShortcut {
                    response: ShortcutResponse::Accept,
                },
            )
            .expect("the response is accepted")
            .events,
        );
    }
    let record = engine::game::perf_counters::take_cost_records()
        .pop()
        .expect("the take is recorded");
    assert_eq!(record.count, count, "the record is this take's");
    (state, events, record)
}

/// CR 732.1b + CR 732.2c: Niv's take of the offered 40 applies its certified stretches and reaches
/// the board, the record and the winner its repetitions performed one by one reach; each
/// opponent's departure is in a performed repetition, which records it.
#[test]
fn niv_take_batched_reaches_the_performed_take() {
    let mut offer = niv();
    assert!(niv_offer(&mut offer), "no offer at {:?}", offer.waiting_for);
    let (batched, batched_events, batched_take) = recorded_take(&offer, 40);
    let (performed, performed_events, performed_take) = {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        recorded_take(&offer, 40)
    };
    for state in [&batched, &performed] {
        assert!(
            matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
            "{:?}",
            state.waiting_for
        );
    }
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
    assert_eq!(batched_events, performed_events);
    assert!(batched_take.applied > 0, "{batched_take:?}");
    // CR 732.1b: an applied stretch's commands are retired as its performed repetitions' are.
    let start = offer.resolved_rules_journal.entries().len();
    for (label, state) in [("batched", &batched), ("performed", &performed)] {
        let journal = &state.resolved_rules_journal;
        assert!(
            journal.next_command_ordinal().0 as usize - journal.entries().len()
                > offer.resolved_rules_journal.next_command_ordinal().0 as usize - start,
            "reach: the {label} take retired action-scoped entries"
        );
        assert!(
            journal
                .entries()
                .skip(start)
                .iter()
                .all(|entry| entry.retention() == JournalRetention::Turn),
            "the {label} take keeps no action-scoped entry"
        );
    }
    assert_eq!(
        (performed_take.applied, performed_take.cycles.len()),
        (0, 40)
    );
    let frames = repetition_frames(&captured_take(&mut offer.clone(), 40));
    assert!(
        engine::analysis::repetition_delta::slice_between(&frames[0], &frames[1])
            .expect("one turn")
            .entries
            .iter()
            .any(|entry| matches!(&entry.command,
            Some(engine::types::resolved_commands::ResolvedRulesCommand::PromptTransition(command))
                if matches!(&command.transition,
                    engine::types::resolved_commands::ResolvedPromptTransition::Prompt {
                        resulting: WaitingFor::TriggerTargetSelection { .. },
                        ..
                    }))),
        "reach: a repetition journals its trigger target prompt"
    );
    let certified = frames
        .windows(3)
        .filter(|window| {
            engine::analysis::repetition_delta::probe_certification_for_tests(
                [&window[0], &window[1], &window[2]],
                identity,
                P0,
                |_| {},
            )
            .is_some_and(|probe| probe.certified)
        })
        .count();
    assert_eq!((frames.len(), certified), (41, 32));
    let mut lost: Vec<PlayerId> = batched_events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect();
    lost.sort_unstable();
    assert_eq!(lost, [P1, PlayerId(2), PlayerId(3)]);
}

/// Declares `template` (the published declaration's pins replaced by `schedule`, when given) at
/// `count` from `offer`; whether the offer accepted it, the performances' batch counts, and the
/// board.
fn declared(
    offer: &GameState,
    template: &engine::analysis::decision_template::DecisionTemplate,
    schedule: Option<&engine::analysis::decision_template::TargetSchedule>,
    count: u32,
) -> (
    bool,
    engine::game::perf_counters::PeriodBatchCounters,
    GameState,
) {
    use engine::analysis::decision_template::{PinnedDecision, ReplayMode, TargetPin};
    let mut template = template.clone();
    if let Some(schedule) = schedule {
        for decision in &mut template.decisions {
            if let PinnedDecision::Targets { targets, .. } = decision {
                *targets = vec![TargetPin::Scheduled(schedule.clone())];
            }
        }
    }
    template.replay = ReplayMode::Scheduled {
        count: IterationCount::Fixed(count),
    };
    let mut state = offer.clone();
    let before = engine::game::perf_counters::period_batch_counters();
    apply(
        &mut state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: Some(template),
        },
    )
    .expect("the declaration is dispatched");
    let batch = engine::game::perf_counters::period_batch_counters().since(before);
    (
        matches!(state.waiting_for, WaitingFor::RespondToShortcut { .. }),
        batch,
        state,
    )
}

/// What a declaration reaches from the offer: the largest count the offer accepts, whether the
/// next is refused, the seats that leave when that count is taken, in order, and the closed-form
/// repetitions its accepted declaration applied.
#[derive(Debug, PartialEq, Eq)]
struct DeclaredReach {
    largest: u32,
    next_refused: bool,
    departures: Vec<PlayerId>,
    applied: u64,
}

fn declared_reach(
    offer: &GameState,
    template: &engine::analysis::decision_template::DecisionTemplate,
    schedule: Option<&engine::analysis::decision_template::TargetSchedule>,
) -> DeclaredReach {
    let accepted = |count| declared(offer, template, schedule, count).0;
    let (mut low, mut high) = (0u32, 40u32);
    assert!(accepted(1), "reach: one repetition is declarable");
    while low < high {
        let mid = (low + high).div_ceil(2);
        if accepted(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let (_, batch, mut state) = declared(offer, template, schedule, low);
    let mut departures = Vec::new();
    while let WaitingFor::RespondToShortcut { player, .. } = state.waiting_for {
        let result = apply(
            &mut state,
            player,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("the response is accepted");
        departures.extend(result.events.iter().filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, .. } => Some(*player_id),
            _ => None,
        }));
    }
    DeclaredReach {
        largest: low,
        next_refused: !accepted(low + 1),
        departures,
        applied: batch.applied,
    }
}

/// CR 732.2a + CR 800.4a: a declared performance from Niv's offer reaches, on the published pins,
/// on every ping pinned at P2, and on pings pinned at P2 for six repetitions and at P3 after, what
/// its repetitions performed one by one reach, and applies its certified stretches (the published
/// declaration's while the offer is made); each pin
/// change is a boundary no stretch crosses. A round-robin pin changes at every repetition, so
/// every repetition is performed.
#[test]
fn a_declared_performance_reaches_what_its_repetitions_reach() {
    use engine::analysis::decision_template::{AnnouncementSubject, Ranking, TargetSchedule};
    // The published declaration is performed while the offer is made.
    let offered = |state: &mut GameState| {
        let before = engine::game::perf_counters::period_batch_counters();
        assert!(niv_offer(state), "no offer at {:?}", state.waiting_for);
        engine::game::perf_counters::period_batch_counters().since(before)
    };
    let mut offer = niv();
    let offer_batch = offered(&mut offer);
    let mut performed_offer = niv();
    let performed_offer_batch = {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        offered(&mut performed_offer)
    };
    assert!(offer_batch.applied > 0, "{offer_batch:?}");
    assert_eq!(performed_offer_batch.applied, 0);
    assert_eq!(offer.waiting_for, performed_offer.waiting_for);
    let WaitingFor::LoopShortcut {
        schema,
        declaration,
        ..
    } = &offer.waiting_for
    else {
        unreachable!()
    };
    let published = schema
        .suggestion(declaration.as_ref())
        .cloned()
        .expect("a published declaration");
    let seat = |seat: PlayerId| Ranking::one(AnnouncementSubject::Seat(seat));
    let p2 = TargetSchedule::Constant(seat(PlayerId(2)));
    let piecewise = TargetSchedule::Piecewise(vec![(0, seat(PlayerId(2))), (6, seat(PlayerId(3)))]);
    for (label, schedule) in [
        ("published", None),
        ("P2", Some(&p2)),
        ("piecewise", Some(&piecewise)),
    ] {
        let batched = declared_reach(&offer, &published, schedule);
        let performed = {
            let _every = engine::game::period_batch::PerformEveryRepetition::enter();
            declared_reach(&offer, &published, schedule)
        };
        if schedule.is_some() {
            assert!(batched.applied > 0, "[{label}] {batched:?}");
        }
        assert_eq!(performed.applied, 0, "[{label}]");
        assert!(batched.next_refused, "[{label}] {batched:?}");
        assert_eq!(
            DeclaredReach {
                applied: 0,
                ..batched
            },
            performed,
            "[{label}]"
        );
        let first = match label {
            "P2" => Some(PlayerId(2)),
            "piecewise" => Some(PlayerId(3)),
            _ => None,
        };
        if let Some(first) = first {
            assert_eq!(performed.departures.first(), Some(&first), "[{label}]");
        }
    }

    let round_robin = TargetSchedule::RoundRobin(vec![seat(PlayerId(2)), seat(PlayerId(3))]);
    let (_, batch, _) = declared(&offer, &published, Some(&round_robin), 10);
    assert!(batch.performed > 3, "reach: {batch:?}");
    assert_eq!(batch.applied, 0, "{batch:?}");
}

/// The `AdditionalPhase` Seize the Day parses to.
fn seize_the_day_phase() -> serde_json::Value {
    let parsed = engine::parser::oracle::parse_oracle_text(
        SEIZE_THE_DAY,
        "Seize the Day",
        &["Flashback".to_owned()],
        &["Sorcery".to_owned()],
        &[],
    );
    let mut sites = Vec::new();
    additional_phases(
        &serde_json::to_value(&parsed.abilities).expect("serialize"),
        &mut sites,
    );
    assert_eq!(sites.len(), 1, "{sites:?}");
    sites.remove(0)
}

fn additional_phases(value: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
    match value {
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(serde_json::Value::as_str) == Some("AdditionalPhase") {
                out.push(value.clone());
            }
            map.values().for_each(|child| additional_phases(child, out));
        }
        serde_json::Value::Array(items) => {
            items.iter().for_each(|child| additional_phases(child, out))
        }
        _ => {}
    }
}

/// CR 500.8: the migrated Magda dump's Seize the Day carries the extra phases the card's text
/// parses to, "After this main phase, there is an additional combat phase followed by an
/// additional main phase."
#[test]
fn magda_fixture_extra_phases_are_the_cards() {
    let mut sites = Vec::new();
    additional_phases(
        &committed_document(&fixture("magda_treasure_turn21_4p.json.gz")),
        &mut sites,
    );
    assert!(
        !sites.is_empty(),
        "reach guard: the dump carries Seize the Day"
    );
    let card = seize_the_day_phase();
    assert!(sites.iter().all(|site| *site == card), "{sites:?}");
}

/// Takes `count` repetitions with capture armed; the captured repetitions, in order.
fn captured_take(
    state: &mut GameState,
    count: u32,
) -> Vec<engine::game::perf_counters::RepetitionCapture> {
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    let _every = engine::game::period_batch::PerformEveryRepetition::enter();
    take(state, P0, count);
    engine::game::perf_counters::take_repetition_captures()
}

fn slice_of(
    capture: &engine::game::perf_counters::RepetitionCapture,
) -> Vec<engine::types::resolved_commands::ResolvedRulesCommand> {
    capture
        .end
        .resolved_rules_journal
        .entries_since(capture.start.resolved_rules_journal.entries().len())
        .iter()
        .filter_map(|entry| entry.command.clone())
        .collect()
}

/// The capture's start with its slice applied; it carries the performed journal, since applying
/// a command does not record it.
fn reapplied(capture: &engine::game::perf_counters::RepetitionCapture) -> GameState {
    let mut state = capture.start.clone();
    for command in slice_of(capture) {
        crate::support::try_apply_resolved_command(&mut state, &command)
            .unwrap_or_else(|error| panic!("{command:?}: {error}"));
    }
    state.resolved_rules_journal = capture.end.resolved_rules_journal.clone();
    state
}

fn differing(a: &GameState, b: &GameState) -> std::collections::BTreeSet<String> {
    engine::analysis::repetition_delta::repetition_state_diff(a, b)
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn names(fields: &[&str]) -> std::collections::BTreeSet<String> {
    fields.iter().map(|field| field.to_string()).collect()
}

fn niv_captures() -> (
    GameState,
    Vec<engine::game::perf_counters::RepetitionCapture>,
) {
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let offer = state.clone();
    let captures = captured_take(&mut state, 2);
    assert_eq!(captures.len(), 2);
    (offer, captures)
}

/// CR 732.2a: each Niv repetition (a draw, Niv's 1 damage to P1, Curiosity's stored Accept, the
/// next draw) re-applied from its start reaches its end, but for the allocator-minted fields.
#[test]
fn niv_repetition_slice_reapplies_to_its_end_state() {
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let (_, captures) = niv_captures();
    for capture in &captures {
        let slice = slice_of(capture);
        assert!(slice.iter().any(|command| matches!(command,
            ResolvedRulesCommand::LedgerEdit(edit) if matches!(edit.edit, ResolvedLedgerEdit::DamageDealt { .. }))));
        assert!(slice
            .iter()
            .any(|command| matches!(command, ResolvedRulesCommand::StackEntryEdit(_))));
        assert!(differing(&capture.start, &capture.end).contains("damage_dealt_this_turn"));
        assert_eq!(
            differing(&reapplied(capture), &capture.end),
            names(&[
                "next_damage_delivery_owner_id",
                "next_interaction_serial",
                "next_object_id",
                "resolution_stack"
            ])
        );
    }

    let stale = slice_of(&captures[1])
        .into_iter()
        .find_map(|command| match command {
            ResolvedRulesCommand::LedgerEdit(edit)
                if matches!(edit.edit, ResolvedLedgerEdit::TurnTally { .. }) =>
            {
                Some(edit)
            }
            _ => None,
        })
        .expect("the second repetition records a turn tally");
    let mut first_start = captures[0].start.clone();
    assert!(matches!(
        engine::game::ledger::apply_resolved_ledger_edit(&mut first_start, &stale),
        Err(engine::types::resolved_commands::ResolvedLedgerEditReplayInvariantError::TurnTallyMismatch { .. })
    ));
}

/// CR 732.2a: each Magda repetition (Dwarves tapped, a Treasure per tap plus Xorn's extra)
/// re-applied from its start reaches its end, but for the allocator-minted fields.
#[test]
fn magda_repetition_slice_reapplies_to_its_end_state() {
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let mut state = magda();
    assert!(
        drive_to_offer(&mut state, magda_beat),
        "no offer at {:?}",
        state.waiting_for
    );
    let captures = captured_take(&mut state, 2);
    assert_eq!(captures.len(), 2);
    for capture in &captures {
        let slice = slice_of(capture);
        let tokens = slice
            .iter()
            .filter(|command| matches!(command, ResolvedRulesCommand::TokenCreation(_)))
            .count();
        assert!(tokens > 0);
        assert!(slice.iter().any(|command| matches!(command,
            ResolvedRulesCommand::LedgerEdit(edit) if matches!(edit.edit, ResolvedLedgerEdit::TurnTally { .. }))));
        assert_eq!(
            capture.end.created_tokens_this_turn.len(),
            capture.start.created_tokens_this_turn.len() + tokens
        );
        assert_eq!(
            differing(&reapplied(capture), &capture.end),
            names(&["next_interaction_serial", "next_object_id"])
        );
    }
}

/// The top-level `GameState` fields whose pretty renderings differ.
fn rendered_fields_differing(a: &GameState, b: &GameState) -> std::collections::BTreeSet<String> {
    fn fields(text: &str) -> std::collections::BTreeMap<&str, Vec<&str>> {
        let mut out: std::collections::BTreeMap<&str, Vec<&str>> = Default::default();
        let mut current = "";
        for line in text.lines() {
            if let Some((name, _)) = line
                .strip_prefix("    ")
                .filter(|rest| !rest.starts_with(' '))
                .and_then(|rest| rest.split_once(':'))
            {
                current = name;
            }
            out.entry(current).or_default().push(line);
        }
        out
    }
    let (a, b) = (format!("{a:#?}"), format!("{b:#?}"));
    let (a, b) = (fields(&a), fields(&b));
    a.keys()
        .chain(b.keys())
        .filter(|name| a.get(*name) != b.get(*name))
        .map(|name| name.to_string())
        .collect()
}

/// The comparator's action-scope clear has work at a repetition's end, and once the next action
/// has started it touches only the CR 608.2c anaphora id slots: `apply()` has dropped the
/// transients and the hidden-search sidecar at its entry.
#[test]
fn niv_take_settles_with_empty_action_scoped_sidecars() {
    use engine::analysis::repetition_delta::clear_action_scope;
    let touched = |state: &GameState| {
        let mut cleared = state.clone();
        clear_action_scope(&mut cleared);
        rendered_fields_differing(&state.clone(), &cleared)
    };
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let captures = captured_take(&mut state, 2);
    let end = &captures.last().expect("the take performs").end;
    assert!(
        !touched(end).is_empty(),
        "a repetition's end carries action-scoped state"
    );
    let WaitingFor::Priority { player } = state.waiting_for else {
        panic!("the take settles at priority: {:?}", state.waiting_for);
    };
    apply(&mut state, player, GameAction::PassPriority).expect("the next action applies");
    let anaphora = names(&[
        "last_created_token_ids",
        "last_revealed_ids",
        "last_zone_changed_ids",
        "exile_rider_countered_ids",
    ]);
    assert!(
        touched(&state).is_subset(&anaphora),
        "{:?}",
        touched(&state)
    );
}

/// CR 117.5: drives `live` to its offer while replaying every beat on a clone, which carries no
/// settle witness; on each beat where the live leg skipped a post-pass settle the clone ran, both
/// reach the same state. Returns how many beats skipped one.
fn elided_beats_match_their_unwitnessed_twin(
    live: &mut GameState,
    mut live_beat: impl FnMut(&mut GameState),
    mut twin_beat: impl FnMut(&mut GameState),
) -> usize {
    let pipelines =
        || engine::game::perf_counters::stack_bulk_snapshot().post_action_pipeline_passes;
    let mut elided = 0;
    let offered = drive_to_offer(live, |live| {
        let mut twin = live.clone();
        let start = pipelines();
        live_beat(live);
        let live_pipelines = pipelines() - start;
        twin_beat(&mut twin);
        let twin_pipelines = pipelines() - start - live_pipelines;
        if live_pipelines < twin_pipelines {
            elided += 1;
            assert_eq!(
                differing(live, &twin),
                names(&[]),
                "at {:?}",
                live.waiting_for
            );
        }
    });
    assert!(offered, "no offer at {:?}", live.waiting_for);
    elided
}

#[test]
fn magda_drive_unwitnessed_twin_reaches_the_same_state() {
    let elided = elided_beats_match_their_unwitnessed_twin(&mut magda(), magda_beat, magda_beat);
    assert!(elided > 0);
}

#[test]
fn niv_drive_unwitnessed_twin_reaches_the_same_state() {
    let (mut live_aim, mut twin_aim) = (Some(P1), Some(P1));
    let elided = elided_beats_match_their_unwitnessed_twin(
        &mut niv(),
        |state| drive_one_beat(state, &mut live_aim),
        |state| drive_one_beat(state, &mut twin_aim),
    );
    assert!(elided > 0);
}

/// `state_revision` is the clients' staleness key, so a take advances it.
#[test]
fn a_take_advances_the_revision() {
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let offered = state.state_revision;
    take(&mut state, P0, 2);
    assert!(state.state_revision > offered);
}

/// Every opaque rendering in an offer frame's `Debug` is a classified hand-written impl or a
/// listed foreign type.
#[test]
fn committed_boards_render_no_unclassified_opaque_debug() {
    use engine::analysis::repetition_delta::{DEBUG_CENSUS, FOREIGN_OPAQUE_DEBUG};
    let known: std::collections::BTreeSet<&str> = DEBUG_CENSUS
        .iter()
        .map(|(ty, _, _)| *ty)
        .chain(FOREIGN_OPAQUE_DEBUG.iter().map(|(ty, _)| *ty))
        .collect();
    let mut niv_state = niv();
    assert!(niv_offer(&mut niv_state));
    let mut magda_state = magda();
    assert!(drive_to_offer(&mut magda_state, magda_beat));
    for state in [&niv_state, &magda_state] {
        let text = format!("{state:#?}");
        let opaque = opaque_types(&text);
        assert!(opaque.contains("DisplayOnly"), "{opaque:?}");
        let unclassified: Vec<_> = opaque
            .iter()
            .filter(|ty| !known.contains(ty.as_str()))
            .collect();
        assert!(unclassified.is_empty(), "{unclassified:?}");
    }
}

/// The type name before each `Name {}`, `Name(..)` and `Name { .. }` rendering.
fn opaque_types(text: &str) -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    for marker in [" {}", "(..)", " { .. }"] {
        for (at, _) in text.match_indices(marker) {
            let head = &text[..at];
            let name: String = head
                .chars()
                .rev()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if name.starts_with(|c: char| c.is_ascii_uppercase()) {
                out.insert(name);
            }
        }
    }
    out
}

/// The starts of `captures`' repetitions, then the last one's end.
fn repetition_frames(
    captures: &[engine::game::perf_counters::RepetitionCapture],
) -> Vec<GameState> {
    let mut frames: Vec<GameState> = captures.iter().map(|c| c.start.clone()).collect();
    frames.push(captures.last().expect("a capture").end.clone());
    frames
}

fn identity(state: &GameState) -> GameState {
    state.clone()
}

/// CR 732.2a + CR 121.1: Niv's measured delta, applied from the third repetition's start,
/// reaches the next two performed repetitions, each drawing the card then on top of P0's library.
#[test]
fn niv_repetition_delta_reaches_the_performed_repetitions() {
    use engine::analysis::repetition_delta::{certify, slice_between};
    use engine::game::period_batch::{apply, BatchRefusal};
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand};
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let s = repetition_frames(&captured_take(&mut state, 4));
    assert_eq!(s.len(), 5);
    let drawn = |slice: &engine::analysis::repetition_delta::RepetitionSlice| {
        slice
            .entries
            .iter()
            .find_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::LedgerEdit(edit)) => match edit.edit {
                    ResolvedLedgerEdit::CardsDrawn {
                        drawn_object: Some(drawn),
                        ..
                    } => Some(drawn.object_id),
                    _ => None,
                },
                _ => None,
            })
            .expect("the repetition draws")
    };
    let performed = slice_between(&s[2], &s[3]).expect("one turn");
    assert!(performed
        .entries
        .iter()
        .any(|entry| matches!(&entry.command,
        Some(ResolvedRulesCommand::ZoneChange(change))
            if change.from == Zone::Library && change.owner == P0)));
    assert_eq!(drawn(&performed), s[2].players[0].library[0]);

    // A trigger's stack entry pushed in one repetition is removed in the next: the carry the
    // certified window must advance.
    let removed = |slice: engine::analysis::repetition_delta::RepetitionSlice| -> Vec<u64> {
        slice
            .entries
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::StackRemoval(removal)) => Some(removal.entry.id.0),
                _ => None,
            })
            .collect()
    };
    let first = removed(slice_between(&s[0], &s[1]).expect("one turn"));
    let second = removed(slice_between(&s[1], &s[2]).expect("one turn"));
    let at = first
        .iter()
        .position(|&id| id < s[0].next_object_id)
        .expect("slice₁ removes an entry pushed before s₀");
    assert_eq!(
        second.get(at),
        Some(&(first[at] + s[2].next_object_id - s[1].next_object_id))
    );

    let delta = certify([&s[0], &s[1], &s[2]], identity, P0).expect("certified");
    let mut one = s[2].clone();
    assert_eq!(apply(&mut one, &delta, 1), Ok(()));
    assert_eq!(differing(&one, &s[3]), names(&[]));
    let applied = slice_between(&s[2], &one).expect("one turn");
    assert_eq!(applied.entries.len(), performed.entries.len());
    assert_eq!(drawn(&applied), drawn(&performed));
    let mut two = s[2].clone();
    assert_eq!(apply(&mut two, &delta, 2), Ok(()));
    assert_eq!(differing(&two, &s[4]), names(&[]));

    assert_eq!(
        apply(&mut s[1].clone(), &delta, 1),
        Err(BatchRefusal::StaleFrame)
    );
    let mut short = s[2].clone();
    short.players[0].library.clear();
    assert_eq!(apply(&mut short, &delta, 1), Err(BatchRefusal::Position));
}

fn magda_frames(count: u32) -> Vec<GameState> {
    let mut state = magda();
    assert!(
        drive_to_offer(&mut state, magda_beat),
        "no offer at {:?}",
        state.waiting_for
    );
    repetition_frames(&captured_take(&mut state, count))
}

/// CR 732.2a + CR 111.1: Magda's measured delta, applied three times from the third
/// repetition's start, reaches the fifth repetition's end with three repetitions' Treasures.
/// CR 613.1: its only counter recipient is Tezzeret, Cruel Captain ("Whenever an artifact you
/// control enters, put a loyalty counter on Tezzeret."), which no dynamic quantity applies to, so
/// the stretch settles once at its end; Dragon Man, Reformed Robot's quantity functions from the
/// library but applies to no recipient.
#[test]
fn magda_repetition_delta_reaches_the_performed_repetitions() {
    use engine::analysis::repetition_delta::{certify, slice_between};
    use engine::game::period_batch::{apply, BatchRefusal, Settles};
    use engine::types::resolved_commands::{
        ResolvedLedgerEdit, ResolvedObjectCounterEdit, ResolvedRulesCommand, ResolvedRulesJournal,
    };
    let s = magda_frames(5);
    assert_eq!(s.len(), 6);
    let slice = slice_between(&s[1], &s[2]).expect("one turn");
    let tokens = slice
        .entries
        .iter()
        .filter(|entry| matches!(entry.command, Some(ResolvedRulesCommand::TokenCreation(_))))
        .count();
    assert!(tokens > 0);
    assert!(slice.entries.iter().any(|entry| matches!(&entry.command,
        Some(ResolvedRulesCommand::LedgerEdit(edit))
            if matches!(edit.edit, ResolvedLedgerEdit::TurnTally { .. }))));

    let delta = certify([&s[0], &s[1], &s[2]], identity, P0).expect("certified");
    assert_eq!(delta.settles(), Settles::AtEnd);
    let recipients: std::collections::BTreeSet<&str> = [(0, 1), (1, 2)]
        .into_iter()
        .flat_map(|(a, b)| slice_between(&s[a], &s[b]).expect("one turn").entries)
        .map(std::sync::Arc::unwrap_or_clone)
        .filter_map(|entry| match entry.command {
            Some(ResolvedRulesCommand::ObjectCounter(command))
                if matches!(command.edit, ResolvedObjectCounterEdit::Add { .. }) =>
            {
                Some(s[2].objects[&command.object.object_id].name.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        recipients,
        std::collections::BTreeSet::from(["Tezzeret, Cruel Captain"])
    );
    for frame in &s[..3] {
        let dragon_man = frame
            .objects
            .values()
            .find(|object| object.name == "Dragon Man, Reformed Robot")
            .expect("Dragon Man, Reformed Robot is in the dump");
        assert_eq!(
            (dragon_man.zone, dragon_man.owner),
            (Zone::Library, PlayerId(3))
        );
    }
    let mut applied = s[2].clone();
    assert_eq!(apply(&mut applied, &delta, 3), Ok(()));
    let outside_the_journal: Vec<_> =
        engine::analysis::repetition_delta::repetition_state_diff(&applied, &s[5])
            .into_iter()
            .filter(|field| field.field != "resolved_rules_journal")
            .collect();
    assert_eq!(outside_the_journal, []);
    assert_eq!(
        crate::support::state_modulo_journal_ordinals(&applied)["resolved_rules_journal"],
        crate::support::state_modulo_journal_ordinals(&s[5])["resolved_rules_journal"]
    );
    assert_eq!(treasures(&applied, P0) - treasures(&s[2], P0), 3 * tokens);
    let reloaded: ResolvedRulesJournal = serde_json::from_value(
        serde_json::to_value(&applied.resolved_rules_journal).expect("serializes"),
    )
    .expect("the applied journal validates");
    assert!(reloaded
        .settles()
        .iter()
        .zip(reloaded.settles().iter().skip(1))
        .all(|(a, b)| a <= b));

    let mut once = s[2].clone();
    assert_eq!(apply(&mut once, &delta, 1), Ok(()));
    assert_eq!(apply(&mut once, &delta, 1), Err(BatchRefusal::StaleFrame));
}

/// A Treasure on the battlefield of `state`.
fn a_treasure(state: &GameState) -> ObjectId {
    state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects.get(id).is_some_and(|o| o.name == "Treasure"))
        .expect("a Treasure")
}

/// CR 732.2a: a write no journal entry records leaves the measured repetitions unreproduced, so
/// nothing is certified.
#[test]
fn a_write_outside_the_journal_yields_no_delta() {
    use engine::analysis::repetition_delta::certify;
    let s = magda_frames(2);
    assert!(certify([&s[0], &s[1], &s[2]], identity, P0).is_some());
    for frame in [1, 2] {
        let mut written = s.clone();
        let treasure = a_treasure(&written[frame]);
        let object = written[frame].objects.get_mut(&treasure).expect("Treasure");
        object.tapped = !object.tapped;
        assert!(
            certify([&written[0], &written[1], &written[2]], identity, P0).is_none(),
            "frame {frame}"
        );
    }
}

/// Applies `edit` to the first command of `slice` it changes; whether one changed.
fn edit_first(
    slice: &mut engine::analysis::repetition_delta::RepetitionSlice,
    mut edit: impl FnMut(&mut engine::types::resolved_commands::ResolvedRulesCommand) -> bool,
) -> bool {
    slice.entries.iter_mut().any(|entry| {
        std::sync::Arc::make_mut(entry)
            .command
            .as_mut()
            .is_some_and(&mut edit)
    })
}

/// CR 732.2a: condition 1 refuses a minted id off its stride, an amount no leaf predicts and a
/// removed entry; a count reading absorbs its measured difference, so an edited one passes
/// condition 1 and its applier's precondition refuses the application instead.
#[test]
fn condition_one_refuses_an_off_stride_operand_an_unpredicted_amount_and_a_shape_change() {
    use engine::analysis::repetition_delta::RepetitionSlice as Slice;
    use engine::analysis::repetition_delta::{probe_certification_for_tests, slice_between};
    use engine::game::period_batch::{apply_slice, BatchRefusal, CommandRefusal};
    use engine::types::resolved_commands::{ResolvedLedgerEdit, ResolvedRulesCommand as C};
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let s = repetition_frames(&captured_take(&mut state, 2));
    let probe = |edit: &dyn Fn(&mut Slice)| {
        probe_certification_for_tests([&s[0], &s[1], &s[2]], identity, P0, edit)
    };
    let minted = |slice: &mut Slice| {
        assert!(edit_first(slice, |command| match command {
            C::StackPush(push) => {
                push.entry.id.0 += 1;
                true
            }
            _ => false,
        }))
    };
    let amount = |slice: &mut Slice| {
        assert!(edit_first(slice, |command| match command {
            C::LedgerEdit(edit) => match &mut edit.edit {
                ResolvedLedgerEdit::DamageDealt { record, .. } => {
                    record.amount += 1;
                    true
                }
                _ => false,
            },
            _ => false,
        }))
    };
    let removed_prompt = |slice: &mut Slice| {
        let last = slice.entries.pop_back().expect("an entry");
        assert!(matches!(last.command, Some(C::PromptTransition(_))));
    };
    let removed = |slice: &mut Slice| {
        let last = slice
            .entries
            .iter()
            .rposition(|entry| {
                entry
                    .command
                    .as_ref()
                    .is_some_and(|command| !matches!(command, C::PromptTransition(_)))
            })
            .expect("a slotted entry");
        slice.entries.remove(last);
    };
    let counted = |slice: &mut Slice| {
        assert!(edit_first(slice, |command| match command {
            C::LedgerEdit(edit) => match &mut edit.edit {
                ResolvedLedgerEdit::CardsDrawn {
                    expected_cards_drawn_this_turn,
                    ..
                } => {
                    *expected_cards_drawn_this_turn += 1;
                    true
                }
                _ => false,
            },
            _ => false,
        }))
    };

    let unedited = probe(&|_| {}).expect("one shape");
    assert!(unedited.condition_one && unedited.certified);
    for (name, edit) in [
        ("minted", &minted as &dyn Fn(&mut Slice)),
        ("amount", &amount),
    ] {
        let edited = probe(edit).expect("one shape");
        assert!(!edited.condition_one && !edited.certified, "{name}");
    }
    assert_eq!(probe(&removed), None, "a removed entry changes the shape");
    let edited = probe(&removed_prompt).expect("a prompt entry holds no slot");
    assert!(!edited.condition_one && !edited.certified);
    let edited = probe(&counted).expect("one shape");
    assert!(edited.condition_one && !edited.certified);
    let mut slice = slice_between(&s[1], &s[2]).expect("one turn");
    counted(&mut slice);
    assert!(matches!(
        apply_slice(&mut s[1].clone(), &slice),
        Err(BatchRefusal::Command {
            refusal: CommandRefusal::LedgerEdit(_),
            ..
        })
    ));
}

/// Plants `name`, owned and controlled by `owner`, in `zone`; a library card goes to the bottom.
fn plant(state: &mut GameState, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = crate::support::shared_card_db().expect("card db");
    let face = db
        .get_face_by_name(name)
        .unwrap_or_else(|| panic!("{name} in the fixture"));
    let id = engine::game::deck_loading::create_object_from_card_face(state, face, owner);
    if zone != Zone::Library {
        engine::game::zones::remove_from_zone(state, id, Zone::Library, owner);
        engine::game::zones::add_to_zone(state, id, zone, owner);
        state.objects.get_mut(&id).expect("planted").zone = zone;
    }
    id
}

/// The certified delta of the first three repetition starts of `captures`, and those starts.
fn certified_frames(
    captures: &[engine::game::perf_counters::RepetitionCapture],
) -> (
    engine::analysis::repetition_delta::CertifiedDelta,
    [GameState; 3],
) {
    let frames = [0, 1, 2].map(|at| captures[at].start.clone());
    let [s0, s1, s2] = &frames;
    let delta = engine::analysis::repetition_delta::certify([s0, s1, s2], identity, P0)
        .expect("reach: certified");
    (delta, frames)
}

/// Magda's board with `planted` applied before the drive; its first three repetition starts,
/// certified.
fn magda_planted(
    planted: impl FnOnce(&mut GameState),
) -> (
    engine::analysis::repetition_delta::CertifiedDelta,
    [GameState; 3],
) {
    let mut state = magda();
    planted(&mut state);
    assert!(
        drive_to_offer(&mut state, magda_beat),
        "no offer at {:?}",
        state.waiting_for
    );
    certified_frames(&captured_take(&mut state, 3))
}

/// CR 704.5a + CR 800.4a: Niv's 1 damage to P1 on each draw takes P1 out of the game; the loss
/// arm names the repetition, counted from the third start, in which P1 leaves.
#[test]
fn the_loss_arm_names_the_first_departure() {
    use engine::analysis::repetition_delta::first_breakpoint;
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let captures = captured_take(&mut state, 40);
    let departure = captures
        .iter()
        .position(|capture| capture.end.players[1].is_eliminated)
        .expect("P1 leaves within the take") as u32
        + 1;
    let (delta, frames) = certified_frames(&captures);
    assert_eq!(
        first_breakpoint(&delta, &frames[2], 38),
        Some(departure - 2)
    );
    assert_eq!(first_breakpoint(&delta, &frames[2], departure - 3), None);
}

/// CR 121.1 + CR 113.6d: with P1's life out of reach of the take, drawing Blasphemous Act ("This
/// spell costs {1} less to cast for each creature on the battlefield.") on Niv's board is no
/// breakpoint: its cost reduction functions on the stack, so moving it from the library to the
/// hand changes nothing it does. No printed card enters the class by being drawn; the nearest is
/// Stormfront Riders.
#[test]
fn drawing_a_card_that_functions_from_the_library_too_is_no_breakpoint() {
    use engine::analysis::repetition_delta::first_breakpoint;
    let mut state = niv();
    state.players[1].life = 1000;
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let (delta, frames) = certified_frames(&captured_take(&mut state, 3));
    let library = &frames[2].players[0].library;
    let act = library
        .iter()
        .position(|id| name_of(&frames[2], *id) == "Blasphemous Act")
        .expect("Blasphemous Act in P0's library") as u32;
    assert!(
        act + 1 < library.len() as u32,
        "reach: drawn before the library runs out"
    );
    assert_eq!(first_breakpoint(&delta, &frames[2], act + 1), None);
}

fn artifacts(state: &GameState, controller: PlayerId) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| {
            state.objects.get(id).is_some_and(|object| {
                object.controller == controller
                    && object
                        .card_types
                        .core_types
                        .contains(&engine::types::card_type::CoreType::Artifact)
            })
        })
        .count()
}

/// CR 101.2 + CR 109.5: Ward of Bones on P1 ("Each opponent who controls more creatures than
/// you can't cast creature spells. The same is true for artifacts and enchantments.") with
/// Ornithopters, so P1 controls six artifacts more than P0 at the third start; P0's four
/// Treasures a repetition first give P0 more artifacts than P1 inside the second repetition.
#[test]
fn a_per_player_prohibition_crossing_is_a_breakpoint() {
    use engine::analysis::repetition_delta::first_breakpoint;
    use engine::analysis::resource::functioning_comparator_seats_for_tests;
    let (_, unplanted) = magda_planted(|_| {});
    let lead = artifacts(&unplanted[2], P0) + 6 - artifacts(&unplanted[2], P1) - 1;
    let (delta, frames) = magda_planted(|state| {
        plant(state, P1, "Ward of Bones", Zone::Battlefield);
        for _ in 0..lead {
            plant(state, P1, "Ornithopter", Zone::Battlefield);
        }
    });
    assert_eq!(
        artifacts(&frames[2], P1),
        artifacts(&frames[2], P0) + 6,
        "reach: P1 leads by six"
    );
    assert_eq!(first_breakpoint(&delta, &frames[2], 100), Some(2));

    let (delta, frames) = magda_planted(|state| {
        plant(state, P1, "Ward of Bones", Zone::Battlefield);
    });
    assert!(artifacts(&frames[2], P1) < artifacts(&frames[2], P0));
    let living = frames[2]
        .players
        .iter()
        .filter(|p| !p.is_eliminated)
        .count();
    let ward = frames[2]
        .battlefield
        .iter()
        .copied()
        .find(|id| name_of(&frames[2], *id) == "Ward of Bones")
        .expect("Ward of Bones");
    assert_eq!(
        functioning_comparator_seats_for_tests(&frames[2])
            .iter()
            .filter(|(source, _)| *source == ward)
            .count(),
        4 * living
    );
    assert_eq!(first_breakpoint(&delta, &frames[2], 100), None);
}

/// `frame` with the card named `name` moved within P1's library to `index`.
fn reordered(frame: &GameState, name: &str, index: usize) -> GameState {
    let mut state = frame.clone();
    let library = &mut state.players[1].library;
    let at = library
        .iter()
        .position(|id| name_of(frame, *id) == name)
        .expect("the planted card in P1's library");
    let id = library.remove(at);
    library.insert(index, id);
    state
}

/// CR 701.17a: beside Altar of the Brood ("Whenever another permanent you control enters, each
/// opponent mills a card.") Magda's four Treasures a repetition mill each opponent four cards.
/// A card moved to P1's library index 5 is milled in the second repetition, a breakpoint when it
/// has a definition functioning from the graveyard and not from the library: Narcomoeba's
/// trigger (CR 603.2), Anger's static and Gravecrawler's graveyard cast permission (CR 113.6b),
/// Life from the Loam's dredge (CR 702.52a), or Darksteel Colossus's replacement of its own move
/// (CR 614.1a). Unreordered, the first such card is Arden Angel, milled in the sixth; Adeline,
/// Resplendent Cathar, milled in the first, is none, her power CDA functioning in all zones
/// (CR 604.3). Training Center's entry replacement is none either; at index 5 it delays Arden
/// Angel to the seventh.
#[test]
fn a_milled_card_that_functions_from_the_graveyard_is_a_breakpoint() {
    use engine::analysis::repetition_delta::first_breakpoint;
    let board = |name: &'static str| {
        magda_planted(move |state| {
            plant(state, P0, "Altar of the Brood", Zone::Battlefield);
            plant(state, P1, name, Zone::Library);
        })
    };
    for name in [
        "Narcomoeba",
        "Anger",
        "Darksteel Colossus",
        "Life from the Loam",
        "Gravecrawler",
    ] {
        let (delta, frames) = board(name);
        assert_eq!(
            name_of(&frames[2], frames[2].players[2].library[3]),
            "Adeline, Resplendent Cathar",
            "reach: milled in the first repetition"
        );
        assert_eq!(first_breakpoint(&delta, &frames[2], 100), Some(6), "{name}");
        assert_eq!(
            first_breakpoint(&delta, &reordered(&frames[2], name, 5), 100),
            Some(2),
            "{name}"
        );
    }
    let (delta, frames) = board("Training Center");
    assert_eq!(first_breakpoint(&delta, &frames[2], 100), Some(6));
    assert_eq!(
        first_breakpoint(&delta, &reordered(&frames[2], "Training Center", 5), 100),
        Some(7)
    );
}

/// CR 104.3c + CR 701.17b: with P1's library cut to its first eight cards, the third repetition
/// mills past its end, before the first card in class is milled in the sixth.
#[test]
fn a_mill_past_the_end_of_a_library_is_a_breakpoint() {
    use engine::analysis::repetition_delta::first_breakpoint;
    let (delta, frames) = magda_planted(|state| {
        plant(state, P0, "Altar of the Brood", Zone::Battlefield);
        plant(state, P1, "Training Center", Zone::Library);
    });
    assert_eq!(first_breakpoint(&delta, &frames[2], 100), Some(6));
    let mut cut = frames[2].clone();
    cut.players[1].library.truncate(8);
    assert_eq!(first_breakpoint(&delta, &cut, 100), Some(3));
}

/// CR 732.2a: Niv's first take repetition's slice, with one recorded removal's
/// `announced_usage_key` changed. The `Rerecorded` check's comparison and the journal-prefix check
/// refuse the pair, as its rendering does; through `apply_slice`, the removal's applier refuses
/// it first, so a pair differing only in a field a looser impl skips never reaches `Rerecorded`.
#[test]
fn the_slice_checks_decide_on_what_a_slice_renders() {
    use engine::analysis::repetition_delta::{position_eq, rendered_eq, slice_between};
    use engine::game::period_batch::{apply_slice, BatchRefusal, CommandRefusal};
    use engine::types::game_state::AbilityUsageKey;
    use engine::types::resolved_commands::{
        ResolvedRulesCommand, ResolvedStackRemovalReplayInvariantError,
    };
    let mut state = niv();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    let s = repetition_frames(&captured_take(&mut state, 2));
    let slice = slice_between(&s[0], &s[1]).expect("one turn");
    let removal = slice
        .entries
        .iter()
        .find_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackRemoval(removal))
                if removal.entry.ability().is_some() =>
            {
                Some((**removal).clone())
            }
            _ => None,
        })
        .expect("the repetition removes a resolved trigger");
    let mut keyed = removal.clone();
    keyed.entry.ability_mut().unwrap().announced_usage_key = Some(Box::new(AbilityUsageKey {
        source: removal.entry.source_id,
        provenance: None,
        description: None,
        fingerprint: "Niv-Mizzet, Parun".to_string(),
        grant_chain: Vec::new(),
    }));
    let mut edited = slice.clone();
    for entry in edited.entries.iter_mut() {
        if let Some(ResolvedRulesCommand::StackRemoval(recorded)) =
            &mut std::sync::Arc::make_mut(entry).command
        {
            if recorded.entry.id == removal.entry.id {
                **recorded = keyed.clone();
            }
        }
    }

    assert!(slice == edited, "a class end: equal outside the scope");
    assert!(!position_eq(&slice, &edited));
    assert!(!rendered_eq(&slice, &edited));
    assert_eq!(apply_slice(&mut s[0].clone(), &slice), Ok(()));
    assert!(matches!(
        apply_slice(&mut s[0].clone(), &edited),
        Err(BatchRefusal::Command {
            refusal: CommandRefusal::StackRemoval(
                ResolvedStackRemovalReplayInvariantError::RemovedEntryMismatch
            ),
            ..
        })
    ));

    // Two frames whose journals end in the same removal, one recorded with the changed key.
    let recorded = |command: &engine::types::resolved_commands::ResolvedStackRemovalCommand| {
        let mut frame = s[1].clone();
        frame
            .resolved_rules_journal
            .record_stack_removal(command.clone())
            .expect("the removal's cause is in the journal");
        frame
    };
    let (plain, with_key) = (recorded(&removal), recorded(&keyed));
    assert!(slice_between(&plain, &plain.clone()).is_some());
    assert!(slice_between(&with_key, &plain).is_none());
    assert!(slice_between(&plain, &with_key).is_none());
}

fn sprout_upkeep() -> GameState {
    restore_committed(&fixture("sprout_swarm_upkeep_turn20_4p.json.gz"))
        .expect("restore Sprout Swarm")
}

fn saprolings(state: &GameState, controller: PlayerId) -> Vec<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|object| object.name == "Saproling" && object.controller == controller)
        })
        .collect()
}

fn sprout_swarm_in_hand(state: &GameState, owner: PlayerId) -> Option<ObjectId> {
    state
        .objects
        .values()
        .find(|object| {
            object.name == "Sprout Swarm" && object.zone == Zone::Hand && object.owner == owner
        })
        .map(|object| object.id)
}

/// CR 117.1a + CR 117.3b + CR 732.2a: in P2's upkeep P0 casts Sprout Swarm with buyback,
/// convoking a Saproling for {G} (Witherbloom's affinity takes the generic to {0}); after it
/// resolves P2 and P3 pass, and P0 is offered the loop with six Saprolings.
fn sprout_upkeep_offer() -> GameState {
    let state = sprout_upkeep();
    assert_eq!(state.active_player, P2);
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(saprolings(&state, P0).len(), 5);
    let fodder = saprolings(&state, P0)
        .into_iter()
        .filter(|id| !state.objects[id].tapped)
        .min_by_key(|id| id.0)
        .expect("an untapped Saproling to convoke");
    let sprout = sprout_swarm_in_hand(&state, P0).expect("Sprout Swarm is in P0's hand");
    let mut state = GameRunner::from_state(state)
        .cast(sprout)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit()
        .resolve()
        .state()
        .clone();
    for seat in [P2, P3] {
        assert_eq!(state.waiting_for, WaitingFor::Priority { player: seat });
        assert!(state.stack.is_empty());
        apply(&mut state, seat, GameAction::PassPriority).expect("the pass applies");
    }
    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        certificate,
        ..
    } = &state.waiting_for
    else {
        panic!("no offer at {:?}", state.waiting_for)
    };
    assert_eq!(*proposer, P0);
    assert_eq!(
        schema.iteration_count,
        IterationCount::Fixed(MAX_SHORTCUT_CYCLES_MIRROR)
    );
    assert_eq!(certificate.unbounded, vec![ResourceAxis::TokensCreated]);
    assert_eq!(saprolings(&state, P0).len(), 6);
    state
}

/// CR 732.2c + CR 117.3b + CR 702.27a: a take of `count` from the offer makes `count` more
/// Saprolings, returns Sprout Swarm to P0's hand each time, and ends where the active player,
/// P2, has priority in P2's upkeep.
fn assert_sprout_upkeep_take(count: u32) {
    let mut state = sprout_upkeep_offer();
    apply(
        &mut state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .expect("the declaration is accepted");
    // CR 732.2b: responders go in turn order after the proposer, not after the active player.
    for seat in [P1, P2, P3] {
        assert!(
            matches!(state.waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == seat),
            "{seat:?} responds next, got {:?}",
            state.waiting_for
        );
        apply(
            &mut state,
            seat,
            GameAction::RespondToShortcut {
                response: ShortcutResponse::Accept,
            },
        )
        .expect("the response is accepted");
    }
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P2 });
    assert!(state.stack.is_empty());
    assert_eq!(state.phase, Phase::Upkeep);
    assert_eq!(saprolings(&state, P0).len(), 6 + count as usize);
    assert!(sprout_swarm_in_hand(&state, P0).is_some());
    assert_eq!(
        state
            .spells_cast_this_turn_by_player
            .get(&P0)
            .map_or(0, |spells| spells.len()),
        1 + count as usize
    );
}

#[test]
fn sprout_swarm_in_another_players_upkeep_takes_five() {
    assert_sprout_upkeep_take(5);
}

#[test]
fn sprout_swarm_in_another_players_upkeep_takes_the_offered_count() {
    assert_sprout_upkeep_take(MAX_SHORTCUT_CYCLES_MIRROR);
}

/// Sprout Swarm in P0's hand on the mill dump.
const MILL_SPROUT: ObjectId = ObjectId(70);

/// P0's main phase: Altar of the Brood ("Whenever another permanent you control enters, each
/// opponent mills a card."), Witherbloom, the Balancer, Throne of the God-Pharaoh ("At the
/// beginning of your end step, each opponent loses life equal to the number of tapped creatures
/// you control."), two Saprolings and Sprout Swarm in hand; P3, the only opponent left, at 10.
fn mill_dump() -> GameState {
    restore_committed(&fixture("mill_loop_sprout_altar_4p.json.gz")).expect("restore the mill dump")
}

/// CR 702.27a + CR 702.51a: P0 casts Sprout Swarm with buyback, convoking its newest untapped
/// Saproling for the {G} Witherbloom's affinity leaves, and it resolves.
fn cast_sprout(state: GameState) -> GameState {
    let fodder = saprolings(&state, P0)
        .into_iter()
        .filter(|id| !state.objects[id].tapped)
        .max_by_key(|id| id.0)
        .expect("an untapped Saproling to convoke");
    GameRunner::from_state(state)
        .cast(MILL_SPROUT)
        .accept_optional()
        .convoke_with(&[fodder])
        .commit()
        .resolve()
        .state()
        .clone()
}

/// CR 732.2a: P0 casts Sprout Swarm until the loop is offered.
fn mill_offer(mut state: GameState) -> GameState {
    for _ in 0..8 {
        state = cast_sprout(state);
        if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
            return state;
        }
    }
    panic!("no offer at {:?}", state.waiting_for);
}

/// One action after the take: every priority passes, the CR 732.2a boundary-collapse prompt is
/// answered `collapse`, and P0 declares no attackers.
fn mill_step(state: &mut GameState, collapse: u32) {
    let who = state.waiting_for.acting_player().expect("an acting player");
    let action = match &state.waiting_for {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        WaitingFor::PayAmountChoice { .. } => GameAction::SubmitPayAmount { amount: collapse },
        WaitingFor::DeclareAttackers { .. } => engine::ai_support::legal_actions_for_viewer(state, who)
            .0
            .into_iter()
            .find(|action| matches!(action, GameAction::DeclareAttackers { attacks, .. } if attacks.is_empty()))
            .expect("no attackers is legal"),
        other => panic!("unexpected prompt {other:?}"),
    };
    let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
    apply(state, actor, action).expect("the step applies");
}

/// Plays on with [`mill_step`] until the game ends.
fn mill_play_out(state: &mut GameState, collapse: u32) {
    for _ in 0..10_000 {
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return;
        }
        mill_step(state, collapse);
    }
    panic!("the game did not end: {:?}", state.waiting_for);
}

/// The mill dump after P0's take of 1000 from the offer.
fn mill_taken() -> GameState {
    let mut state = mill_offer(mill_dump());
    take(&mut state, P0, 1000);
    state
}

/// After the take, plays on to the collapse prompt and answers it `collapse`; the board and the
/// stack the answer leaves.
fn mill_collapsed(collapse: u32) -> GameState {
    let mut state = mill_taken();
    while !matches!(state.waiting_for, WaitingFor::PayAmountChoice { .. }) {
        mill_step(&mut state, collapse);
    }
    mill_step(&mut state, collapse);
    state
}

/// P3's life.
fn p3_life(state: &GameState) -> i32 {
    state.players[3].life
}

/// CR 701.17a + CR 701.17b + CR 704.5a + CR 732.2a: each Sprout Swarm makes one Saproling, whose
/// entry makes Altar mill P3 a card, so P0 is offered 1000 repetitions growing its tokens and
/// shrinking P3's library. Taken, the 1000 Saprolings mill P3's 77 cards and no more; answered 0
/// at the collapse, Throne makes P3 lose a life for each of P0's 1003 tapped creatures at P0's end
/// step, so P0 wins with P3 at −993.
#[test]
fn mill_dump_take_batches_and_p0_wins_at_its_end_step() {
    let mut state = mill_offer(mill_dump());
    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        certificate,
        ..
    } = &state.waiting_for
    else {
        unreachable!("mill_offer returns at an offer")
    };
    assert_eq!(*proposer, P0);
    assert_eq!(schema.iteration_count, IterationCount::Fixed(1000));
    assert!(
        certificate
            .unbounded
            .contains(&ResourceAxis::LibraryDelta(P3))
            && certificate.unbounded.contains(&ResourceAxis::TokensCreated),
        "{:?}",
        certificate.unbounded
    );
    engine::game::perf_counters::reset_take_cost();
    take(&mut state, P0, 1000);
    let record = engine::game::perf_counters::take_cost_records()
        .pop()
        .expect("the take is recorded");
    assert!(record.applied > 0, "{record:?}");
    assert_eq!(
        (
            saprolings(&state, P0).len(),
            state.library_of(P3).len(),
            state.players[3].graveyard.len(),
            p3_life(&state)
        ),
        (1003, 0, 83, 10)
    );
    mill_play_out(&mut state, 0);
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(p3_life(&state), -993);
}

/// The collapse-of-three drain's release wall time, measured: regenerate with `cargo test
/// --profile server-release -p phase-engine --features test-support --test integration -- --exact
/// loop_shortcut_real_dumps::mill_dump_collapse_of_three_drains_without_a_reading_per_frame
/// --nocapture`.
const DRAIN_OF_THREE_RELEASE_SECS: f64 = 0.031;

/// CR 405.5 + CR 608.1 + CR 117.4: answered 3 at the collapse, three Altar triggers drain
/// through real passes, each resolving its entry, so no frame of the drain names a period to read
/// or asks the out verdict; the three Saprolings make Throne read 1006 tapped creatures.
#[test]
fn mill_dump_collapse_of_three_drains_without_a_reading_per_frame() {
    let mut state = mill_dump();
    let before = play_trace_counters();
    engine::analysis::resource::reset_loop_detect_cost();
    state = mill_offer(state);
    assert!(
        play_trace_counters().since(before).confirm_drives > 0
            && engine::analysis::resource::loop_detect_cost().object_growth_calls > 0,
        "positive control: the meters run over the cast that reaches the offer"
    );
    take(&mut state, P0, 1000);
    while !matches!(state.waiting_for, WaitingFor::PayAmountChoice { .. }) {
        mill_step(&mut state, 3);
    }
    mill_step(&mut state, 3);
    assert_eq!(
        state.stack.len(),
        3,
        "reach: the collapse put three triggers on the stack"
    );

    let before = play_trace_counters();
    engine::analysis::resource::reset_loop_detect_cost();
    let started = std::time::Instant::now();
    while !state.stack.is_empty() {
        mill_step(&mut state, 3);
    }
    let drained = started.elapsed().as_secs_f64();
    assert_eq!(play_trace_counters().since(before).confirm_drives, 0);
    assert_eq!(
        engine::analysis::resource::loop_detect_cost().mandatory_calls,
        0
    );
    let scale = if cfg!(debug_assertions) { 5.2 } else { 1.0 };
    assert!(
        drained <= 10.0 * DRAIN_OF_THREE_RELEASE_SECS * scale,
        "the drain took {drained:.3} s"
    );
    mill_play_out(&mut state, 3);
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(p3_life(&state), -996);
}

/// CR 405.5 + CR 117.4: answered 1000 at the collapse, 1000 Altar triggers drain through real
/// passes on a board of 2003 Saprolings in at most 60 s, reading no period on any frame, and
/// P0's pass on the emptied stack takes at most 20 ms; Throne then reads 2003 tapped creatures.
/// A `server-release` measurement (the debug drain takes minutes); regenerate with `cargo test
/// --profile server-release -p phase-engine --features test-support --test integration --
/// --ignored --exact loop_shortcut_real_dumps::mill_dump_collapse_of_1000_drains_in_release_budget
/// --nocapture`.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn mill_dump_collapse_of_1000_drains_in_release_budget() {
    let mut state = mill_collapsed(1000);
    assert_eq!(
        state.stack.len(),
        1000,
        "reach: the collapse put 1000 triggers on the stack"
    );
    let before = play_trace_counters();
    let started = std::time::Instant::now();
    while !state.stack.is_empty() {
        mill_step(&mut state, 1000);
    }
    let drained = started.elapsed().as_secs_f64();
    assert_eq!(play_trace_counters().since(before).confirm_drives, 0);
    while !matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0) {
        mill_step(&mut state, 1000);
    }
    let started = std::time::Instant::now();
    mill_step(&mut state, 1000);
    let passed = started.elapsed().as_secs_f64();
    println!("drain_secs={drained:.3} empty_stack_pass_secs={passed:.4}");
    assert!(drained <= 60.0, "the drain took {drained:.3} s");
    assert!(passed <= 0.020, "the pass took {passed:.4} s");
    mill_play_out(&mut state, 1000);
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(p3_life(&state), -1993);
}

/// CR 732.5: after the take, P0's pass on the empty stack of the 1003-Saproling board names no
/// mandatory span, so it asks no out verdict.
#[test]
fn mill_dump_pass_on_an_empty_stack_asks_no_out() {
    let mut state = mill_dump();
    engine::analysis::resource::reset_loop_detect_cost();
    state = mill_offer(state);
    assert!(
        engine::analysis::resource::loop_detect_cost().object_growth_calls > 0,
        "positive control: the meter runs over the cast that reaches the offer"
    );
    take(&mut state, P0, 1000);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
    assert_eq!(saprolings(&state, P0).len(), 1003);
    engine::analysis::resource::reset_loop_detect_cost();
    mill_step(&mut state, 0);
    assert_eq!(
        engine::analysis::resource::loop_detect_cost().mandatory_calls,
        0
    );
}

/// CR 733.1: each cast's undo is recorded from the journal entries the cast appends, and equals
/// the record over the complete states.
#[test]
fn a_cast_records_its_undo_from_the_journal_items_it_appends() {
    let state = mill_dump();
    let journal = state.resolved_rules_journal.entries().len() as u64;
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let before = engine::game::perf_counters::cast_undo_record_snapshot();
    let state = mill_offer(state);
    let recorded = engine::game::perf_counters::cast_undo_record_snapshot().since(before);
    assert!(matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }));
    assert!(
        recorded.reference_checks > 0 && recorded.values > 0,
        "reach: {recorded:?}"
    );
    assert!(
        recorded.journal_entries < recorded.values * journal,
        "{recorded:?} against {journal} entries"
    );
}

/// CR 733.1: on the 1003-Saproling board, P0's next Sprout Swarm records its undo from the
/// objects the cast changes (the spell and its convoked Saproling), not from the objects the
/// display derivation reads, and equals the record over the complete states.
#[test]
fn a_cast_on_the_large_board_serializes_only_the_objects_it_changes() {
    let state = mill_taken();
    assert!(saprolings(&state, P0).len() >= 1003);
    let _reference = engine::game::CastUndoReferenceCheck::enable();
    let before = engine::game::perf_counters::cast_undo_record_snapshot();
    let state = cast_sprout(state);
    let recorded = engine::game::perf_counters::cast_undo_record_snapshot().since(before);
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
        "reach: the cast re-offers the loop, at {:?}",
        state.waiting_for
    );
    assert!(
        recorded.reference_checks > 0 && recorded.values > 0,
        "reach: {recorded:?}"
    );
    assert!(recorded.objects <= 2 * recorded.values, "{recorded:?}");
}

/// One action of the Kiki-Jiki loop: with an empty stack P0 activates Kiki-Jiki, Kiki-Jiki copies
/// the nontoken Deceiver Exarch, each Exarch untaps Kiki-Jiki, and every other choice takes its
/// first answer.
fn kiki_beat(state: &mut GameState) {
    let who = state.waiting_for.acting_player().expect("an acting player");
    let actions = engine::ai_support::legal_actions_for_viewer(state, who).0;
    let named = |id: &ObjectId, name: &str| name_of(state, *id) == name;
    let chosen = if let WaitingFor::Priority { player } = state.waiting_for {
        (player == P0 && state.stack.is_empty())
            .then(|| {
                actions.iter().find(|action| {
                    matches!(action, GameAction::ActivateAbility { source_id, .. }
                        if named(source_id, "Kiki-Jiki, Mirror Breaker"))
                })
            })
            .flatten()
            .or_else(|| {
                actions
                    .iter()
                    .find(|action| matches!(action, GameAction::PassPriority))
            })
    } else {
        actions
            .iter()
            .find(|action| {
                matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                    if named(id, "Kiki-Jiki, Mirror Breaker"))
            })
            .or_else(|| {
                actions.iter().find(|action| {
                    matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                        if named(id, "Deceiver Exarch") && !state.objects[id].is_token)
                })
            })
            .or_else(|| actions.first())
    }
    .cloned()
    .unwrap_or_else(|| panic!("no action at {:?}", state.waiting_for));
    let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
    apply(state, actor, chosen).expect("the beat applies");
}

/// The mill dump with Kiki-Jiki, Mirror Breaker and Deceiver Exarch planted, driven to its offer.
fn kiki_exarch_offer() -> GameState {
    let mut state = mill_dump();
    plant(
        &mut state,
        P0,
        "Kiki-Jiki, Mirror Breaker",
        Zone::Battlefield,
    );
    plant(&mut state, P0, "Deceiver Exarch", Zone::Battlefield);
    assert!(
        drive_to_offer(&mut state, kiki_beat),
        "no offer: {:?}",
        state.waiting_for
    );
    state
}

fn exarch_copies(state: &GameState) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[*id].is_token && name_of(state, **id) == "Deceiver Exarch")
        .count()
}

/// CR 603.3b + CR 701.17b + CR 732.2a: Kiki-Jiki, Mirror Breaker ("{T}: Create a token that's a
/// copy of target nonlegendary creature you control, except it has haste. Sacrifice it at the
/// beginning of the next end step.") and Deceiver Exarch ("When this creature enters, choose one —
/// • Untap target permanent you control. …") beside the mill dump's Altar of the Brood: each
/// repetition makes a hasty Exarch whose entry untaps Kiki-Jiki, and Altar mills P3 a card, none
/// once P3's library is empty. P3's library end is the mill's own axis, so the offer keeps
/// `Fixed(1000)`, and the take batches its 1000 Exarchs.
#[test]
fn a_kiki_jiki_exarch_loop_beside_altar_of_the_brood_is_offered_and_taken() {
    let mut state = kiki_exarch_offer();
    let WaitingFor::LoopShortcut {
        proposer,
        schema,
        certificate,
        ..
    } = &state.waiting_for
    else {
        unreachable!("kiki_exarch_offer returned at an offer")
    };
    assert_eq!(*proposer, P0);
    assert_eq!(schema.iteration_count, IterationCount::Fixed(1000));
    assert_eq!(
        certificate.unbounded,
        [ResourceAxis::LibraryDelta(P3), ResourceAxis::TokensCreated]
    );
    assert_eq!(state.library_of(P3).len(), 76, "reach");
    let before = exarch_copies(&state);
    engine::game::perf_counters::reset_take_cost();
    take(&mut state, P0, 1000);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("a take record");
    assert!(record.applied > 0, "{record:?}");
    assert_eq!(
        (exarch_copies(&state) - before, state.library_of(P3).len()),
        (1000, 0)
    );
}

/// CR 603.3b + CR 732.1b: each repetition orders its new Exarch's and Altar's simultaneous
/// triggers, so the run's order memory grows one a repetition; a take of 120 applied in closed
/// form reaches the state performing every repetition reaches.
#[test]
fn a_kiki_jiki_exarch_take_batched_equals_the_take_performed() {
    let offer = kiki_exarch_offer();
    let mut batched = offer.clone();
    engine::game::perf_counters::reset_take_cost();
    take(&mut batched, P0, 120);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("a take record");
    assert!(record.applied > 0, "{record:?}");
    let mut performed = offer.clone();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take(&mut performed, P0, 120);
    }
    assert!(offer.library_of(P3).len() < 120, "reach: P3's library ends");
    assert_eq!(performed.library_of(P3).len(), 0, "reach");
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
}

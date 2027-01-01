//! CR 733.2a: the Niv-Mizzet turn-44, Magda turn-21, Sprout Swarm turn-20 and Altar of the Brood
//! mill boards, restored from their dumps, mint a loop shortcut at a P0 priority frame through
//! `apply()`, and the take delivers it.
//!
//! The Niv and Magda fixtures are `scripts/migrate-dump-fixture.sh` output from
//! `NivComboCuriosity.zip` and `Magdacombo.zip` (`--effect-kind DealDamage --deck-size
//! Exactly:100`, Magda also with `--additional-phase` set to the Seize the Day value
//! [`seize_the_day_phase`] parses); regenerating either means re-running that script, which gzips
//! its output. The Sprout Swarm and mill fixtures are current authoritative game-state exports
//! wrapped and gzipped as `jq -c '{gameState: .}' <export> | gzip -9 -n`; the mill fixture's
//! state then had `pending_unbounded_materialization` and `pending_materialization_count` removed.

use engine::game::object_reads::Reader;
use std::path::{Path, PathBuf};

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::analysis::repetition_delta::repetition_state_diff;
use engine::analysis::resource::ResourceAxis;
use engine::game::engine::apply;
use engine::game::scenario::GameRunner;
use engine::types::ability::TargetRef;
use engine::types::actions::{GameAction, ResolveAllScope};
use engine::types::events::GameEvent;
use engine::types::game_record::{DamageCount, TopCard};
use engine::types::game_state::{AutoPassRequest, GameState, PriorityPassingMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{JournalRetention, ResolvedRulesJournal};
use engine::types::zones::Zone;

use crate::committed_dump_walk::restore_committed;
use crate::fantastic_four_bounded_loop::MAX_SHORTCUT_CYCLES_MIRROR;
use crate::loop_shortcut_drain_boards::{committed_document, drive_one_beat};
use crate::mandatory_loop_draws::damage_rows;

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

/// CR 733.2a + CR 733.2b: the proposer declares `count` and every other player accepts.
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
            state.objects.get(id).is_some_and(|object| {
                object.name == "Treasure Token" && object.controller == controller
            })
        })
        .count()
}

/// CR 733.2a + CR 104.2a: Niv-Mizzet, Parun and the Firemind each ping on every draw, so P0 is
/// offered the loop at the count that takes every opponent's life, and wins.
#[test]
fn niv_board_offers_p0_the_derived_count_and_the_take_wins() {
    let mut state = niv();
    let walks = engine::game::perf_counters::defender_walk_runs();
    assert!(niv_offer(&mut state), "no offer at {:?}", state.waiting_for);
    assert_eq!(
        engine::game::perf_counters::defender_walk_runs() - walks,
        0,
        "a kept run that wins is not walked"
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
    assert_eq!(schema.iteration_count, IterationCount::Fixed(40));
    assert_eq!(*predicted_winner, Some(P0));

    take(&mut state, P0, 40);
    assert!(
        matches!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) }),
        "{:?}",
        state.waiting_for
    );
}

/// CR 733.2a + CR 604.2: a static that reads history ("This spell costs {2} less to cast as long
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

/// CR 733.2a: Magda's loop grows Treasures and loyalty with nothing falling, so it is offered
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
    // CR 733.1b: a fold skips token creation, so the fold check refuses this Treasure-making take.
    assert!(large.reappended > 0, "the fold check ran: {large:?}");
    assert_eq!(large.folded, 0, "{large:?}");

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

/// CR 733.1b: a Magda take applies repetitions it does not perform, and each one it applies keeps
/// only the journal read after it, so what the take holds beyond what it keeps does not grow with
/// the count.
#[test]
fn a_magda_take_holds_no_more_unkept_journal_at_50_repetitions_than_at_25() {
    let mut offer = magda();
    assert!(
        drive_to_offer(&mut offer, magda_beat),
        "no offer at {:?}",
        offer.waiting_for
    );
    let before = treasures(&offer, P0);
    let excess = |count: u32| {
        engine::game::perf_counters::reset();
        let (taken, _, record) = recorded_take(&offer, count);
        assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(treasures(&taken, P0), before + 4 * count as usize);
        let high = engine::game::perf_counters::batched_journal_high_water();
        assert!(high > 0, "{count}: a batched repetition committed");
        let kept = taken.resolved_rules_journal.entries().len();
        (high as i64 - kept as i64, record.applied)
    };
    let (at_25, applied_25) = excess(25);
    let (at_50, applied_50) = excess(50);
    assert!(
        applied_50 > applied_25 && applied_25 > 0,
        "applied {applied_25} then {applied_50}"
    );
    assert!(
        at_50 <= at_25,
        "held beyond kept: {at_25} at 25, {at_50} at 50"
    );
}

/// CR 733.1b: each repetition a Magda take applies keeps at most one settlement node, and the
/// journal the take leaves loads.
#[test]
fn a_magda_take_keeps_at_most_one_journal_node_a_repetition() {
    let mut offer = magda();
    assert!(
        drive_to_offer(&mut offer, magda_beat),
        "no offer at {:?}",
        offer.waiting_for
    );
    let before = treasures(&offer, P0);
    let nodes = |count: u32| {
        let (taken, _, record) = recorded_take(&offer, count);
        assert_eq!(taken.waiting_for, WaitingFor::Priority { player: P0 });
        assert_eq!(treasures(&taken, P0), before + 4 * count as usize);
        assert!(record.applied > 0, "{count}: the take applies a stretch");
        let journal = &taken.resolved_rules_journal;
        let reloaded: ResolvedRulesJournal =
            serde_json::from_value(serde_json::to_value(journal).expect("serializes"))
                .expect("the taken journal loads");
        assert_eq!(&reloaded, journal);
        journal.nodes().len()
    };
    let (at_25, at_50) = (nodes(25), nodes(50));
    assert!(
        at_50 <= at_25 + 25,
        "nodes kept: {at_25} at 25, {at_50} at 50"
    );
}

/// CR 733.2a + CR 733.2b: from `offer`, the proposer declares `count` and every other player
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

/// CR 733.1b + CR 733.2c: Niv's take of the offered 40 applies its certified stretches and reaches
/// the board, the record and the winner its repetitions performed one by one reach; each
/// opponent's departure is in a performed repetition, which records it. Both count the same damage,
/// every hit once.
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
    // CR 733.1b: an applied stretch's commands are retired as its performed repetitions' are.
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

    // The dump has no count, so it starts at the restore; `damage_dealt_this_turn` holds every hit.
    let restored = niv();
    assert!(restored.damage_tally.is_none());
    assert_eq!(performed.turn_number, restored.turn_number, "reach");
    let mut expected: Vec<(PlayerId, &str, u32)> = Vec::new();
    for hit in performed
        .damage_dealt_this_turn
        .iter()
        .skip(restored.damage_dealt_this_turn.len())
        .filter(|hit| matches!(hit.target, TargetRef::Player(player) if player != hit.source_controller))
    {
        let known = expected
            .iter_mut()
            .find(|(player, card, _)| (*player, *card) == (hit.source_controller, &hit.source_name));
        match known {
            Some((_, _, damage)) => *damage += hit.amount,
            None => expected.push((hit.source_controller, &hit.source_name, hit.amount)),
        }
    }
    let by_p0: u32 = expected
        .iter()
        .filter(|(player, ..)| *player == P0)
        .map(|(_, _, damage)| damage)
        .sum();
    assert!(
        by_p0 >= 40,
        "reach: a hit for each repetition: {expected:?}"
    );
    assert_eq!(damage_rows(&performed), expected);
    assert_eq!(damage_rows(&batched), expected);

    let best_of = |player: PlayerId| {
        expected
            .iter()
            .filter(|(of, ..)| *of == player)
            .copied()
            .reduce(|best, row| if row.2 > best.2 { row } else { best })
    };
    let top: Vec<(PlayerId, &str, u32)> =
        [P0, P1, P2, P3].into_iter().filter_map(best_of).collect();
    let record = batched.game_record.get().as_ref().expect("the game ended");
    let game = record.finished.last().expect("the game ended");
    let shown = |card: &TopCard| (card.player, card.card.name.clone(), card.damage);
    assert_eq!(
        game.top_cards.iter().map(shown).collect::<Vec<_>>(),
        top.iter()
            .map(|(player, card, damage)| (*player, card.to_string(), *damage))
            .collect::<Vec<_>>()
    );
    assert_eq!(game.headline_card.as_ref(), game.top_cards.first());
    assert_eq!(
        game.damage_count,
        DamageCount::Partial,
        "the dump is older than the count"
    );

    // A loser's final blow is the one ping of the repetition that is played out, not the sum.
    let out: Vec<_> = game
        .departures
        .iter()
        .flat_map(|departure| &departure.players)
        .collect();
    assert_eq!(out.len(), 3, "reach");
    let hits = &performed.damage_dealt_this_turn;
    let new_hits = hits.len() - restored.damage_dealt_this_turn.len();
    for loser in out {
        let blow = loser.final_blow.as_ref().expect("one ping kills");
        let last_ping = hits
            .iter()
            .rev()
            .take(new_hits)
            .find(|hit| hit.target == TargetRef::Player(loser.player))
            .expect("the played-out take hit this player");
        assert_eq!((last_ping.source_controller, last_ping.amount), (P0, 1));
        assert_eq!(blow.card.name, last_ping.source_name, "{:?}", loser.player);
        assert_eq!(
            (blow.controller, blow.amount, blow.taken_by),
            (P0, 1, Some(loser.player))
        );
    }
    let played = performed
        .game_record
        .get()
        .as_ref()
        .expect("the game ended");
    assert_eq!(played.finished.last(), Some(game));
    assert_eq!(batched.loss_notes.get(), performed.loss_notes.get());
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

/// CR 733.2a + CR 800.4a: a declared performance from Niv's offer reaches, on the published pins,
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

/// CR 733.2a: each Niv repetition (a draw, Niv's 1 damage to P1, Curiosity's stored Accept, the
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

/// CR 733.2a: each Magda repetition (Dwarves tapped, a Treasure per tap plus Xorn's extra)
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

/// CR 733.2a + CR 121.1: Niv's measured delta, applied from the third repetition's start,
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

/// CR 733.2a + CR 111.1: Magda's measured delta, applied three times from the third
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
        .find(|id| {
            state
                .objects
                .get(id)
                .is_some_and(|o| o.name == "Treasure Token")
        })
        .expect("a Treasure")
}

/// CR 733.2a: a write no journal entry records leaves the measured repetitions unreproduced, so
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

/// CR 733.2a: condition 1 refuses a minted id off its stride, an amount no leaf predicts and a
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

/// CR 733.2a: Niv's first take repetition's slice, with one recorded removal's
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
            state.objects.get(id).is_some_and(|object| {
                object.card_types.subtypes.iter().any(|s| s == "Saproling")
                    && object.controller == controller
            })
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

/// CR 117.1a + CR 117.3b + CR 733.2a: in P2's upkeep P0 casts Sprout Swarm with buyback,
/// convoking a Saproling for {G} (Witherbloom's affinity takes the generic to {0}); after it
/// resolves P2 and P3 pass, and P0 is offered the loop with six Saprolings.
fn sprout_upkeep_offer(state: GameState) -> GameState {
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
    assert_eq!(
        certificate.unbounded,
        vec![ResourceAxis::TokensCreated, ResourceAxis::Casts]
    );
    assert_eq!(saprolings(&state, P0).len(), 6);
    state
}

/// CR 733.2c + CR 117.3b + CR 702.27a: a take of `count` from the offer makes `count` more
/// Saprolings, returns Sprout Swarm to P0's hand each time, and ends where the active player,
/// P2, has priority in P2's upkeep; the state there.
fn assert_sprout_upkeep_take(save: GameState, count: u32) -> GameState {
    let mut state = sprout_upkeep_offer(save);
    apply(
        &mut state,
        P0,
        GameAction::DeclareShortcut {
            count: IterationCount::Fixed(count),
            template: None,
        },
    )
    .expect("the declaration is accepted");
    // CR 733.2b: responders go in turn order after the proposer, not after the active player.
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
    state
}

#[test]
fn sprout_swarm_in_another_players_upkeep_takes_five() {
    assert_sprout_upkeep_take(sprout_upkeep(), 5);
}

#[test]
fn sprout_swarm_in_another_players_upkeep_takes_the_offered_count() {
    assert_sprout_upkeep_take(sprout_upkeep(), MAX_SHORTCUT_CYCLES_MIRROR);
}

/// CR 733.2a + CR 500.5: the take of five shows P0's loop — its Tokens badge and its tapped
/// Saprolings as the pile — until P2's upkeep ends, and then every ∞ display on the dump is gone,
/// the mark the save carried included. The pile is the class that the take makes, so the save's own
/// Saprolings are in it only under the name that new ones have (CR 111.4).
#[test]
fn sprout_upkeep_take_announces_the_loop_until_the_step_ends() {
    use engine::game::derived_views::{derive_views, UnboundedFamily, UnboundedFamilyView};

    let older_names = assert_sprout_upkeep_take(sprout_upkeep(), 5);
    assert_eq!(derive_views(&older_names, Some(P0)).unbounded_pile.len(), 5);

    let save = crate::combo_infinite_pile::with_saprolings_named_now(sprout_upkeep());
    let mut state = assert_sprout_upkeep_take(save, 5);
    let views = derive_views(&state, Some(P0));
    assert_eq!(views.unbounded_pile.len(), 10);
    assert!(views.unbounded_families.contains(&UnboundedFamilyView {
        player: P0,
        family: UnboundedFamily::Tokens,
    }));
    for _ in 0..8 {
        if state.phase != Phase::Upkeep {
            break;
        }
        let who = state.waiting_for.acting_player().expect("an acting player");
        apply(&mut state, who, GameAction::PassPriority).expect("the pass applies");
    }
    assert_ne!(state.phase, Phase::Upkeep, "reach: P2's upkeep ended");
    let views = derive_views(&state, Some(P0));
    assert!(views.unbounded_pile.is_empty());
    assert!(views.unbounded_families.is_empty());
    assert!(views.unbounded_resources.is_empty());
    assert_eq!(saprolings(&state, P0).len(), 11);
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

/// CR 733.2a: P0 casts Sprout Swarm until the loop is offered.
fn mill_offer(mut state: GameState) -> GameState {
    for _ in 0..8 {
        state = cast_sprout(state);
        if matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }) {
            return state;
        }
    }
    panic!("no offer at {:?}", state.waiting_for);
}

/// One action after the take: every priority passes and P0 declares no attackers.
fn mill_step(state: &mut GameState) {
    let who = state.waiting_for.acting_player().expect("an acting player");
    let action = match &state.waiting_for {
        WaitingFor::Priority { .. } => GameAction::PassPriority,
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
fn mill_play_out(state: &mut GameState) {
    for _ in 0..10_000 {
        if matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return;
        }
        mill_step(state);
    }
    panic!("the game did not end: {:?}", state.waiting_for);
}

/// The mill dump after P0's take of 1000 from the offer.
fn mill_taken() -> GameState {
    let mut state = mill_offer(mill_dump());
    take(&mut state, P0, 1000);
    state
}

/// P3's life.
fn p3_life(state: &GameState) -> i32 {
    state.players[3].life
}

/// CR 701.17a + CR 701.17b + CR 704.5a + CR 733.2a: each Sprout Swarm makes one Saproling, whose
/// entry makes Altar mill P3 a card, so P0 is offered 1000 repetitions growing its tokens and
/// shrinking P3's library. Taken, the 1000 Saprolings mill P3's 77 cards and no more; Throne
/// makes P3 lose a life for each of P0's 1003 tapped creatures at P0's end step, so P0 wins with
/// P3 at −993.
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
    mill_play_out(&mut state);
    assert_eq!(state.waiting_for, WaitingFor::GameOver { winner: Some(P0) });
    assert_eq!(p3_life(&state), -993);
}

/// CR 733.2c: the take of 1000 on the mill dump reaches an empty stack within 3 s of the accept
/// in `server-release`, with 1003 Saprolings on P0's board. Regenerate with `cargo test --profile
/// server-release -p phase-engine --features test-support --test integration -- --ignored --exact
/// loop_shortcut_real_dumps::mill_dump_take_of_1000_empties_the_stack_in_release_budget
/// --nocapture`.
#[test]
#[ignore = "a server-release measurement; see the doc comment"]
fn mill_dump_take_of_1000_empties_the_stack_in_release_budget() {
    let mut state = mill_offer(mill_dump());
    let started = std::time::Instant::now();
    take(&mut state, P0, 1000);
    while !state.stack.is_empty() {
        mill_step(&mut state);
    }
    let secs = started.elapsed().as_secs_f64();
    println!("take_to_empty_stack_secs={secs:.3}");
    assert_eq!(saprolings(&state, P0).len(), 1003);
    assert!(
        secs <= 3.0,
        "the take reached an empty stack in {secs:.3} s"
    );
}

/// CR 733.5: after the take, P0's pass on the empty stack of the 1003-Saproling board names no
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
    mill_step(&mut state);
    assert_eq!(
        engine::analysis::resource::loop_detect_cost().mandatory_calls,
        0
    );
}

/// CR 734.1: each cast's undo is recorded from the journal entries the cast appends, and equals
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

/// CR 734.1: on the 1003-Saproling board, P0's next Sprout Swarm records its undo from the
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

/// CR 603.3b + CR 701.17b + CR 733.2a: Kiki-Jiki, Mirror Breaker ("{T}: Create a token that's a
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

/// CR 603.3b + CR 733.1b: each repetition orders its new Exarch's and Altar's simultaneous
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

/// Verbatim card-data Oracle text; the integration fixture lacks both cards.
const STALACTITE_STALKER: &str = "Menace\nAt the beginning of your end step, if you descended this turn, put a +1/+1 counter on this creature. (You descended if a permanent card was put into your graveyard from anywhere.)\n{2}{B}, Sacrifice this creature: Target creature gets -X/-X until end of turn, where X is this creature's power.";
const MESMERIC_ORB: &str =
    "Whenever a permanent becomes untapped, that permanent's controller mills a card.";

/// A permanent on `owner`'s battlefield built from its Oracle text, carrying the one trigger the
/// text parses to; `pt` is a creature's printed power and toughness.
fn graft_trigger_permanent(
    state: &mut GameState,
    owner: PlayerId,
    (name, oracle): (&str, &str),
    core: engine::types::card_type::CoreType,
    pt: Option<(i32, i32)>,
) -> ObjectId {
    let parsed = engine::parser::parse_oracle_text(oracle, name, &[], &[core.to_string()], &[]);
    assert_eq!(
        parsed.triggers.len(),
        1,
        "fixture pin: {name}'s one trigger"
    );
    let id = engine::game::zones::create_object(
        state,
        engine::types::identifiers::CardId(state.next_object_id),
        owner,
        name.to_string(),
        Zone::Battlefield,
    );
    let object = state.objects.get_mut(&id).expect("just created");
    object.card_types.core_types = vec![core];
    object.base_card_types = object.card_types.clone();
    if let Some((power, toughness)) = pt {
        object.set_power(Some(power));
        object.set_toughness(Some(toughness));
        object.set_copiable_base_power(Some(power));
        object.set_copiable_base_toughness(Some(toughness));
    }
    object.push_printed_trigger(parsed.triggers[0].clone());
    id
}

/// The Kiki-Jiki board beside Stalactite Stalker and Mesmeric Orb, P0's library led by its
/// nonpermanent cards with Woodland Cemetery at index 3, driven to its offer; with Stalker and
/// the Cemetery.
fn stalker_offer() -> (GameState, ObjectId, ObjectId) {
    use engine::types::card_type::CoreType;
    let mut state = mill_dump();
    plant(
        &mut state,
        P0,
        "Kiki-Jiki, Mirror Breaker",
        Zone::Battlefield,
    );
    plant(&mut state, P0, "Deceiver Exarch", Zone::Battlefield);
    let stalker = graft_trigger_permanent(
        &mut state,
        P0,
        ("Stalactite Stalker", STALACTITE_STALKER),
        CoreType::Creature,
        Some((1, 1)),
    );
    graft_trigger_permanent(
        &mut state,
        P0,
        ("Mesmeric Orb", MESMERIC_ORB),
        CoreType::Artifact,
        None,
    );
    let is_permanent = |id: &ObjectId| {
        state.objects[id]
            .card_types
            .core_types
            .iter()
            .any(|core| core.is_permanent_type())
    };
    let mut library: Vec<ObjectId> = state.library_of(P0).iter().copied().collect();
    library.sort_by_key(is_permanent);
    let at = library
        .iter()
        .position(|id| name_of(&state, *id) == "Woodland Cemetery")
        .expect("Woodland Cemetery in P0's library");
    let cemetery = library.remove(at);
    library.insert(3, cemetery);
    let player = state
        .players
        .iter_mut()
        .find(|player| player.id == P0)
        .expect("P0");
    player.library = library.into_iter().collect();
    assert!(
        drive_to_offer(&mut state, kiki_beat),
        "no offer: {:?}",
        state.waiting_for
    );
    (state, stalker, cemetery)
}

fn descended(state: &GameState, seat: PlayerId) -> bool {
    state
        .players
        .iter()
        .any(|player| player.id == seat && player.descended_this_turn)
}

/// Plays on to the game's end, ordering Stalactite Stalker's end-step trigger to resolve first
/// (CR 603.3b); Stalker's +1/+1 counters then.
fn stalker_counters_at_game_end(state: &mut GameState, stalker: ObjectId) -> u32 {
    use engine::types::counter::CounterType;
    for _ in 0..10_000 {
        match &state.waiting_for {
            WaitingFor::GameOver { .. } => {
                return state.objects[&stalker]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0);
            }
            WaitingFor::OrderTriggers { player, triggers } => {
                let player = *player;
                let (mut order, stalkers): (Vec<usize>, Vec<usize>) =
                    (0..triggers.len()).partition(|&at| triggers[at].source_id != stalker);
                order.extend(stalkers);
                let actor =
                    engine::game::turn_control::authorized_submitter_for_player(state, player);
                apply(state, actor, GameAction::OrderTriggers { order })
                    .expect("the order applies");
            }
            _ => mill_step(state),
        }
    }
    panic!("the game did not end: {:?}", state.waiting_for);
}

/// CR 700.11 + CR 701.17a + CR 733.1b: beside the Kiki-Jiki loop, Mesmeric Orb mills P0 a card
/// on each untap of Kiki-Jiki, and a take of 10 mills Woodland Cemetery, a permanent card
/// (CR 110.4), so P0 has descended whether the repetition milling it is applied or performed,
/// and Stalactite Stalker's intervening "if" (CR 603.4) gives it a counter at P0's end step.
#[test]
fn a_permanent_card_milled_in_a_batched_take_counts_as_descending() {
    let (offer, stalker, cemetery) = stalker_offer();
    assert!(!descended(&offer, P0), "reach: P0 has not descended");
    assert_eq!(offer.objects[&cemetery].zone, Zone::Library, "reach");
    let mut batched = offer.clone();
    engine::game::perf_counters::reset_take_cost();
    take(&mut batched, P0, 10);
    let records = engine::game::perf_counters::take_cost_records();
    let record = records.last().expect("a take record");
    assert!(record.applied > 0, "reach: {record:?}");
    let mut performed = offer.clone();
    {
        let _every = engine::game::period_batch::PerformEveryRepetition::enter();
        take(&mut performed, P0, 10);
    }
    for (leg, state) in [("batched", &batched), ("performed", &performed)] {
        assert_eq!(state.objects[&cemetery].zone, Zone::Graveyard, "{leg}");
        assert!(descended(state, P0), "{leg}");
    }
    assert_eq!(repetition_state_diff(&batched, &performed), vec![]);
    for (leg, mut state) in [("batched", batched), ("performed", performed)] {
        assert_eq!(
            stalker_counters_at_game_end(&mut state, stalker),
            1,
            "{leg}"
        );
    }
}

/// The window board (four seats at 40) with Kiki-Jiki, Mirror Breaker, Deceiver Exarch and
/// `extra` planted on P0's battlefield, driven to its offer.
fn window_kiki_offer(extra: &[&str]) -> GameState {
    let mut state = restore_committed(&fixture("combo_infinite_pile_4p_offer.json.gz"))
        .expect("restore the window board");
    for name in ["Kiki-Jiki, Mirror Breaker", "Deceiver Exarch"]
        .iter()
        .chain(extra)
    {
        plant(&mut state, P0, name, Zone::Battlefield);
    }
    assert!(
        drive_to_offer(&mut state, kiki_beat),
        "no offer: {:?}",
        state.waiting_for
    );
    state
}

fn exarch_copy_ids(state: &GameState) -> std::collections::BTreeSet<ObjectId> {
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && name_of(state, *id) == "Deceiver Exarch")
        .collect()
}

/// The object a delayed sacrifice on the stack refers to.
fn referent(state: &GameState, entry: ObjectId) -> Option<ObjectId> {
    let entry = state.stack.iter().find(|candidate| candidate.id == entry)?;
    entry
        .ability()?
        .targets
        .iter()
        .find_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
}

/// A take's run at P0's end step: the board at the order prompt, the copies the take made, and
/// the copy the observed span made before the offer.
#[derive(Clone)]
struct TakenRunBoard {
    state: GameState,
    take_copies: std::collections::BTreeSet<ObjectId>,
    pre_take_copy: ObjectId,
}

/// CR 603.7a + CR 733.2c: takes `count` repetitions of the Kiki-Jiki loop on the window board and
/// passes to P0's end step, where every copy's delayed sacrifice triggers.
fn kiki_run_at_end_step(extra: &[&str], count: u32) -> TakenRunBoard {
    let mut state = window_kiki_offer(extra);
    let before = exarch_copy_ids(&state);
    let [pre_take_copy] = before.iter().copied().collect::<Vec<_>>()[..] else {
        panic!("reach: the observed span made one copy, got {before:?}")
    };
    take(&mut state, P0, count);
    let take_copies: std::collections::BTreeSet<_> = exarch_copy_ids(&state)
        .difference(&before)
        .copied()
        .collect();
    assert_eq!(
        take_copies.len(),
        count as usize,
        "reach: the take delivered"
    );
    for _ in 0..200 {
        match &state.waiting_for {
            WaitingFor::OrderTriggers { player, .. } if *player == P0 => {
                assert_eq!(state.phase, Phase::End);
                return TakenRunBoard {
                    state,
                    take_copies,
                    pre_take_copy,
                };
            }
            _ => mill_step(&mut state),
        }
    }
    panic!("no end-step order prompt: {:?}", state.waiting_for);
}

impl TakenRunBoard {
    /// CR 603.3b: P0 orders the delayed sacrifices, placing the pre-take one `pre_take_at`
    /// entries from the bottom and the take's in their pending order, and returns the take's
    /// entries, top first, and the pre-take entry.
    fn order(&mut self, pre_take_at: usize) -> (Vec<ObjectId>, ObjectId) {
        let pending = &self
            .state
            .pending_trigger_order
            .as_ref()
            .expect("an ordering pass")
            .groups
            .iter()
            .find(|group| !group.ordered)
            .expect("P0's group")
            .triggers;
        let pre_take = pending
            .iter()
            .position(|trigger| {
                trigger.pending.ability.targets == [TargetRef::Object(self.pre_take_copy)]
            })
            .expect("the pre-take sacrifice is pending");
        let mut order: Vec<usize> = (0..pending.len()).filter(|i| *i != pre_take).collect();
        order.insert(pre_take_at, pre_take);
        apply(&mut self.state, P0, GameAction::OrderTriggers { order }).expect("P0 orders");
        let mut members = Vec::new();
        let mut pre_take = None;
        for entry in self.state.stack.iter().rev() {
            match referent(&self.state, entry.id) {
                Some(copy) if self.take_copies.contains(&copy) => members.push(entry.id),
                Some(copy) if copy == self.pre_take_copy => pre_take = Some(entry.id),
                other => panic!("an entry outside the run: {other:?}"),
            }
        }
        (
            members,
            pre_take.expect("the pre-take sacrifice is on the stack"),
        )
    }
}

/// Every seat's priority waits whose top is in `tops`, and the events of every action, through
/// the stack's drain; `hook` sees each wait first and may answer it instead of a pass.
fn drain_counting(
    state: &mut GameState,
    tops: &std::collections::BTreeSet<ObjectId>,
    mut hook: impl FnMut(&mut GameState) -> Option<(PlayerId, GameAction)>,
) -> (std::collections::BTreeMap<PlayerId, usize>, Vec<GameEvent>) {
    let mut waits = std::collections::BTreeMap::new();
    let mut events = Vec::new();
    for _ in 0..4_000 {
        if state.stack.is_empty() || matches!(state.waiting_for, WaitingFor::GameOver { .. }) {
            return (waits, events);
        }
        let WaitingFor::Priority { player } = state.waiting_for else {
            panic!("unexpected prompt {:?}", state.waiting_for);
        };
        if state.stack.back().is_some_and(|top| tops.contains(&top.id)) {
            *waits.entry(player).or_insert(0) += 1;
        }
        let (actor, action) = hook(state).unwrap_or_else(|| {
            (
                engine::game::turn_control::authorized_submitter_for_player(state, player),
                GameAction::PassPriority,
            )
        });
        events.extend(
            apply(state, actor, action)
                .expect("the action applies")
                .events,
        );
    }
    panic!("the stack did not drain");
}

fn per_seat(counts: [usize; 4]) -> std::collections::BTreeMap<PlayerId, usize> {
    [P0, P1, P2, P3].into_iter().zip(counts).collect()
}

/// Equal events less `PriorityPassed`, and equal serialized states with the journal's prompt
/// transitions and ordinals masked.
fn assert_parity(row: &str, a: &(GameState, Vec<GameEvent>), b: &(GameState, Vec<GameEvent>)) {
    let passes = |events: &[GameEvent]| -> Vec<GameEvent> {
        events
            .iter()
            .filter(|event| !matches!(event, GameEvent::PriorityPassed { .. }))
            .cloned()
            .collect()
    };
    assert_eq!(passes(&a.1), passes(&b.1), "{row}: events differ");
    let a_state = crate::support::state_modulo_journal_ordinals(&a.0);
    let b_state = crate::support::state_modulo_journal_ordinals(&b.0);
    let (a_map, b_map) = (a_state.as_object().unwrap(), b_state.as_object().unwrap());
    let differing: std::collections::BTreeSet<&String> = a_map
        .keys()
        .chain(b_map.keys())
        .filter(|key| a_map.get(key.as_str()) != b_map.get(key.as_str()))
        .collect();
    assert!(
        differing.is_empty(),
        "{row}: states differ in {differing:?}"
    );
}

/// CR 603.7c: a member whose targets are not its own referent is a different key, so the run's
/// key admits only the members above it. No printed card's trigger left after a take carries
/// this shape (Kiki-Jiki's delayed sacrifice has no target); the nearest printed card is Altar
/// of the Brood ("Whenever another permanent you control enters, each opponent mills a card."),
/// whose flood the take no longer leaves.
fn add_player_target(state: &mut GameState, entry: ObjectId) {
    let index = state
        .stack
        .iter()
        .position(|candidate| candidate.id == entry)
        .expect("the member is on the stack");
    let Some(engine::types::game_state::StackEntry {
        kind: engine::types::game_state::StackEntryKind::TriggeredAbility { ability, .. },
        ..
    }) = state.stack.get_mut(index)
    else {
        panic!("the member is a triggered ability");
    };
    ability.targets.push(TargetRef::Player(P1));
}

/// CR 117.3d: P0 presses Resolve All (the client's `BeginResolveAll` with scope `Own`), committing
/// to pass its own windows until the entries on the stack resolve.
fn resolve_all(state: &mut GameState) -> Vec<GameEvent> {
    apply(
        state,
        P0,
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
    )
    .expect("P0 presses Resolve All")
    .events
}

/// The sacrifices ordered at P0's end step, with Boomerang ("Return target permanent to its
/// owner's hand.") in P1's hand and `islands` Islands on P1's battlefield. Returns the board,
/// Boomerang, P0's Deceiver Exarch and the take's entries, top first.
fn boomerang_board(islands: usize) -> (TakenRunBoard, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut board = kiki_run_at_end_step(&[], 60);
    let boomerang = plant(&mut board.state, P1, "Boomerang", Zone::Hand);
    for _ in 0..islands {
        plant(&mut board.state, P1, "Island", Zone::Battlefield);
    }
    let exarch = board
        .state
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            !board.state.objects[id].is_token && name_of(&board.state, *id) == "Deceiver Exarch"
        })
        .expect("P0's Deceiver Exarch");
    let (members, _) = board.order(0);
    (board, boomerang, exarch, members)
}

/// Drains the stack as `drain_counting` does, P1 casting Boomerang at P0's Deceiver Exarch at its
/// window over the 30th member. Returns which of P1's windows the cast came at, whether Deceiver
/// Exarch ended in its owner's hand, and the waits.
fn drain_casting_boomerang_at_the_30th(
    state: &mut GameState,
    members: &[ObjectId],
    boomerang: ObjectId,
    exarch: ObjectId,
) -> (
    Option<usize>,
    bool,
    std::collections::BTreeMap<PlayerId, usize>,
) {
    let tops: std::collections::BTreeSet<_> = members.iter().copied().collect();
    let thirtieth = members[29];
    let mut p1_windows = 0;
    let mut cast_at = None;
    let (waits, _) = drain_counting(state, &tops, |state| {
        let top = state.stack.back().map(|entry| entry.id);
        if state.waiting_for != (WaitingFor::Priority { player: P1 })
            || !top.is_some_and(|id| tops.contains(&id))
        {
            return None;
        }
        p1_windows += 1;
        if cast_at.is_some() || top != Some(thirtieth) {
            return None;
        }
        cast_at = Some(p1_windows);
        let mut runner = GameRunner::from_state(state.clone());
        runner.cast(boomerang).target_object(exarch).commit();
        *state = runner.state().clone();
        Some((P1, GameAction::PassPriority))
    });
    (cast_at, deceiver_exarch_in_hand(state), waits)
}

/// CR 733.2c + CR 117.4 + CR 117.1a: P0's take of 60 Kiki-Jiki, Mirror Breaker repetitions ("{T}:
/// Create a token that's a copy of target nonlegendary creature you control, except it has haste.
/// Sacrifice it at the beginning of the next end step.") ends at the priority the last Deceiver
/// Exarch untap leaves, so each end-step sacrifice resolves only after all four seats pass. P1
/// holds a window over every member and casts Boomerang at its window over the 30th, before P2's
/// and P3's, returning P0's Deceiver Exarch; once Boomerang resolves, all four seats pass over the
/// 30th (CR 117.3b).
#[test]
fn a_seat_that_accepted_only_the_copy_loop_casts_boomerang_at_a_middle_sacrifice() {
    let (mut board, boomerang, exarch, members) = boomerang_board(2);
    assert_eq!(
        drain_casting_boomerang_at_the_30th(&mut board.state, &members, boomerang, exarch),
        (Some(30), true, per_seat([61, 61, 60, 60])),
        "P1 casts at its window over the 30th sacrifice and Boomerang resolves"
    );
    assert_eq!(board.state.waiting_for, WaitingFor::Priority { player: P0 });
}

/// CR 117.3d + CR 117.4: P0's Resolve All, pressed at its window over the first sacrifice or sent
/// as its UntilStackEmpty request, passes P0's windows only. P1, who can cast Boomerang, holds its
/// window over each member and casts at the 30th. Boomerang is outside the entries P0 committed
/// to, so P0's run ends there, and all four seats then pass over members 30 to 60.
#[test]
fn a_seat_holding_boomerang_keeps_its_windows_under_another_seats_resolve_all() {
    let presses = [
        GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        },
        GameAction::SetAutoPass {
            mode: AutoPassRequest::UntilStackEmpty,
        },
    ];
    let outcomes = presses.map(|press| {
        let (mut board, boomerang, exarch, members) = boomerang_board(2);
        apply(&mut board.state, P0, press.clone()).expect("P0 presses Resolve All");
        assert_eq!(
            board
                .state
                .stack_resolution_session
                .as_ref()
                .map(|session| session.representatives.clone()),
            Some(std::collections::BTreeSet::from([P0])),
            "reach: {press:?} installs P0's own session"
        );
        drain_casting_boomerang_at_the_30th(&mut board.state, &members, boomerang, exarch)
    });
    assert_eq!(
        outcomes,
        [
            (Some(30), true, per_seat([31, 61, 31, 31])),
            (Some(30), true, per_seat([31, 61, 31, 31]))
        ]
    );
}

/// CR 117.3d: under P0's Resolve All, P1 holding Boomerang without the {U}{U} to cast it has
/// nothing to do, and P1 on a standing AutoPass with the mana passes every window, so neither
/// holds a window and the 61 sacrifices resolve in one boundary.
#[test]
fn a_seat_with_nothing_to_do_or_a_standing_auto_pass_is_batched_through_resolve_all() {
    for (islands, mode) in [
        (0, PriorityPassingMode::Standard),
        (2, PriorityPassingMode::AutoPass),
    ] {
        let (mut board, boomerang, _, _) = boomerang_board(islands);
        let pick = GameAction::pick_priority_passing_mode(&board.state, P1, mode);
        apply(&mut board.state, P1, pick).expect("P1 sets its passing mode");
        engine::game::perf_counters::reset();
        resolve_all(&mut board.state);
        let counters = engine::game::perf_counters::snapshot();
        assert_eq!(
            (
                counters.stack_batch_plans,
                counters.stack_batched_entries,
                board.state.stack.len(),
                board.state.objects[&boomerang].zone
            ),
            (1, 61, 0, Zone::Hand),
            "{islands} Islands, {mode:?}"
        );
    }
}

/// Two-Headed Giant (P0 and P1 one team, P2 and P3 the other) in P0's team's main phase: P0
/// controls Kiki-Jiki, Mirror Breaker and Deceiver Exarch and makes three hasty Exarch copies,
/// then passes to the end step, where each copy's "Sacrifice it at the beginning of the next end
/// step." triggers. The first two copies untap Kiki-Jiki; the last untaps Kiki-Jiki when
/// `last_untaps_kiki`, else the original Deceiver Exarch. `seat` holds Boomerang and `islands`
/// Islands. Returns the board at P0's priority over the sacrifices, Boomerang, and the
/// sacrifices, top first.
fn two_headed_giant_sacrifices(
    seat: PlayerId,
    islands: usize,
    last_untaps_kiki: bool,
) -> (GameState, ObjectId, Vec<ObjectId>) {
    use engine::game::scenario_db::GameScenarioDbExt;
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = engine::game::scenario::GameScenario::new_with_format(
        engine::types::format::FormatConfig::two_headed_giant(),
        4,
        42,
    );
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Deceiver Exarch", Zone::Battlefield, db);
    let boomerang = scenario.add_real_card(seat, "Boomerang", Zone::Hand, db);
    for _ in 0..islands {
        scenario.add_real_card(seat, "Island", Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P0;
    state.priority_player = P0;
    state.waiting_for = WaitingFor::Priority { player: P0 };
    let mut state = runner.state().clone();
    for _ in 0..600 {
        match &state.waiting_for {
            WaitingFor::OrderTriggers { triggers, player }
                if *player == P0 && state.phase == Phase::End =>
            {
                let order = (0..triggers.len()).collect();
                apply(&mut state, P0, GameAction::OrderTriggers { order })
                    .expect("P0 orders the sacrifices");
            }
            WaitingFor::Priority { player: P0 }
                if state.phase == Phase::End && state.stack.len() >= 2 =>
            {
                let members: Vec<ObjectId> = state.stack.iter().rev().map(|e| e.id).collect();
                return (state, boomerang, members);
            }
            _ if state.phase == Phase::PreCombatMain
                && (exarch_copies(&state) < 3 || !state.stack.is_empty()) =>
            {
                if last_untaps_kiki || !untap_the_original_exarch(&mut state) {
                    kiki_beat(&mut state);
                }
            }
            _ => mill_step(&mut state),
        }
    }
    panic!("no end-step sacrifices: {:?}", state.waiting_for);
}

/// Once three copies exist, an Exarch copy's "Untap target permanent you control." targets the
/// original, nontoken Deceiver Exarch. Returns whether it applied.
fn untap_the_original_exarch(state: &mut GameState) -> bool {
    if matches!(state.waiting_for, WaitingFor::Priority { .. }) || exarch_copies(state) < 3 {
        return false;
    }
    let who = state.waiting_for.acting_player().expect("an acting player");
    let actions = engine::ai_support::legal_actions_for_viewer(state, who).0;
    let Some(action) = actions.into_iter().find(|action| {
        matches!(action, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
            if name_of(state, *id) == "Deceiver Exarch" && !state.objects[id].is_token)
    }) else {
        return false;
    };
    let actor = engine::game::turn_control::authorized_submitter_for_player(state, who);
    apply(state, actor, action).expect("the last copy untaps the Exarch");
    true
}

/// What a drain under P0's Resolve All showed: the sacrifice `seat` cast Boomerang over,
/// Boomerang's zone, the batch counters, each seat's windows over a later sacrifice, and whether
/// Kiki-Jiki was tapped at the end step.
type TeamDrain = (Option<usize>, Zone, u64, u64, [usize; 4], bool);

/// P0 presses Resolve All over the first sacrifice and P1, P2 and P3 pass it, P1 under `p1_mode`;
/// the stack then drains, `seat` casting Boomerang at P0's Kiki-Jiki at its first window over a
/// later sacrifice when it has Islands.
fn drain_under_resolve_all(
    seat: PlayerId,
    islands: usize,
    p1_mode: PriorityPassingMode,
    last_untaps_kiki: bool,
) -> TeamDrain {
    let (mut state, boomerang, members) =
        two_headed_giant_sacrifices(seat, islands, last_untaps_kiki);
    let kiki = state
        .battlefield
        .iter()
        .copied()
        .find(|id| name_of(&state, *id) == "Kiki-Jiki, Mirror Breaker")
        .expect("Kiki-Jiki");
    let kiki_tapped = state.objects[&kiki].tapped;
    let pick = GameAction::pick_priority_passing_mode(&state, P1, p1_mode);
    apply(&mut state, P1, pick).expect("P1 sets its passing mode");
    engine::game::perf_counters::reset();
    resolve_all(&mut state);
    for passer in [P1, P2, P3] {
        if state.waiting_for == (WaitingFor::Priority { player: passer }) {
            apply(&mut state, passer, GameAction::PassPriority).expect("the first pass applies");
        }
    }
    let mut cast_at = None;
    let mut windows = [0usize; 4];
    for _ in 0..400 {
        let WaitingFor::Priority { player } = state.waiting_for else {
            break;
        };
        let Some(top) = state.stack.back().map(|entry| entry.id) else {
            break;
        };
        if let Some(at) = members[1..].iter().position(|m| *m == top) {
            windows[player.0 as usize] += 1;
            if player == seat && cast_at.is_none() && islands > 0 {
                cast_at = Some(at + 1);
                let mut runner = GameRunner::from_state(state.clone());
                runner.cast(boomerang).target_object(kiki).commit();
                state = runner.state().clone();
                continue;
            }
        }
        let actor = engine::game::turn_control::authorized_submitter_for_player(&state, player);
        apply(&mut state, actor, GameAction::PassPriority).expect("the pass applies");
    }
    let counters = engine::game::perf_counters::snapshot();
    (
        cast_at,
        state.objects[&boomerang].zone,
        counters.stack_batch_plans,
        counters.stack_batched_entries,
        windows,
        kiki_tapped,
    )
}

/// CR 805.5a + CR 805.5b + CR 117.3d: under P0's Resolve All over Kiki-Jiki, Mirror Breaker's
/// sacrifices ("{T}: Create a token that's a copy of target nonlegendary creature you control,
/// except it has haste. Sacrifice it at the beginning of the next end step."), a member of either
/// team holding Boomerang ("Return target permanent to its owner's hand.") and two Islands casts
/// it at its window over the second sacrifice, P0's teammate P1 included. With P1 on a standing
/// AutoPass, or with Kiki-Jiki left tapped so no seat has a meaningful action, every team passes
/// and the three sacrifices batch; with Kiki-Jiki untapped, P1 holds as its team can act.
#[test]
fn two_headed_giant_teammates_keep_their_windows_over_delayed_sacrifices() {
    use PriorityPassingMode::{AutoPass, Standard};
    let cast = |seat| {
        let (cast_at, zone, plans, batched, ..) = drain_under_resolve_all(seat, 2, Standard, true);
        (cast_at, zone, plans, batched)
    };
    assert_eq!(cast(P3), (Some(1), Zone::Graveyard, 1, 1), "P3");
    assert_eq!(cast(P1), (Some(1), Zone::Graveyard, 1, 1), "P1");

    let (cast_at, zone, plans, batched, ..) = drain_under_resolve_all(P3, 0, AutoPass, true);
    assert_eq!((cast_at, zone, plans, batched), (None, Zone::Hand, 1, 3));

    let (.., windows, kiki_tapped) = drain_under_resolve_all(P3, 0, Standard, true);
    assert!(!kiki_tapped && windows[1] > 0, "{windows:?}");

    let (cast_at, zone, plans, batched, windows, kiki_tapped) =
        drain_under_resolve_all(P3, 0, Standard, false);
    assert!(kiki_tapped, "reach: the last copy untapped the Exarch");
    assert_eq!(
        (cast_at, zone, plans, batched, windows),
        (None, Zone::Hand, 1, 3, [0; 4])
    );
}

/// Drains the stack as `drain_counting` does, P1 casting `spell` (at `target`, when it has one) at
/// its first window whose top is in `tops`. Returns that window's top.
fn drain_casting_at_p1s_first_window(
    state: &mut GameState,
    tops: &std::collections::BTreeSet<ObjectId>,
    spell: ObjectId,
    target: Option<ObjectId>,
) -> Option<ObjectId> {
    let mut cast_over = None;
    drain_counting(state, tops, |state| {
        let top = state.stack.back().map(|entry| entry.id)?;
        if cast_over.is_some()
            || state.waiting_for != (WaitingFor::Priority { player: P1 })
            || !tops.contains(&top)
        {
            return None;
        }
        cast_over = Some(top);
        let mut runner = GameRunner::from_state(state.clone());
        match target {
            Some(target) => runner.cast(spell).target_object(target).commit(),
            None => runner.cast(spell).commit(),
        };
        *state = runner.state().clone();
        Some((P1, GameAction::PassPriority))
    });
    cast_over
}

fn deceiver_exarch_in_hand(state: &GameState) -> bool {
    state.objects.values().any(|object| {
        object.zone == Zone::Hand && object.owner == P0 && object.name == "Deceiver Exarch"
    })
}

/// The take's board with Grand Abolisher ("During your turn, your opponents can't cast spells or
/// activate abilities of artifacts, creatures, or enchantments.") copied by Kiki-Jiki after the
/// take (CR 707.2). Board setup moves the original to P0's graveyard, so only the copy holds P1,
/// and plants Boomerang in P1's hand and two Islands on P1's battlefield. At P0's end step the
/// copy's sacrifice is ordered on top of the 61 others (CR 603.3b). Returns the board, Boomerang,
/// P0's Deceiver Exarch and the 62 entries, top first.
fn abolisher_board() -> (GameState, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut state = window_kiki_offer(&[]);
    take(&mut state, P0, 60);
    let original = plant(&mut state, P0, "Grand Abolisher", Zone::Battlefield);
    let kiki = state
        .battlefield
        .iter()
        .copied()
        .find(|id| name_of(&state, *id) == "Kiki-Jiki, Mirror Breaker")
        .expect("Kiki-Jiki");
    let activate = engine::ai_support::legal_actions_for_viewer(&state, P0)
        .0
        .into_iter()
        .find(|a| matches!(a, GameAction::ActivateAbility { source_id, .. } if *source_id == kiki))
        .expect("reach: Kiki-Jiki can activate after the take");
    apply(&mut state, P0, activate).expect("activate Kiki-Jiki");
    for _ in 0..60 {
        if state.stack.is_empty() && state.waiting_for == (WaitingFor::Priority { player: P0 }) {
            break;
        }
        let who = state.waiting_for.acting_player().expect("an acting player");
        let actions = engine::ai_support::legal_actions_for_viewer(&state, who).0;
        let chosen = actions
            .iter()
            .find(|a| {
                matches!(a, GameAction::ChooseTarget { target: Some(TargetRef::Object(id)) }
                    if *id == original)
            })
            .or_else(|| {
                actions
                    .iter()
                    .find(|a| matches!(a, GameAction::PassPriority))
            })
            .cloned()
            .expect("a target choice or a pass");
        let actor = engine::game::turn_control::authorized_submitter_for_player(&state, who);
        apply(&mut state, actor, chosen).expect("the step applies");
    }
    let copy = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].is_token && name_of(&state, *id) == "Grand Abolisher")
        .expect("reach: Kiki-Jiki copied Grand Abolisher");
    engine::game::zones::remove_from_zone(&mut state, original, Zone::Battlefield, P0);
    engine::game::zones::add_to_zone(&mut state, original, Zone::Graveyard, P0);
    state.objects.get_mut(&original).expect("planted").zone = Zone::Graveyard;
    let boomerang = plant(&mut state, P1, "Boomerang", Zone::Hand);
    for _ in 0..2 {
        plant(&mut state, P1, "Island", Zone::Battlefield);
    }
    let exarch = state
        .battlefield
        .iter()
        .copied()
        .find(|id| !state.objects[id].is_token && name_of(&state, *id) == "Deceiver Exarch")
        .expect("P0's Deceiver Exarch");
    for _ in 0..300 {
        if matches!(&state.waiting_for, WaitingFor::OrderTriggers { player, .. } if *player == P0) {
            break;
        }
        mill_step(&mut state);
    }
    assert_eq!(state.phase, Phase::End);
    let pending = &state
        .pending_trigger_order
        .as_ref()
        .expect("an ordering pass")
        .groups
        .iter()
        .find(|group| !group.ordered)
        .expect("P0's group")
        .triggers;
    let copy_at = pending
        .iter()
        .position(|trigger| trigger.pending.ability.targets == [TargetRef::Object(copy)])
        .expect("the copy's sacrifice is pending");
    let mut order: Vec<usize> = (0..pending.len()).filter(|i| *i != copy_at).collect();
    order.push(copy_at);
    apply(&mut state, P0, GameAction::OrderTriggers { order }).expect("P0 orders");
    let entries: Vec<ObjectId> = state.stack.iter().rev().map(|entry| entry.id).collect();
    assert_eq!(
        (entries.len(), referent(&state, entries[0])),
        (62, Some(copy)),
        "reach: the copy's sacrifice is on top of 62"
    );
    (state, boomerang, exarch, entries)
}

/// CR 611.3b + CR 117.3d + CR 117.4: on `abolisher_board`, P1 can't cast Boomerang while the copy
/// is on the battlefield (CR 101.2), so it passes its window over the copy's sacrifice. Once that
/// sacrifice resolves the prohibition ends, and P0's Resolve All passes only P0's windows, so P1
/// holds its window over the second sacrifice and returns Deceiver Exarch there. In the first leg
/// P0 presses at its window over the copy's sacrifice; in the second every seat passes that one by
/// hand and P0 presses at the next.
#[test]
fn a_seat_freed_when_a_copied_grand_abolisher_leaves_casts_boomerang_at_the_next_sacrifice() {
    let (board, boomerang, exarch, entries) = abolisher_board();
    let tops: std::collections::BTreeSet<_> = entries.iter().copied().collect();
    let legs = [false, true].map(|passed_by_hand| {
        let mut state = board.clone();
        while passed_by_hand && state.stack.back().map(|entry| entry.id) == Some(entries[0]) {
            let WaitingFor::Priority { player } = state.waiting_for else {
                panic!("unexpected prompt {:?}", state.waiting_for);
            };
            let actor = engine::game::turn_control::authorized_submitter_for_player(&state, player);
            apply(&mut state, actor, GameAction::PassPriority).expect("the pass applies");
        }
        resolve_all(&mut state);
        let cast_over =
            drain_casting_at_p1s_first_window(&mut state, &tops, boomerang, Some(exarch));
        (cast_over, deceiver_exarch_in_hand(&state))
    });
    assert_eq!(legs, [(Some(entries[1]), true); 2]);
}

/// CR 700.4 + CR 702.8a + CR 117.3d + CR 117.4: Grim Wanderer ("Flash / Tragic Backstory — Cast
/// this spell only if a creature died this turn.") in P1's hand, with two Swamps on P1's
/// battlefield. No creature has died this turn when P0 presses Resolve All at its window over the
/// first of the 61 sacrifices, so P1 passes that window. The first sacrifice kills an Exarch copy,
/// so P1 holds its window over the second and casts Grim Wanderer there.
#[test]
fn a_seat_freed_by_the_first_sacrifice_casts_grim_wanderer_at_the_second() {
    let mut board = kiki_run_at_end_step(&[], 60);
    let wanderer = plant(&mut board.state, P1, "Grim Wanderer", Zone::Hand);
    for _ in 0..2 {
        plant(&mut board.state, P1, "Swamp", Zone::Battlefield);
    }
    let (members, pre_take) = board.order(0);
    let tops: std::collections::BTreeSet<_> = members.iter().copied().chain([pre_take]).collect();
    resolve_all(&mut board.state);
    let cast_over = drain_casting_at_p1s_first_window(&mut board.state, &tops, wanderer, None);
    assert_eq!(
        (cast_over, board.state.objects[&wanderer].zone),
        (Some(members[1]), Zone::Battlefield)
    );
}

/// CR 117.3d + CR 117.4: P0 presses Resolve All at its window over the first of the 61 end-step
/// sacrifices, and no other seat has anything to do. With Cauldron of Essence ("Whenever a creature
/// you control dies, each opponent loses 1 life and you gain 1 life.") on P0's battlefield, the
/// first sacrifice's Cauldron trigger goes on the stack (CR 603.3) outside the entries P0 committed
/// to, so the run stops there; every seat then holds a window over each of members 2 to 40, and the
/// 40th death takes the three opponents from 40 to 0 (CR 704.5a). Without it, the run resolves all
/// 61 in one boundary and reaches the state the same run reaches with P3 in Full Control passing
/// each window.
#[test]
fn resolve_all_batches_the_sacrifices_and_stops_at_the_first_cauldron_trigger() {
    let mut cauldron = kiki_run_at_end_step(&["Cauldron of Essence"], 60);
    let (members, _) = cauldron.order(0);
    let tops: std::collections::BTreeSet<_> = members.iter().copied().collect();
    resolve_all(&mut cauldron.state);
    let top = cauldron.state.stack.back().expect("the Cauldron trigger");
    assert_eq!(
        (
            name_of(&cauldron.state, top.source_id),
            cauldron.state.stack_resolution_session.is_some(),
            tops.iter()
                .filter(|member| cauldron
                    .state
                    .stack
                    .iter()
                    .any(|entry| entry.id == **member))
                .count()
        ),
        ("Cauldron of Essence", false, 59),
        "the run stopped after the first take member, under its Cauldron trigger"
    );
    let (waits, _) = drain_counting(&mut cauldron.state, &tops, |_| None);
    assert_eq!(waits, per_seat([39, 39, 39, 39]));
    assert_eq!(
        cauldron.state.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    assert_eq!(
        cauldron
            .state
            .players
            .iter()
            .map(|p| p.life)
            .collect::<Vec<_>>(),
        vec![80, 0, 0, 0]
    );

    let board = kiki_run_at_end_step(&[], 60);
    let mut pressed = board.clone();
    let (members, _) = pressed.order(0);
    let tops: std::collections::BTreeSet<_> = members.iter().copied().collect();
    engine::game::perf_counters::reset();
    let events = resolve_all(&mut pressed.state);
    let counters = engine::game::perf_counters::snapshot();
    assert_eq!(
        (
            counters.stack_batch_plans,
            counters.stack_batched_entries,
            pressed.state.stack.len()
        ),
        (1, 61, 0),
        "the press resolves every sacrifice in one boundary"
    );
    assert_eq!(
        pressed.state.waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert!(exarch_copy_ids(&pressed.state).is_empty());

    let mut reference = board;
    apply(
        &mut reference.state,
        P3,
        GameAction::SetPriorityPassingMode {
            mode: PriorityPassingMode::FullControl,
            boundary: None,
        },
    )
    .expect("P3 takes Full Control");
    reference.order(0);
    let mut reference_events = resolve_all(&mut reference.state);
    let (reference_waits, more) = drain_counting(&mut reference.state, &tops, |_| None);
    reference_events.extend(more);
    assert_eq!(
        reference_waits,
        std::collections::BTreeMap::from([(P3, 60)]),
        "reach: P3 passes each window itself"
    );
    // Both legs end on the same action, as each apply clears the resolution-scoped carriers.
    for state in [&mut pressed.state, &mut reference.state] {
        apply(
            state,
            P3,
            GameAction::SetPriorityPassingMode {
                mode: PriorityPassingMode::Standard,
                boundary: None,
            },
        )
        .expect("P3 passes in Standard");
    }
    assert_parity(
        "Resolve All",
        &(pressed.state, events),
        &(reference.state, reference_events),
    );
}

/// CR 603.7c: with member 50 of the 61 delayed sacrifices given a player target, the delayed-
/// referent key admits only the 49 own-referent members above it, so P0's Resolve All resolves
/// those 49 in one boundary, member 50 alone, then the 11 below in another.
#[test]
fn the_delayed_referent_key_admits_each_members_own_referent() {
    let mut board = kiki_run_at_end_step(&[], 60);
    let (members, _) = board.order(0);
    add_player_target(&mut board.state, members[49]);
    engine::game::perf_counters::reset();
    resolve_all(&mut board.state);
    let counters = engine::game::perf_counters::snapshot();
    assert!(board.state.stack.is_empty(), "reach: every member resolved");
    assert_eq!(
        (counters.stack_batch_plans, counters.stack_batched_entries),
        (2, 60)
    );
}

/// CR 400.7 + CR 603.7c: on the take's stack each delayed sacrifice pins its copy's incarnation.
/// Every entry's in-place fence check agrees with a recapture, and refuses the entry once its
/// referent's incarnation, its id, its controller or its trigger event changes.
#[test]
fn the_in_place_fence_check_agrees_with_a_recapture_on_a_takes_stack() {
    use engine::types::game_state::{StackEntry, StackEntryKind, StackResolutionEntryFence};
    let mut board = kiki_run_at_end_step(&[], 60);
    board.order(0);
    type Edit = (&'static str, fn(&mut StackEntry));
    let edits: [Edit; 4] = [
        ("referent incarnation", |entry| {
            entry.ability_mut().expect("an ability").target_incarnations[0].incarnation += 1;
        }),
        ("entry id", |entry| {
            entry.id = ObjectId(entry.id.0 + 1_000_000)
        }),
        ("controller", |entry| {
            entry.controller = PlayerId((entry.controller.0 + 1) % 4);
        }),
        ("trigger event", |entry| {
            let StackEntryKind::TriggeredAbility { trigger_event, .. } = &mut entry.kind else {
                panic!("a triggered ability");
            };
            *trigger_event = match trigger_event.take() {
                Some(_) => None,
                None => Some(GameEvent::PhaseChanged { phase: Phase::End }),
            };
        }),
    ];
    let mut refused = 0;
    for entry in &board.state.stack {
        let ability = entry.ability().expect("a delayed sacrifice");
        assert!(
            ability.delayed_origin.is_some() && ability.target_incarnations.len() == 1,
            "reach: the entry pins its referent: {entry:?}"
        );
        let fence = StackResolutionEntryFence::capture(entry);
        assert!(fence.matches_captured_entry(entry));
        assert!(fence == StackResolutionEntryFence::capture(entry));
        for (name, edit) in edits {
            let mut edited = entry.clone();
            edit(&mut edited);
            let matched = fence.matches_captured_entry(&edited);
            assert!(!matched, "{name}: the edited entry still matches");
            assert_eq!(
                matched,
                fence == StackResolutionEntryFence::capture(&edited),
                "{name}"
            );
            refused += 1;
        }
    }
    assert_eq!(
        refused,
        61 * edits.len(),
        "reach: the 61 delayed sacrifices"
    );
}

/// CR 603.10a + CR 704.5g: the mill dump after a take of `count` (`count` + 3 Saprolings), with
/// Blood Artist ("Whenever this creature or another creature dies, target player loses 1 life and
/// you gain 1 life.") planted and Cauldron of Essence exiled. P0 casts Fiery Cannonade ("Fiery
/// Cannonade deals 2 damage to each non-Pirate creature.") for Birds of Paradise's {R}, and every
/// Blood Artist trigger targets P0. Returns the board at the first priority over the flood.
fn cannonade_flood(count: u32) -> GameState {
    let mut state = cannonade_cast(count);
    for _ in 0..5_000 {
        if !flood_step(&mut state) {
            return state;
        }
    }
    panic!("the Cannonade made no flood");
}

/// [`cannonade_flood`]'s board with Fiery Cannonade cast, before any pass.
fn cannonade_cast(count: u32) -> GameState {
    let mut state = mill_offer(mill_dump());
    take(&mut state, P0, count);
    assert_eq!(
        saprolings(&state, P0).len(),
        count as usize + 3,
        "reach: the take"
    );
    let cauldron = state
        .battlefield
        .iter()
        .copied()
        .find(|id| name_of(&state, *id) == "Cauldron of Essence")
        .expect("Cauldron of Essence on the battlefield");
    engine::game::zones::move_to_zone(&mut state, cauldron, Zone::Exile, &mut Vec::new());
    plant(&mut state, P0, "Blood Artist", Zone::Battlefield);
    let cannonade = plant(&mut state, P0, "Fiery Cannonade", Zone::Hand);
    GameRunner::from_state(state)
        .cast(cannonade)
        .commit()
        .state()
        .clone()
}

/// One step of [`cannonade_flood`]: a pass, or Blood Artist's target answered with P0. False once
/// the flood waits at priority over its triggers.
fn flood_step(state: &mut GameState) -> bool {
    match &state.waiting_for {
        WaitingFor::Priority { .. } if state.stack.len() > 1 => return false,
        WaitingFor::Priority { player } => {
            let actor = engine::game::turn_control::authorized_submitter_for_player(state, *player);
            apply(state, actor, GameAction::PassPriority).expect("the pass applies");
        }
        WaitingFor::TriggerTargetSelection { player, .. } => {
            let player = *player;
            apply(
                state,
                player,
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P0)),
                },
            )
            .expect("Blood Artist targets P0");
        }
        other => panic!("unexpected prompt {other:?}"),
    }
    true
}

/// The pending trigger contexts the trigger-collection entries from `from` on copy into the
/// journal.
fn journaled_contexts(state: &GameState, from: usize) -> usize {
    use engine::types::resolved_commands::{
        ResolvedRulesCommand, ResolvedTriggerCollection, TriggerQueueWithdrawal,
    };
    state
        .resolved_rules_journal
        .entries_since(from)
        .iter()
        .map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::TriggerCollection(command)) => match &command.collection {
                ResolvedTriggerCollection::DeferPending { contexts } => contexts.len(),
                ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(
                    withdrawal,
                )) => withdrawal.removed.len(),
                ResolvedTriggerCollection::Rewrite(rows) => 2 * rows.len(),
                _ => 0,
            },
            _ => 0,
        })
        .sum()
}

/// Replays the trigger-collection entries from `from` on onto `before` and returns its queue.
fn replayed_queue(
    mut before: GameState,
    after: &GameState,
    from: usize,
) -> engine::types::game_state::DeferredTriggerQueue {
    use engine::types::resolved_commands::ResolvedRulesCommand;
    for entry in after.resolved_rules_journal.entries_since(from).iter() {
        if let Some(ResolvedRulesCommand::TriggerCollection(command)) = entry.command.as_ref() {
            engine::game::triggers::apply_resolved_trigger_collection(&mut before, command)
                .expect("the action's trigger-collection commands replay");
        }
    }
    before.deferred_triggers
}

/// CR 603.3b + CR 603.3d: each Blood Artist target answered in the flood journals only the context
/// it places, the next queued one, and replaying the answer's trigger-collection commands reaches
/// the queue the answer left: the rest, in order.
#[test]
fn a_flood_answer_journals_only_the_context_it_places() {
    let mut state = cannonade_cast(20);
    let mut answers = 0;
    loop {
        if !matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. }) {
            if flood_step(&mut state) {
                continue;
            }
            break;
        }
        let before = state.clone();
        let from = before.resolved_rules_journal.entries().len();
        assert!(flood_step(&mut state));
        answers += 1;
        assert_eq!(
            journaled_contexts(&state, from),
            before.deferred_triggers.len().min(1),
            "answer {answers}"
        );
        let rest: Vec<_> = before.deferred_triggers.iter().skip(1).cloned().collect();
        assert_eq!(state.deferred_triggers, rest, "answer {answers}");
        assert_eq!(
            replayed_queue(before, &state, from),
            state.deferred_triggers,
            "answer {answers}"
        );
    }
    assert_eq!(
        answers, 25,
        "reach: every Blood Artist trigger asked for its target"
    );
}

/// CR 603.10a + CR 117.3d: the Cannonade flood under a unanimous Resolve All. No run key admits a
/// Blood Artist trigger, which targets a player, so each window resolves one entry; the drain ends
/// where one-at-a-time play ends, under the parity comparator with the consent epoch masked.
#[test]
fn a_cannonade_flood_under_resolve_all_ends_where_one_at_a_time_play_ends() {
    let start = cannonade_flood(20);
    assert_eq!(
        start.stack.len(),
        25,
        "reach: 23 Saprolings, Birds and Blood Artist died"
    );
    engine::game::perf_counters::reset();
    let mut resolve_all = start.clone();
    let resolve_all_events = crate::resolve_all_consent::unanimous_resolve_all(&mut resolve_all);
    let counters = engine::game::perf_counters::snapshot();
    assert_eq!(
        (
            counters.stack_batch_candidates,
            counters.stack_batch_plans,
            counters.stack_batched_entries
        ),
        (0, 0, 0),
        "no key admits a member"
    );
    let mut one_at_a_time = start;
    let one_at_a_time_events = crate::resolve_all_consent::pass_until_empty(&mut one_at_a_time);
    assert!(saprolings(&one_at_a_time, P0).is_empty());
    crate::resolve_all_consent::assert_parity_without_epoch(
        "cannonade flood",
        &(resolve_all, resolve_all_events),
        &(one_at_a_time, one_at_a_time_events),
    );
}

const VENGEFUL_BLOODWITCH: &str = "Whenever this creature or another creature you control dies, target opponent loses 1 life and you gain 1 life.";

/// One action on [`a_crime_during_a_held_dispatch_queues_ahead_of_the_release`]'s board. After it
/// no drain stage is held, and its trigger-collection commands, replayed onto the state before,
/// reach the queue it left. Returns the journal length before the action.
fn act_replaying_the_queue(state: &mut GameState, actor: PlayerId, action: GameAction) -> usize {
    let before = state.clone();
    let from = before.resolved_rules_journal.entries().len();
    apply(state, actor, action).expect("the action applies");
    assert!(
        state.deferred_triggers == state.deferred_triggers.to_vec(),
        "a drain stage is still held"
    );
    assert_eq!(replayed_queue(before, state, from), state.deferred_triggers);
    from
}

/// CR 603.3b + CR 603.3d + CR 700.13: Viscera Seer is sacrificed beside Vengeful Bloodwitch, two
/// Blood Artists and Zulaport Cutthroat. Once the first Blood Artist's target is chosen, the drain
/// places Bloodwitch's trigger with its one legal target, the opponent, which commits a crime, so
/// Deepmuck Desperado's and Vadmir, New Blood's triggers are queued while the drain's stage is
/// held. They stay ahead of the stage's unplaced rest, Zulaport's trigger, and a later drain asks
/// P0 to order them.
#[test]
fn a_crime_during_a_held_dispatch_queues_ahead_of_the_release() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::resolved_commands::{
        ResolvedRulesCommand, ResolvedTriggerCollection, TriggerQueueWithdrawal,
    };
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = engine::game::scenario::GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let seer = scenario.add_real_card(P0, "Viscera Seer", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    scenario.add_creature_from_oracle(P0, "Vengeful Bloodwitch", 1, 1, VENGEFUL_BLOODWITCH);
    scenario.add_real_card(P0, "Deepmuck Desperado", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Vadmir, New Blood", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    let mut state = scenario.build().state().clone();
    let queue_names = |state: &GameState| -> Vec<String> {
        state
            .deferred_triggers
            .iter()
            .map(|ctx| name_of(state, ctx.pending.source_id).to_string())
            .collect()
    };
    let prompt_names = |state: &GameState| -> Vec<String> {
        let WaitingFor::OrderTriggers { player, triggers } = &state.waiting_for else {
            panic!("expected OrderTriggers, got {:?}", state.waiting_for);
        };
        assert_eq!(*player, P0);
        triggers.iter().map(|t| t.source_name.clone()).collect()
    };
    let answer_p0 = GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P0)),
    };

    // CR 602.2b + CR 601.2h: the bear is sacrificed to pay, so it dies (CR 701.21a + CR 700.4).
    act_replaying_the_queue(
        &mut state,
        P0,
        GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    act_replaying_the_queue(
        &mut state,
        P0,
        GameAction::SelectCards { cards: vec![bear] },
    );
    assert_eq!(
        prompt_names(&state),
        [
            "Blood Artist",
            "Vengeful Bloodwitch",
            "Blood Artist",
            "Zulaport Cutthroat"
        ]
    );
    act_replaying_the_queue(
        &mut state,
        P0,
        GameAction::OrderTriggers {
            order: vec![0, 1, 2, 3],
        },
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));

    let from = act_replaying_the_queue(&mut state, P0, answer_p0.clone());
    let entries = state.resolved_rules_journal.entries_since(from);
    let collections: Vec<&ResolvedTriggerCollection> = entries
        .iter()
        .filter_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::TriggerCollection(command)) => match &command.collection {
                ResolvedTriggerCollection::ConsumeBeforePriority { .. } => None,
                collection => Some(collection),
            },
            _ => None,
        })
        .collect();
    let [ResolvedTriggerCollection::Hold { .. }, ResolvedTriggerCollection::DeferPending { contexts }, ResolvedTriggerCollection::Withdraw(TriggerQueueWithdrawal::Deferred(placed)), ResolvedTriggerCollection::Release] =
        collections.as_slice()
    else {
        panic!("the first answer's drain journals {collections:?}");
    };
    let crime: Vec<&str> = contexts
        .iter()
        .map(|ctx| name_of(&state, ctx.pending.source_id))
        .collect();
    assert_eq!(crime, ["Deepmuck Desperado", "Vadmir, New Blood"]);
    assert_eq!(placed.positions, [2, 3]);
    assert_eq!(
        queue_names(&state),
        [
            "Deepmuck Desperado",
            "Vadmir, New Blood",
            "Zulaport Cutthroat"
        ]
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));

    act_replaying_the_queue(&mut state, P0, answer_p0);
    assert_eq!(
        prompt_names(&state),
        ["Deepmuck Desperado", "Vadmir, New Blood"]
    );
    assert!(state.deferred_triggers.is_empty());
    act_replaying_the_queue(
        &mut state,
        P0,
        GameAction::OrderTriggers { order: vec![1, 0] },
    );
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

const MARCHESA_DEALER_OF_DEATH: &str = "Whenever you commit a crime, you may pay {1}. If you do, look at the top two cards of your library. Put one of them into your hand and the other into your graveyard. (Targeting opponents, anything they control, and/or cards in their graveyards is a crime.)";

const AMULET_OF_SAFEKEEPING: &str = "Whenever you become the target of a spell or ability an opponent controls, counter that spell or ability unless its controller pays {1}.\nCreature tokens get -1/-0.";

/// Whether the queue carries a paused stage's resume mark (its serialized form is then an object).
fn resume_marked(state: &GameState) -> bool {
    serde_json::to_value(&state.deferred_triggers)
        .expect("the queue serializes")
        .is_object()
}

/// The queue read back through serde without its resume mark.
fn unmarked_queue(state: &GameState) -> engine::types::game_state::DeferredTriggerQueue {
    let queued = match serde_json::to_value(&state.deferred_triggers).expect("the queue serializes")
    {
        serde_json::Value::Object(mut paused) => paused.remove("queued").expect("queued"),
        array => array,
    };
    serde_json::from_value(queued).expect("an unmarked queue")
}

/// CR 603.3b + CR 603.3d: the flood's paused stage resumes at every answer after the first that
/// finds a Blood Artist trigger queued, and the state read back through `GameState`'s
/// deserialization keeps the queue, resume mark included.
#[test]
fn a_flood_answer_resumes_its_settled_stage() {
    use engine::game::perf_counters;
    let mut state = cannonade_cast(20);
    let (mut answers, mut resumes) = (0, 0);
    loop {
        let answering = matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. });
        perf_counters::reset();
        if !flood_step(&mut state) {
            break;
        }
        resumes += perf_counters::trigger_stage_resumes();
        if answering {
            answers += 1;
            let restored: GameState =
                serde_json::from_value(serde_json::to_value(&state).expect("the state serializes"))
                    .expect("the state restores");
            assert!(
                restored.deferred_triggers == state.deferred_triggers,
                "answer {answers}: the restored queue is not the live one"
            );
        }
    }
    assert_eq!(answers, 25, "reach: every Blood Artist trigger asked");
    assert_eq!(resumes, 23);
}

/// [`seated_flood`] on a two-player game.
fn saproling_flood(
    saprolings: u32,
    extra: impl FnOnce(
        &mut engine::game::scenario::GameScenario,
        &engine::database::CardDatabase,
        &mut Vec<ObjectId>,
    ),
) -> GameState {
    seated_flood(
        engine::game::scenario::GameScenario::new(),
        saprolings,
        extra,
    )
}

/// P0's `saprolings` Saproling tokens, Birds of Paradise and Blood Artist, with whatever `extra`
/// adds (its tokens pushed onto the list), and P0's Fiery Cannonade cast for {R}{R}{R}.
fn seated_flood(
    mut scenario: engine::game::scenario::GameScenario,
    saprolings: u32,
    extra: impl FnOnce(
        &mut engine::game::scenario::GameScenario,
        &engine::database::CardDatabase,
        &mut Vec<ObjectId>,
    ),
) -> GameState {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::{ManaType, ManaUnit};
    let db = crate::support::shared_card_db().expect("card db");
    scenario.at_phase(Phase::PreCombatMain);
    let mut tokens: Vec<ObjectId> = (0..saprolings)
        .map(|_| scenario.add_creature(P0, "Saproling", 1, 1).id())
        .collect();
    scenario.add_real_card(P0, "Birds of Paradise", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    extra(&mut scenario, db, &mut tokens);
    let cannonade = scenario.add_real_card(P0, "Fiery Cannonade", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    for id in tokens {
        runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("token")
            .is_token = true;
    }
    GameRunner::from_state(runner.state().clone())
        .cast(cannonade)
        .commit()
        .state()
        .clone()
}

/// Board M: 20 Saprolings with P0's Overzealous Muscle; board MA adds P1's Amulet of Safekeeping.
fn crime_board(amulet: bool) -> GameState {
    saproling_flood(20, |scenario, db, _| {
        use engine::game::scenario_db::GameScenarioDbExt;
        scenario.add_real_card(P0, "Overzealous Muscle", Zone::Battlefield, db);
        if amulet {
            scenario.add_artifact_from_oracle(P1, "Amulet of Safekeeping", AMULET_OF_SAFEKEEPING);
        }
    })
}

/// The next action of a flood played as offered: a pass, the identity order, or a trigger's target
/// answered with `answer`. None once the flood waits at priority over its triggers, or at any
/// other prompt.
fn flood_action(state: &GameState, answer: PlayerId) -> Option<(PlayerId, GameAction)> {
    Some(match &state.waiting_for {
        WaitingFor::Priority { .. } if state.stack.len() > 1 => return None,
        WaitingFor::Priority { player } => (
            engine::game::turn_control::authorized_submitter_for_player(state, *player),
            GameAction::PassPriority,
        ),
        WaitingFor::OrderTriggers { player, triggers } => (
            *player,
            GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
        ),
        WaitingFor::TriggerTargetSelection { player, .. } => (
            *player,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Player(answer)),
            },
        ),
        _ => return None,
    })
}

/// The commands the entries from `from` on journal, other than the deferred queue's, with their
/// `cause` fields left out: a cause names a journal ordinal, which counts the leg's own queue
/// commands.
fn non_queue_commands(state: &GameState, from: usize) -> Vec<serde_json::Value> {
    use engine::types::resolved_commands::ResolvedRulesCommand;
    fn uncaused(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(map) => {
                map.remove("cause");
                map.values_mut().for_each(uncaused);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(uncaused),
            _ => {}
        }
    }
    state
        .resolved_rules_journal
        .entries_since(from)
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .filter(|command| !matches!(command, ResolvedRulesCommand::TriggerCollection(_)))
        .map(|command| {
            let mut value = serde_json::to_value(command).expect("a command serializes");
            uncaused(&mut value);
            value
        })
        .collect()
}

/// What [`play_both_ways`] saw: answers, actions taken on a marked queue, those whose front
/// holds a P1 context ahead of a P0 context, and each leg's resumes.
#[derive(Debug)]
struct BothWays {
    answers: u32,
    marked: u32,
    p1_ahead_of_p0: u32,
    live_resumes: u64,
    derived_resumes: u64,
}

/// Whether a marked queue's front, the contexts ahead of its settled rest, holds a P1 context
/// ahead of a P0 context, read from the queue's serialized form.
fn p1_ahead_of_p0_in_front(state: &GameState) -> bool {
    let queue = serde_json::to_value(&state.deferred_triggers).expect("the queue serializes");
    let (Some(queued), Some(start)) = (
        queue["queued"].as_array(),
        queue["resume"]["start"].as_u64(),
    ) else {
        return false;
    };
    let controllers: Vec<u64> = queued[..start as usize]
        .iter()
        .map(|context| {
            context["pending"]["controller"]
                .as_u64()
                .expect("controller")
        })
        .collect();
    controllers
        .iter()
        .position(|&controller| controller == 1)
        .is_some_and(|p1| controllers[p1..].contains(&0))
}

/// Plays a flood as offered, answering the `n`th target with `answer(n)`, on the live state and on
/// a copy whose queue drops its resume mark before each action. After every action the legs are
/// equal outside the journal, journal the same commands outside the queue, and the live leg's
/// queue commands replay to its queue.
fn play_both_ways(tag: &str, mut state: GameState, answer: impl Fn(u32) -> PlayerId) -> BothWays {
    use engine::game::perf_counters;
    let mut seen = BothWays {
        answers: 0,
        marked: 0,
        p1_ahead_of_p0: 0,
        live_resumes: 0,
        derived_resumes: 0,
    };
    for _ in 0..400 {
        let Some((actor, action)) = flood_action(&state, answer(seen.answers + 1)) else {
            break;
        };
        if matches!(action, GameAction::ChooseTarget { .. }) {
            seen.answers += 1;
        }
        let before = state.clone();
        let from = state.resolved_rules_journal.entries().len();
        let mut derived = state.clone();
        if resume_marked(&state) {
            seen.marked += 1;
            seen.p1_ahead_of_p0 += u32::from(p1_ahead_of_p0_in_front(&state));
            derived.deferred_triggers = unmarked_queue(&state);
        }
        perf_counters::reset();
        apply(&mut derived, actor, action.clone()).expect("the derived leg applies");
        seen.derived_resumes += perf_counters::trigger_stage_resumes();
        perf_counters::reset();
        apply(&mut state, actor, action).expect("the live leg applies");
        seen.live_resumes += perf_counters::trigger_stage_resumes();
        let mut compared = state.clone();
        compared.resolved_rules_journal = derived.resolved_rules_journal.clone();
        let answers = seen.answers;
        assert!(
            compared == derived,
            "{tag}: the legs part at answer {answers}"
        );
        assert_eq!(
            non_queue_commands(&state, from),
            non_queue_commands(&derived, from),
            "{tag}: the legs journal different non-queue commands at answer {answers}"
        );
        assert!(
            replayed_queue(before, &state, from) == state.deferred_triggers,
            "{tag}: the live journal does not replay at answer {answers}"
        );
    }
    seen
}

/// CR 603.3b + CR 101.4 + CR 700.13: a stage resumed from its mark plays as the stage derived
/// again from the queue, on floods whose rest crosses into P1's group (G), takes a crime in the
/// held dispatch that ends its stage (G2), finds a crime trigger an answer queued behind it (H2,
/// M), finds one for each player (MA), and resumes behind the crime and target triggers of a held
/// dispatch, queued ahead of it in interleaved controller order (X). A stage ordered at a prompt
/// (B3) is never marked.
#[test]
fn a_resumed_stage_plays_as_the_derived_stage() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::CastPaymentMode;
    let board_g = saproling_flood(8, |scenario, db, _| {
        scenario.add_real_card(P1, "Blood Artist", Zone::Battlefield, db);
    });
    let board_g2 = saproling_flood(8, |scenario, db, tokens| {
        scenario.add_creature_from_oracle(P1, "Vengeful Bloodwitch", 1, 1, VENGEFUL_BLOODWITCH);
        scenario.add_real_card(P1, "Deepmuck Desperado", Zone::Battlefield, db);
        tokens.extend((0..2).map(|_| scenario.add_creature(P1, "Saproling", 1, 1).id()));
    });
    let board_h2 = saproling_flood(8, |scenario, db, _| {
        scenario.add_real_card(P0, "Deepmuck Desperado", Zone::Battlefield, db);
    });
    // P2's hexproof leaves each Bloodwitch trigger P0 as its one target, so the held dispatch
    // places it: P1's crime triggers Marchesa and P0's Amulet triggers ahead of the held stage.
    let board_x = seated_flood(
        engine::game::scenario::GameScenario::new_n_player(3, 7),
        2,
        |scenario, db, tokens| {
            scenario.add_artifact_from_oracle(P0, "Amulet of Safekeeping", AMULET_OF_SAFEKEEPING);
            tokens.extend((0..2).map(|_| scenario.add_creature(P1, "Saproling", 1, 1).id()));
            scenario.add_creature_from_oracle(P1, "Vengeful Bloodwitch", 1, 1, VENGEFUL_BLOODWITCH);
            scenario.add_creature_from_oracle(
                P1,
                "Marchesa, Dealer of Death",
                3,
                4,
                MARCHESA_DEALER_OF_DEATH,
            );
            scenario.add_real_card(P2, "Blood Artist", Zone::Battlefield, db);
            scenario.add_real_card(P2, "Leyline of Sanctity", Zone::Battlefield, db);
        },
    );
    let resumes = |tag: &str, state: GameState, answer: fn(u32) -> PlayerId| {
        let seen = play_both_ways(tag, state, answer);
        assert!(
            seen.marked > 0
                && seen.live_resumes == u64::from(seen.marked)
                && seen.derived_resumes == 0,
            "{tag}: reach {seen:?}"
        );
        seen
    };
    resumes("F", cannonade_cast(8), |_| P0);
    resumes("G", board_g, |_| P0);
    resumes("G2", board_g2, |_| P0);
    resumes("H2", board_h2, |n| if n == 1 { P0 } else { P1 });
    resumes("M", crime_board(false), |_| P1);
    resumes("MA", crime_board(true), |_| P1);
    let x = resumes("X", board_x, |_| P1);
    assert!(x.p1_ahead_of_p0 > 0, "X: reach {x:?}");

    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = engine::game::scenario::GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let seer = scenario.add_real_card(P0, "Viscera Seer", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut board_b3 = scenario.build().state().clone();
    // CR 602.2b + CR 601.2h: the bear is sacrificed to pay, so it dies (CR 701.21a + CR 700.4).
    apply(
        &mut board_b3,
        P0,
        GameAction::ActivateAbility {
            source_id: seer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the Seer activates");
    apply(
        &mut board_b3,
        P0,
        GameAction::SelectCards { cards: vec![bear] },
    )
    .expect("the bear is sacrificed");
    let seen = play_both_ways("B3", board_b3, |_| P0);
    assert!(
        seen.answers >= 3 && seen.marked == 0 && seen.live_resumes == 0,
        "B3: reach {seen:?}"
    );
}

/// CR 603.3b + CR 700.13: on board M every Blood Artist target answered with P1 commits a crime, so
/// Overzealous Muscle's trigger is queued behind the paused rest and moved ahead of it; on board
/// MA P1's Amulet of Safekeeping also triggers, and its trigger goes to its own place. From the
/// second answer to the twenty-first each answer resumes once and journals the context it places
/// plus three per trigger it queues: 4 on M, 7 on MA.
#[test]
fn a_crime_by_an_answer_resumes_its_settled_stage() {
    use engine::game::perf_counters;
    for (tag, amulet, per_answer) in [("M", false, 4), ("MA", true, 7)] {
        let mut state = crime_board(amulet);
        let mut per = Vec::new();
        for _ in 0..400 {
            let Some((actor, action)) = flood_action(&state, P1) else {
                break;
            };
            let answering = matches!(action, GameAction::ChooseTarget { .. });
            let from = state.resolved_rules_journal.entries().len();
            perf_counters::reset();
            apply(&mut state, actor, action).expect("the action applies");
            if answering {
                per.push((
                    perf_counters::trigger_stage_resumes(),
                    journaled_contexts(&state, from),
                ));
            }
        }
        assert_eq!(per.len(), 22, "{tag}: reach: 22 Blood Artist targets");
        for (answer, &seen) in per.iter().enumerate().take(21).skip(1) {
            assert_eq!(seen, (1, per_answer), "{tag}: answer {}", answer + 1);
        }
        let on_stack = |name: &str| {
            state
                .stack
                .iter()
                .filter(|entry| name_of(&state, entry.source_id) == name)
                .count()
        };
        assert_eq!(
            on_stack("Overzealous Muscle"),
            22,
            "{tag}: reach: a crime per answer"
        );
        assert_eq!(
            on_stack("Amulet of Safekeeping"),
            if amulet { 22 } else { 0 },
            "{tag}: reach: P1 targeted by every answer"
        );
    }
}

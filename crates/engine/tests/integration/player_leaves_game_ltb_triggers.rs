//! CR 800.4a + CR 603.6c: when a player leaves the game, every object they own
//! leaves the game. A phased-in permanent leaving this way triggers
//! leaves-the-battlefield abilities, but it is not exiled, so an ability that
//! names where an object went never sees it. An object a leaving player
//! controls but doesn't own is exiled, and both kinds of observer see that.

use engine::game::combat::AttackTarget;
use engine::game::game_object::{AttachTarget, PhaseOutCause, PhaseStatus};
use engine::game::period_batch::apply_command;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{
    DelayedTriggerCondition, DelayedTriggerLifetime, Effect, QuantityExpr, ResolvedAbility,
    TargetFilter,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{DelayedTrigger, ReplacementChoiceKind, WaitingFor, ZoneDeparture};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;

use crate::support::{is_in_no_zone, left_the_game, shared_card_db};

const P2: PlayerId = PlayerId(2);

const EXTRACTOR_DEMON_ORACLE: &str = "Flying\n\
     Whenever another creature leaves the battlefield, you may have target player mill two \
     cards.";

const SOULHERDER_ORACLE: &str =
    "Whenever a creature is exiled from the battlefield, put a +1/+1 counter on this creature.";

const EXILE_WATCHER_ORACLE: &str =
    "Whenever a creature is put into exile from the battlefield, you gain 1 life.";

/// The board every test shares: P0 has Extractor Demon, Soulherder and an
/// exile watcher (a zone-change trigger naming exile as the destination); P2
/// owns a bear, and controls a bear P1 owns. Two P0 enchantments are the sources
/// of delayed abilities a test may install on the owned bear.
struct Board {
    runner: GameRunner,
    demon: ObjectId,
    soulherder: ObjectId,
    exile_watcher: ObjectId,
    owned_bear: ObjectId,
    borrowed_bear: ObjectId,
    leaves_marker: ObjectId,
    dies_or_exiled_marker: ObjectId,
}

fn board(configure: impl FnOnce(&mut GameScenario)) -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let demon = scenario
        .add_creature_from_oracle(P0, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .id();
    let soulherder = scenario
        .add_creature_from_oracle(P0, "Soulherder", 1, 1, SOULHERDER_ORACLE)
        .id();
    let exile_watcher = scenario
        .add_creature_from_oracle(P0, "Exile Watcher", 1, 1, EXILE_WATCHER_ORACLE)
        .id();
    let owned_bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let borrowed_bear = scenario
        .add_creature(P1, "P1 Bear", 2, 2)
        .controlled_by(P2)
        .id();
    let leaves_marker = scenario
        .add_creature(P0, "Leaves Marker", 0, 0)
        .as_enchantment()
        .id();
    let dies_or_exiled_marker = scenario
        .add_creature(P0, "Dies Or Exiled Marker", 0, 0)
        .as_enchantment()
        .id();
    configure(&mut scenario);
    Board {
        runner: scenario.build(),
        demon,
        soulherder,
        exile_watcher,
        owned_bear,
        borrowed_bear,
        leaves_marker,
        dies_or_exiled_marker,
    }
}

/// CR 603.7b: install a one-shot delayed ability P0 controls, sourced from
/// `marker`, that gains P0 one life when `condition` is met.
fn install_delayed_gain_life(
    runner: &mut GameRunner,
    marker: ObjectId,
    condition: DelayedTriggerCondition,
) {
    install_delayed_gain_life_for(runner, P0, marker, condition);
}

/// [`install_delayed_gain_life`] for a delayed ability `controller` controls.
fn install_delayed_gain_life_for(
    runner: &mut GameRunner,
    controller: PlayerId,
    marker: ObjectId,
    condition: DelayedTriggerCondition,
) {
    runner
        .state_mut()
        .delayed_triggers
        .push(DelayedTrigger::new(
            condition,
            Box::new(ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 1 },
                    player: TargetFilter::Controller,
                },
                vec![],
                marker,
                controller,
            )),
            controller,
            marker,
            true,
        ));
}

/// The two delayed abilities on the owned bear: "when it leaves the
/// battlefield" and "when it dies or is exiled".
fn install_delayed_watchers_on_owned_bear(board: &mut Board) {
    let bear = board.owned_bear;
    install_delayed_gain_life(
        &mut board.runner,
        board.leaves_marker,
        DelayedTriggerCondition::WhenLeavesPlay { object_id: bear },
    );
    install_delayed_gain_life(
        &mut board.runner,
        board.dies_or_exiled_marker,
        DelayedTriggerCondition::WhenDiesOrExiled {
            filter: TargetFilter::SpecificObject { id: bear },
            lifetime: DelayedTriggerLifetime::Persistent,
        },
    );
}

/// Put pending triggers on the stack: order them as listed and give each the
/// first legal target, until a player has priority.
fn drive_trigger_prompts(runner: &mut GameRunner) {
    for _ in 0..64 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => return,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .choose_first_legal_target()
                    .expect("a trigger takes its first legal target");
            }
            other => panic!("unexpected prompt while putting triggers on the stack: {other:?}"),
        }
    }
    panic!("triggers were not put on the stack within the prompt budget");
}

fn triggers_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .count()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Assert what P0's observers put on the stack for P2's departure: the bear P2
/// owned left the game, and the bear P2 controlled but didn't own was exiled.
fn assert_departure_triggers(board: &Board) {
    let runner = &board.runner;
    assert_eq!(
        triggers_from(runner, board.demon),
        2,
        "CR 603.6c: Extractor Demon sees the bear P2 owned leave the game and the bear \
         P2 controlled get exiled"
    );
    assert_eq!(
        triggers_from(runner, board.soulherder),
        1,
        "CR 800.4a: only the bear P2 controlled but didn't own was exiled"
    );
    assert_eq!(
        triggers_from(runner, board.exile_watcher),
        1,
        "CR 800.4a: a trigger naming exile as the destination sees only the exiled bear"
    );
}

/// Assert what the two delayed abilities on the owned bear put on the stack.
fn assert_delayed_departure_triggers(
    runner: &GameRunner,
    leaves: ObjectId,
    dies_or_exiled: ObjectId,
) {
    assert_eq!(
        triggers_from(runner, leaves),
        1,
        "CR 603.6c: the delayed leaves-the-battlefield ability sees the bear leave the game"
    );
    assert_eq!(
        triggers_from(runner, dies_or_exiled),
        0,
        "CR 800.4a: the bear that left the game neither died nor was exiled"
    );
}

/// CR 104.3a + CR 800.4a + CR 603.6c: P2 concedes. Their bear leaves the game
/// and the bear they controlled is exiled (it is still controlled by P2 once the
/// owned objects are gone). Leaves-the-battlefield observers, ordinary and
/// delayed, see both leave; exile observers see only the exiled one.
///
/// REVERT-FAILING: without the concession collecting its triggers (ordinary and
/// delayed), the Demon and the delayed leaves ability trigger zero times; without
/// the leave-the-game departure, Soulherder and the exile watcher trigger for the
/// bear that left the game too.
#[test]
fn concession_triggers_leaves_the_battlefield_but_not_exile_for_owned_permanents() {
    let mut board = board(|_| {});
    install_delayed_watchers_on_owned_bear(&mut board);

    board
        .runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(left_the_game(board.runner.state(), board.owned_bear));
    assert_eq!(zone(&board.runner, board.borrowed_bear), Zone::Exile);

    drive_trigger_prompts(&mut board.runner);
    assert_departure_triggers(&board);
    assert_delayed_departure_triggers(
        &board.runner,
        board.leaves_marker,
        board.dies_or_exiled_marker,
    );
}

/// CR 704.5a + CR 800.4a + CR 603.6c: the same departure by losing the game to a
/// state-based action. The post-action pipeline already scans these events, so
/// this row pins the departure reading: the owned bear left the game and was not
/// exiled.
///
/// REVERT-FAILING: without the leave-the-game departure, Soulherder and the exile
/// watcher trigger twice.
#[test]
fn losing_to_zero_life_triggers_leaves_the_battlefield_but_not_exile_for_owned_permanents() {
    let mut board = board(|scenario| {
        scenario.with_life(P2, 0);
    });

    board
        .runner
        .act(GameAction::PassPriority)
        .expect("state-based actions run");
    assert!(board.runner.state().players[2].is_eliminated);

    drive_trigger_prompts(&mut board.runner);
    assert_departure_triggers(&board);
}

/// CR 104.3a + CR 104.2a + CR 104.1: a concession that ends the game puts
/// nothing on the stack, though the conceding player's creature left the
/// battlefield. The game began with three players, so it is a multiplayer game
/// to its end (CR 800.1) and the last opponent's concession still takes their
/// objects out of the game (CR 800.4a). Nothing is collected at all: a one-shot
/// delayed "when it leaves the battlefield" ability on that creature is still
/// installed afterwards, since collecting it would have consumed it.
///
/// REVERT-FAILING: without the game-over guard on the concession's collection,
/// the delayed ability is consumed.
#[test]
fn concession_that_ends_the_game_puts_no_trigger_on_the_stack() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE);
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let marker = scenario
        .add_creature(P0, "Leaves Marker", 0, 0)
        .as_enchantment()
        .id();
    let mut runner = scenario.build();
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::GameOver { .. }),
        "reach: P0 and P1 are still in the game"
    );
    install_delayed_gain_life(
        &mut runner,
        marker,
        DelayedTriggerCondition::WhenLeavesPlay { object_id: bear },
    );

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    );
    // Reach guard: the bear left the battlefield with its owner.
    assert!(left_the_game(runner.state(), bear));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().deferred_triggers.is_empty());
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 104.1: the finished game collects nothing, so the one-shot delayed ability is not consumed"
    );
}

/// CR 702.26k: a phased-out permanent owned by a leaving player also leaves the
/// game, but doesn't cause zone-change abilities to trigger. The reach guard is
/// the phased-in bear P2 controlled, which the Demon still sees exiled.
///
/// REVERT-FAILING: without the phased-out departure, the Demon also triggers for
/// the phased-out bear.
#[test]
fn concession_with_a_phased_out_permanent_triggers_nothing_for_it() {
    let Board {
        mut runner,
        demon,
        soulherder,
        owned_bear,
        leaves_marker,
        dies_or_exiled_marker: filtered_leaves_marker,
        ..
    } = board(|_| {});
    install_delayed_gain_life(
        &mut runner,
        leaves_marker,
        DelayedTriggerCondition::WhenLeavesPlay {
            object_id: owned_bear,
        },
    );
    install_delayed_gain_life(
        &mut runner,
        filtered_leaves_marker,
        DelayedTriggerCondition::WhenLeavesPlayFiltered {
            filter: TargetFilter::SpecificObject { id: owned_bear },
            lifetime: DelayedTriggerLifetime::Persistent,
        },
    );
    runner
        .state_mut()
        .objects
        .get_mut(&owned_bear)
        .expect("the bear is on the battlefield")
        .phase_status = PhaseStatus::PhasedOut {
        cause: PhaseOutCause::Directly,
    };

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(left_the_game(runner.state(), owned_bear));

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, demon),
        1,
        "CR 702.26k: only the exiled bear, not the phased-out one, is seen leaving"
    );
    assert_eq!(triggers_from(&runner, soulherder), 1);
    for marker in [leaves_marker, filtered_leaves_marker] {
        assert_eq!(
            triggers_from(&runner, marker),
            0,
            "CR 702.26k: a delayed leaves-the-battlefield ability doesn't see it either"
        );
    }
}

/// How P2 leaves the game in a test.
#[derive(Clone, Copy, Debug)]
enum Departure {
    /// CR 104.3a: P2 concedes.
    Concession,
    /// CR 704.5a: P2 is at 0 life when P0 passes priority.
    ZeroLife,
}

/// CR 800.4a + CR 603.10a: everything P2 owns leaves the game at once. An
/// Extractor Demon P2 owns but P0 controls leaves with P2's other creatures and,
/// looking back, sees them leave in the same event; P0 controls those triggers.
/// The Demon P2 controlled sees them too, but a trigger P2 would control isn't
/// put on the stack (CR 800.4d), and the game doesn't wait on P2.
fn assert_departing_observer_sees_the_others(departure: Departure) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let borrowed_demon = scenario
        .add_creature_from_oracle(P2, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .controlled_by(P0)
        .id();
    let p2_demon = scenario
        .add_creature_from_oracle(P2, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .id();
    scenario.add_creature(P2, "P2 Bear", 2, 2);
    if matches!(departure, Departure::ZeroLife) {
        scenario.with_life(P2, 0);
    }
    let mut runner = scenario.build();

    let action = match departure {
        Departure::Concession => GameAction::Concede { player_id: P2 },
        Departure::ZeroLife => GameAction::PassPriority,
    };
    runner.act(action).expect("P2 leaves the game");
    assert!(runner.state().players[2].is_eliminated);
    assert!(left_the_game(runner.state(), borrowed_demon));
    assert_ne!(
        runner.state().waiting_for.acting_player(),
        Some(P2),
        "{departure:?}: CR 800.4a: the game doesn't wait on a player who left"
    );

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, borrowed_demon),
        2,
        "{departure:?}: CR 603.10a: the departing Demon P0 controlled sees the other two creatures leave with it"
    );
    assert_eq!(
        triggers_from(&runner, p2_demon),
        0,
        "{departure:?}: CR 800.4d: a trigger the departed player would control isn't put on the stack"
    );
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.controller == P0));
}

/// Pins the co-departure reading. On the concession path the look-back latch
/// already keeps the departing Demon on the battlefield; on the state-based
/// action path it is the simultaneity stamp (CR 603.10a) that lets it see the
/// others.
#[test]
fn concession_departing_observer_sees_the_other_permanents_that_leave_with_it() {
    assert_departing_observer_sees_the_others(Departure::Concession);
}

/// REVERT-FAILING: without dropping triggers a departed player would control at
/// collection, P2's own Demon goes on the stack and the game waits on P2 to
/// choose its target.
#[test]
fn losing_to_zero_life_departing_observer_sees_the_other_permanents_that_leave_with_it() {
    assert_departing_observer_sees_the_others(Departure::ZeroLife);
}

/// CR 704.5a + CR 800.4a + CR 603.6c + CR 603.7: delayed abilities on a
/// permanent whose owner loses to a state-based action. "When it leaves the
/// battlefield" sees it leave the game (the reach guard); "when it dies or is
/// exiled" doesn't, since it did neither. No ordinary trigger opens a prompt on
/// this board. A delayed leaves-the-battlefield ability P2 controls triggers
/// too, but isn't put on the stack (CR 800.4d).
///
/// REVERT-FAILING: without the departure gate on the delayed matchers, the
/// "dies or is exiled" ability triggers; without retiring departed-controller
/// delayed contexts, P2's delayed ability goes on the stack.
#[test]
fn losing_to_zero_life_delayed_abilities_read_the_departure_as_leaving_the_game() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let leaves = scenario
        .add_creature(P0, "Leaves Marker", 0, 0)
        .as_enchantment()
        .id();
    let dies_or_exiled = scenario
        .add_creature(P0, "Dies Or Exiled Marker", 0, 0)
        .as_enchantment()
        .id();
    let p2_delayed_source = scenario
        .add_creature(P1, "P2 Delayed Source", 0, 0)
        .as_enchantment()
        .id();
    scenario.with_life(P2, 0);
    let mut runner = scenario.build();
    install_delayed_gain_life_for(
        &mut runner,
        P2,
        p2_delayed_source,
        DelayedTriggerCondition::WhenLeavesPlay { object_id: bear },
    );
    install_delayed_gain_life(
        &mut runner,
        leaves,
        DelayedTriggerCondition::WhenLeavesPlay { object_id: bear },
    );
    install_delayed_gain_life(
        &mut runner,
        dies_or_exiled,
        DelayedTriggerCondition::WhenDiesOrExiled {
            filter: TargetFilter::SpecificObject { id: bear },
            lifetime: DelayedTriggerLifetime::Persistent,
        },
    );

    runner
        .act(GameAction::PassPriority)
        .expect("state-based actions run");
    assert!(runner.state().players[2].is_eliminated);
    drive_trigger_prompts(&mut runner);
    assert_delayed_departure_triggers(&runner, leaves, dies_or_exiled);
    assert_eq!(
        triggers_from(&runner, p2_delayed_source),
        0,
        "CR 800.4d: a delayed ability the departed player would control isn't put on the stack"
    );
}

/// CR 800.4a + CR 603.6c + CR 702.26k: the resolved-rules journal records each
/// owned permanent's leave-the-game move with its departure, so a serialized
/// replay of the concession installs the same records as live play: `LeftGame`
/// for a phased-in permanent, `LeftGamePhasedOut` for a phased-out one, and
/// `Moved` for the permanent the leaver controlled but didn't own (it is exiled).
/// It also records that the owned ones are then no longer in the game (CR 400.11).
///
/// REVERT-FAILING: stamping the departure after the move journals it leaves the
/// recorded commands, and so the replayed records, at `Moved`.
#[test]
fn concession_journal_records_and_replays_the_departure() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let phased_in = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let phased_out = scenario.add_creature(P2, "P2 Phased Bear", 2, 2).id();
    let borrowed = scenario
        .add_creature(P1, "P1 Bear", 2, 2)
        .controlled_by(P2)
        .id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&phased_out)
        .expect("the bear is on the battlefield")
        .phase_status = PhaseStatus::PhasedOut {
        cause: PhaseOutCause::Directly,
    };
    let before = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");

    let commands: Vec<ResolvedRulesCommand> = runner
        .state()
        .resolved_rules_journal
        .entries_since(journal_start)
        .into_iter()
        .map(std::sync::Arc::unwrap_or_clone)
        .filter_map(|entry| match entry.command {
            Some(
                command @ (ResolvedRulesCommand::ZoneChange(_)
                | ResolvedRulesCommand::ObjectCease(_)),
            ) => Some(command),
            _ => None,
        })
        .collect();
    let mut replayed = before.clone();
    for command in &commands {
        let wire = serde_json::to_string(command).expect("the command serializes");
        let command: ResolvedRulesCommand =
            serde_json::from_str(&wire).expect("the command deserializes");
        apply_command(&mut replayed, &command).expect("the command replays");
    }
    for state in [runner.state(), &replayed] {
        assert!(left_the_game(state, phased_in));
        assert!(left_the_game(state, phased_out));
        assert_eq!(state.objects[&borrowed].zone, Zone::Exile);
    }

    for (id, expected) in [
        (phased_in, ZoneDeparture::LeftGame),
        (phased_out, ZoneDeparture::LeftGamePhasedOut),
        (borrowed, ZoneDeparture::Moved),
    ] {
        let live = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .rev()
            .find(|record| record.object_id == id)
            .expect("the live move is recorded");
        assert_eq!(live.departure, expected, "{id:?}: live record");
        let replayed_record = replayed
            .zone_changes_this_turn
            .iter()
            .rev()
            .find(|record| record.object_id == id)
            .expect("the replayed move is recorded");
        assert_eq!(
            replayed_record.departure, expected,
            "{id:?}: the replayed record matches live play"
        );
    }
}

const ACT_OF_AGGRESSION_ORACLE: &str = "Gain control of target creature an opponent controls \
     until end of turn. Untap that creature. It gains haste until end of turn.";

/// CR 603.10a + CR 603.3a + CR 800.4a + CR 800.4d: P2 steals P0's Extractor
/// Demon with a real control-changing spell, then concedes while owning a bear.
/// The bear leaves the game in the same event that ends P2's control effects
/// (CR 800.4a), and the stolen Demon's leaves-the-battlefield ability looks back
/// to its source as it was immediately before that event, which P2 controlled:
/// P2 controls that trigger, and it isn't put on the stack. Control then
/// reverts and the Demon stays with P0, which puts no trigger of its own on the
/// stack for the bear. P0's other Demon is the reach guard: it sees the bear
/// leave and triggers under P0.
///
/// REVERT-FAILING: collecting the departure against the post-revert board gives
/// the stolen Demon's trigger to P0.
#[test]
fn concession_after_stealing_an_observer_retires_the_stolen_observers_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let stolen_demon = scenario
        .add_creature_from_oracle(P0, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .id();
    let p0_demon = scenario
        .add_creature_from_oracle(P0, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .id();
    let bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let aggression = scenario
        .add_spell_to_hand_from_oracle(P2, "Act of Aggression", true, ACT_OF_AGGRESSION_ORACLE)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    // P0 and P1 pass; P2 receives priority and steals the Demon.
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes to P2");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    runner
        .cast(aggression)
        .target_object(stolen_demon)
        .resolve();
    // Reach guard: the control effect is live.
    assert_eq!(runner.state().objects[&stolen_demon].controller, P2);
    assert!(runner.state().stack.is_empty());

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(left_the_game(runner.state(), bear));
    assert_eq!(
        runner.state().objects[&stolen_demon].controller,
        P0,
        "CR 800.4a: the control effect ended and the Demon reverted to P0"
    );
    assert_eq!(zone(&runner, stolen_demon), Zone::Battlefield);

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, p0_demon),
        1,
        "CR 603.6c: P0's own Demon sees the bear leave the game"
    );
    assert_eq!(
        triggers_from(&runner, stolen_demon),
        0,
        "CR 603.3a + CR 800.4d: the stolen Demon's trigger was P2's, and P2 left"
    );
}

const BECOME_MONARCH_ORACLE: &str = "Whenever you become the monarch, you gain 1 life.";

/// CR 603.10 + CR 726.4: only the departure is looked back on. When the monarch
/// concedes, the active player becomes the monarch as the conceding player
/// leaves, and a "whenever you become the monarch" ability is checked against
/// the game immediately after: a creature P2 owned already left with P2, so it
/// doesn't trigger, though P0 controlled it.
///
/// Pins that the look-back latch reads only the departure, not the rest of the
/// player-leaves-game events.
#[test]
fn concession_monarch_observer_that_left_with_its_owner_does_not_trigger() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = scenario
        .add_creature_from_oracle(P2, "Monarch Watcher", 2, 2, BECOME_MONARCH_ORACLE)
        .controlled_by(P0)
        .id();
    let own_watcher = scenario
        .add_creature_from_oracle(P0, "P0 Monarch Watcher", 2, 2, BECOME_MONARCH_ORACLE)
        .id();
    let mut runner = scenario.build();
    runner.state_mut().monarch = Some(P2);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    // Reach guard: the monarchy passed to P0 and the watcher left the game.
    assert_eq!(runner.state().monarch, Some(P0));
    assert!(left_the_game(runner.state(), watcher));

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, own_watcher),
        1,
        "reach guard: P0's own watcher sees P0 become the monarch"
    );
    assert_eq!(triggers_from(&runner, watcher), 0);
}

/// CR 603.10 + CR 726.4 + CR 800.4a: P2 steals P0's "whenever you become the
/// monarch" creature with a real control-changing spell, is the monarch, and
/// concedes. Immediately after, P0 controls the creature again and is the
/// monarch, so its ability triggers under P0.
///
/// Pins that the look-back latch reads only the departure: read against the
/// latched observers, the creature would still be P2's and be retired with P2.
#[test]
fn concession_monarch_observer_that_reverted_to_the_new_monarch_triggers() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = scenario
        .add_creature_from_oracle(P0, "Monarch Watcher", 2, 2, BECOME_MONARCH_ORACLE)
        .id();
    let aggression = scenario
        .add_spell_to_hand_from_oracle(P2, "Act of Aggression", true, ACT_OF_AGGRESSION_ORACLE)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes to P2");
    }
    runner.cast(aggression).target_object(watcher).resolve();
    assert_eq!(runner.state().objects[&watcher].controller, P2);
    runner.state_mut().monarch = Some(P2);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(runner.state().monarch, Some(P0));
    assert_eq!(runner.state().objects[&watcher].controller, P0);

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, watcher),
        1,
        "CR 726.4: P0 controls the watcher and became the monarch"
    );
}

const HARSH_MERCY_ORACLE: &str = "Each player chooses a creature type. Destroy all creatures that aren't of a type chosen this way. They can't be regenerated.";
const EXILE_FROM_ANYWHERE_ORACLE: &str =
    "Whenever a card is put into exile from anywhere, you gain 1 life.";

/// CR 800.4a + CR 608.2n: P0's Harsh Mercy is paused on P0's own creature-type
/// choice when P0 concedes. The spell leaves the game with its owner; it is not
/// exiled, so P1's "put into exile from anywhere" watcher doesn't see it. The
/// reach guard is the creature P1 owns and P0 controlled, which is exiled once
/// P0's control ends and which the watcher does see.
///
/// REVERT-FAILING: moving the paused spell without its leave-the-game departure
/// reports it as exiled and the watcher triggers for it too.
#[test]
fn concession_with_a_paused_spell_does_not_exile_it() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let mercy = scenario
        .add_spell_to_hand_from_oracle(P0, "Harsh Mercy", false, HARSH_MERCY_ORACLE)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let watcher = scenario
        .add_creature_from_oracle(P1, "Exile Watcher", 1, 1, EXILE_FROM_ANYWHERE_ORACLE)
        .id();
    let borrowed = scenario
        .add_creature(P1, "P1 Bear", 2, 2)
        .controlled_by(P0)
        .id();
    let mut runner = scenario.build();

    runner.cast(mercy).commit();
    for _ in 0..12 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to resolve Harsh Mercy");
    }
    // Reach guard: the spell is resolving, paused on a player's choice.
    assert!(
        !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "Harsh Mercy pauses on a creature-type choice: {:?}",
        runner.state().waiting_for
    );

    runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");
    assert!(is_in_no_zone(runner.state(), mercy));
    assert_eq!(zone(&runner, borrowed), Zone::Exile);

    // CR 608.2m + CR 800.4g + CR 800.4h: the started resolution finishes. The
    // next player in turn order elects a substitute for P0's creature-type
    // choice, and the remaining seats answer before triggers are put on the
    // stack.
    let mut answered = 0;
    while let WaitingFor::NamedChoice { options, .. } = &runner.state().waiting_for {
        let choice = options[0].clone();
        runner
            .act(GameAction::ChooseOption { choice })
            .expect("answer the owed table choice");
        answered += 1;
        assert!(answered <= 8, "the table choices did not finish");
    }
    assert!(answered > 0, "the owed table choices are answered");
    assert!(left_the_game(runner.state(), mercy));
    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, watcher),
        1,
        "CR 800.4a: only the bear P0 controlled was exiled; Harsh Mercy left the game"
    );
}

const WORD_OF_SEIZING_ORACLE: &str =
    "Untap target permanent and gain control of it until end of turn.";
const GRAFTED_WARGEAR_ORACLE: &str = "Equipped creature gets +3/+2.\n\
     Whenever this Equipment becomes unattached from a permanent, sacrifice that permanent.\n\
     Equip {0}";

/// CR 603.10c + CR 603.3a + CR 800.4a + CR 800.4d: on P2's turn, P2 steals P0's
/// Grafted Wargear with Word of Seizing, equips it to P2's bear, and leaves the
/// game by `loss`. The bear leaves the game and the Wargear becomes unattached
/// in the same event that ends P2's control effects. "Becomes unattached" looks
/// back in time, so the ability is P2's, the Wargear's controller immediately
/// before, and it isn't put on the stack; the Wargear then reverts to P0. The
/// `Unattached` event is not a zone change, so only the occurrence claim keeps
/// the caller's later scan from collecting it again under P0.
///
/// REVERT-FAILING: reading the departure's `Unattached` event against the
/// post-revert board gives the Wargear's trigger to P0.
fn assert_stolen_equipment_unattach_retired(loss: Loss) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest", "Forest", "Forest"]);
    }
    let wargear = scenario
        .add_artifact_from_oracle(P0, "Grafted Wargear", GRAFTED_WARGEAR_ORACLE)
        .with_subtypes(vec!["Equipment"])
        .id();
    let bear = scenario.add_creature(P2, "P2 Bear", 2, 2).id();
    let seizing = scenario
        .add_spell_to_hand_from_oracle(P2, "Word of Seizing", true, WORD_OF_SEIZING_ORACLE)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = scenario.build();

    // Advance to P2's main phase (P0, then P1, then P2 in turn order).
    for _ in 0..2 {
        runner.advance_to_upkeep();
        runner.advance_to_phase(Phase::PreCombatMain);
    }
    assert_eq!(runner.state().active_player, P2, "reach guard: P2's turn");

    runner.cast(seizing).target_object(wargear).resolve();
    assert_eq!(runner.state().objects[&wargear].controller, P2);
    let equip = runner.state().objects[&wargear]
        .abilities
        .iter()
        .position(|ability| {
            ability
                .description
                .as_deref()
                .is_some_and(|description| description.contains("Equip"))
        })
        .expect("Grafted Wargear carries an Equip ability");
    runner
        .activate(wargear, equip)
        .target_object(bear)
        .resolve();
    // Reach guard: P2's Wargear is attached to P2's bear.
    assert_eq!(
        runner.state().objects[&wargear].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(bear))
    );
    assert!(runner.state().stack.is_empty());

    lose_the_game(&mut runner, &[P2], loss);
    assert!(left_the_game(runner.state(), bear));
    assert_eq!(
        runner.state().objects[&wargear].attached_to,
        None,
        "the Wargear became unattached"
    );
    assert_eq!(
        runner.state().objects[&wargear].controller,
        P0,
        "CR 800.4a: the control effect ended and the Wargear reverted to P0"
    );

    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, wargear),
        0,
        "CR 603.10c + CR 800.4d: the unattach trigger was P2's, and P2 left"
    );
    assert!(runner.state().deferred_triggers.is_empty());
}

#[test]
fn concession_after_stealing_equipment_retires_its_unattach_trigger() {
    assert_stolen_equipment_unattach_retired(Loss::Concede);
}

#[test]
fn zero_life_after_stealing_equipment_retires_its_unattach_trigger() {
    assert_stolen_equipment_unattach_retired(Loss::ZeroLife);
}

/// How the losing players leave the game in a stolen-observer test.
#[derive(Clone, Copy, Debug)]
enum Loss {
    /// CR 104.3a: the player concedes.
    Concede,
    /// CR 704.5a: the player is at 0 life and loses to the state-based action
    /// at the next priority boundary.
    ZeroLife,
}

/// A board with `players` seats where P0 controls two Extractor Demons (the
/// "unstolen" observer and the one P2 steals) and the `leavers` own one bear each.
/// P2 steals P0's Demon with a real control-changing spell, so the stolen Demon
/// is controlled by P2 at the moment P2 leaves.
struct StolenObserverBoard {
    runner: GameRunner,
    stolen_demon: ObjectId,
    unstolen_demon: ObjectId,
    bears: Vec<ObjectId>,
}

fn red_mana(amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

fn black_mana(amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
        .collect()
}

fn stolen_observer_board(players: u8, leavers: &[PlayerId]) -> StolenObserverBoard {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let stolen_demon = scenario.add_real_card(P0, "Extractor Demon", Zone::Battlefield, db);
    let unstolen_demon = scenario.add_real_card(P0, "Extractor Demon", Zone::Battlefield, db);
    // SYNTHETIC: a vanilla 2/2 per leaver, the permanent each leaver owns.
    let bears = leavers
        .iter()
        .map(|player| {
            scenario
                .add_creature(*player, &format!("{player:?} Bear"), 2, 2)
                .id()
        })
        .collect();
    let aggression = scenario.add_real_card(P2, "Turn Against", Zone::Hand, db);
    scenario.with_mana_pool(P2, red_mana(5));
    let mut runner = scenario.build();
    // P0 and P1 pass; P2 receives priority and steals the Demon.
    for _ in 0..2 {
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes to P2");
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P2 }
    );
    runner
        .cast(aggression)
        .target_object(stolen_demon)
        .resolve();
    // Reach guard: the control effect is live and P2 has priority again.
    assert_eq!(runner.state().objects[&stolen_demon].controller, P2);
    assert!(runner.state().stack.is_empty());
    StolenObserverBoard {
        runner,
        stolen_demon,
        unstolen_demon,
        bears,
    }
}

/// Make every player in `leavers` leave the game by `loss`, through the public
/// actions, with P2 holding priority.
fn lose_the_game(runner: &mut GameRunner, leavers: &[PlayerId], loss: Loss) {
    match loss {
        Loss::Concede => {
            for player in leavers {
                runner
                    .act(GameAction::Concede { player_id: *player })
                    .expect("the player concedes");
            }
        }
        Loss::ZeroLife => {
            for player in leavers {
                runner
                    .state_mut()
                    .players
                    .iter_mut()
                    .find(|candidate| candidate.id == *player)
                    .expect("seat exists")
                    .life = 0;
            }
            runner
                .act(GameAction::PassPriority)
                .expect("the pass reaches the state-based-action check");
        }
    }
}

/// CR 603.10a + CR 603.3a + CR 800.4a + CR 800.4d: P2 steals P0's Extractor
/// Demon and then leaves the game owning a bear, by each route a player can
/// leave. The bear leaves in the same event that ends P2's control effects, so
/// the stolen Demon's leaves-the-battlefield ability looks back to a source P2
/// controlled: P2 controls that trigger, and it isn't put on the stack. P0's
/// other Demon is the reach guard and triggers exactly once for the bear.
fn assert_stolen_observer_retired(loss: Loss) {
    let mut board = stolen_observer_board(3, &[P2]);
    lose_the_game(&mut board.runner, &[P2], loss);
    let runner = &mut board.runner;
    assert!(runner.state().players[2].is_eliminated, "{loss:?}");
    assert!(left_the_game(runner.state(), board.bears[0]), "{loss:?}");
    assert_eq!(
        runner.state().objects[&board.stolen_demon].controller,
        P0,
        "{loss:?}: the control effect ended"
    );
    drive_trigger_prompts(runner);
    assert_eq!(
        triggers_from(runner, board.unstolen_demon),
        1,
        "{loss:?}: CR 603.6c: P0's own Demon sees the bear leave the game once"
    );
    assert_eq!(
        triggers_from(runner, board.stolen_demon),
        0,
        "{loss:?}: CR 603.3a + CR 800.4d: the stolen Demon's trigger was P2's, and P2 left"
    );
}

/// REVERT-FAILING (zero-life loss): collecting the departure against the board
/// after the control effects ended gives the stolen Demon's trigger to P0.
#[test]
fn zero_life_after_stealing_an_observer_retires_the_stolen_observers_trigger() {
    assert_stolen_observer_retired(Loss::ZeroLife);
}

/// The concession twin of the zero-life row above, through the same helper.
#[test]
fn concession_after_stealing_an_observer_retires_the_stolen_observers_trigger_by_the_same_helper() {
    assert_stolen_observer_retired(Loss::Concede);
}

/// CR 704.3 + CR 603.10a: P1 and P2 lose at once in a four-player game, each
/// owning a bear; P2 holds the stolen Demon. One state-based-action event takes
/// both players out, so both bears leave together: P0's Demon sees each bear
/// once, and the stolen Demon triggers for neither.
#[test]
fn two_players_losing_at_zero_life_at_once_each_trigger_the_survivors_observer_once() {
    let mut board = stolen_observer_board(4, &[P1, P2]);
    lose_the_game(&mut board.runner, &[P1, P2], Loss::ZeroLife);
    let runner = &mut board.runner;
    assert!(runner.state().players[1].is_eliminated);
    assert!(runner.state().players[2].is_eliminated);
    assert!(!runner.state().players[0].is_eliminated);
    drive_trigger_prompts(runner);
    assert_eq!(
        triggers_from(runner, board.unstolen_demon),
        2,
        "CR 603.6c: P0's Demon sees each of the two bears leave once"
    );
    assert_eq!(
        triggers_from(runner, board.stolen_demon),
        0,
        "CR 800.4d: the stolen Demon's triggers were P2's"
    );
}

/// CR 510.2 + CR 704.5a + CR 603.10a: the combat-damage route. P1 steals one of
/// P0's two Extractor Demons, owns a bear, and loses to P0's unblocked attacker
/// at the combat-damage state-based-action check. The bear leaves in the same
/// event that ends P1's control effects, so P0's other Demon triggers once and
/// the stolen Demon triggers for nothing.
#[test]
fn combat_damage_loss_after_stealing_an_observer_retires_the_stolen_observers_trigger() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let stolen_demon = scenario.add_real_card(P0, "Extractor Demon", Zone::Battlefield, db);
    let unstolen_demon = scenario.add_real_card(P0, "Extractor Demon", Zone::Battlefield, db);
    // SYNTHETIC: a vanilla 2/2 P1 owns, and a vanilla 3/3 attacker.
    let bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let raider = scenario.add_creature(P0, "Raider", 3, 3).id();
    let turn_against = scenario.add_real_card(P1, "Turn Against", Zone::Hand, db);
    scenario.with_mana_pool(P1, red_mana(5));
    scenario.with_life(P1, 3);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("priority passes to P1");
    runner
        .cast(turn_against)
        .target_object(stolen_demon)
        .resolve();
    assert_eq!(runner.state().objects[&stolen_demon].controller, P1);
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes toward combat");
    }
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(raider, AttackTarget::Player(P1))],
            bands: vec![],
        })
        .expect("P0 attacks P1");
    for _ in 0..12 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blocks");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes toward combat damage");
            }
            other => panic!("unexpected prompt in combat: {other:?}"),
        }
    }
    assert!(runner.state().players[1].is_eliminated);
    assert!(left_the_game(runner.state(), bear));
    assert_eq!(runner.state().objects[&stolen_demon].controller, P0);
    drive_trigger_prompts(&mut runner);
    assert_eq!(
        triggers_from(&runner, unstolen_demon),
        1,
        "CR 603.6c: P0's Demon sees the bear leave once"
    );
    assert_eq!(
        triggers_from(&runner, stolen_demon),
        0,
        "CR 603.10a + CR 800.4d: the stolen Demon's trigger was P1's"
    );
}

/// CR 704.3 + CR 704.4 + CR 603.3: a caster below 1 life finishes their own spell.
/// P1 is at 1 life, owns a Grizzly Bears, and casts Ad Nauseam; the revealed
/// card costs P1 2 life and Ad Nauseam asks whether to repeat. No player would
/// receive priority during the resolution, so P1 is still in the game and answers.
/// The spell then finishes and P1 loses (CR 704.5a). The ability the departure
/// triggered, P0's Super Shredder seeing the Bears leave the game, is on the
/// stack before any player has priority, and nothing is left waiting.
#[test]
fn a_caster_below_one_life_finishes_the_spell_before_the_departure_triggers_go_on_the_stack() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let shredder = scenario.add_real_card(P0, "Super Shredder", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    let nauseam = scenario.add_real_card(P1, "Ad Nauseam", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        (0..5)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.with_life(P1, 1);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("priority passes to P1");
    runner.cast(nauseam).commit();
    for _ in 0..3 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Ad Nauseam resolves");
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::RepeatDecision { player: P1, .. }
        ),
        "P1 decides whether to repeat: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[1].life, -1);
    assert!(
        !runner.state().players[1].is_eliminated,
        "CR 104.3b: no player would receive priority yet"
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P1 stops repeating");
    assert!(
        runner.state().players[1].is_eliminated,
        "CR 704.5a: P1 loses once Ad Nauseam has resolved: {:?}",
        runner.state().waiting_for
    );
    assert!(left_the_game(runner.state(), bears));
    assert!(
        runner.state().deferred_triggers.is_empty(),
        "the departure's triggers are not left waiting"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        triggers_from(&runner, shredder),
        1,
        "CR 603.6c: Super Shredder saw the Bears leave the game, once, and its ability is on \
         the stack"
    );
}

/// CR 704.5a + CR 603.2c + CR 603.10a: the sandbox's state-based-action check.
/// P2 steals one of P0's two Extractor Demons, owns a bear, and is at 0 life when
/// the debug action runs the check and the trigger scan that follows it. The
/// departure is collected once: P0's other Demon triggers once and the stolen
/// Demon triggers for nothing; the follow-up scan does not collect it again.
#[test]
fn debug_state_based_actions_collect_a_departure_once_and_retire_the_stolen_observers_trigger() {
    let mut board = stolen_observer_board(3, &[P2]);
    let runner = &mut board.runner;
    runner.state_mut().debug_mode = true;
    runner.state_mut().players[2].life = 0;
    runner
        .act(GameAction::Debug(
            engine::types::actions::DebugAction::RunStateBasedActions,
        ))
        .expect("the debug state-based-action check runs");
    assert!(runner.state().players[2].is_eliminated);
    assert!(left_the_game(runner.state(), board.bears[0]));
    drive_trigger_prompts(runner);
    assert_eq!(
        triggers_from(runner, board.unstolen_demon),
        1,
        "CR 603.2c: P0's Demon sees the bear leave once"
    );
    assert_eq!(
        triggers_from(runner, board.stolen_demon),
        0,
        "CR 603.10a + CR 800.4d: the stolen Demon's trigger was P2's"
    );
    assert!(runner.state().deferred_triggers.is_empty());
}

/// CR 704.3 + CR 603.2c + CR 603.10a: one state-based-action event, one "one or
/// more" trigger. P0 controls Nefarious Imp ("Whenever one or more permanents
/// you control leave the battlefield, scry 1."), their own Grizzly Bears, and
/// P1's Colossal Dreadmaw, taken with Turn Against. P0's Earthquake for 2
/// ("Earthquake deals X damage to each creature without flying and each
/// player.") leaves P1 at 0 life and the Bears with lethal damage; the flying
/// Imp and the 6/6 survive the damage. The next state-based-action check makes
/// P1 lose, so the Dreadmaw leaves the game with its owner, and destroys the
/// Bears. The check is one event (the engine stamps it as one, CR 704.3): both
/// are permanents P0 controlled leaving in it, so the Imp triggers once.
#[test]
fn a_loss_and_a_death_in_one_state_based_action_event_trigger_one_or_more_once() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let imp = scenario.add_real_card(P0, "Nefarious Imp", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let dreadmaw = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let turn_against = scenario.add_real_card(P0, "Turn Against", Zone::Hand, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(8));
    scenario.with_life(P1, 2);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    runner.cast(turn_against).target_object(dreadmaw).resolve();
    assert_eq!(runner.state().objects[&dreadmaw].controller, P0);
    runner.cast(earthquake).x(2).commit();
    for _ in 0..4 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[1].is_eliminated);
    assert!(left_the_game(runner.state(), dreadmaw));
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, imp), Zone::Battlefield);
    let imp_triggers = |runner: &GameRunner| {
        let queued = runner
            .state()
            .pending_trigger_order
            .iter()
            .flat_map(|order| order.groups.iter())
            .flat_map(|group| group.triggers.iter())
            .filter(|context| context.pending.source_id == imp)
            .count();
        queued + triggers_from(runner, imp)
    };
    assert_eq!(
        imp_triggers(&runner),
        1,
        "one event, one Imp trigger: {:?}",
        runner.state().waiting_for
    );
    drive_trigger_prompts(&mut runner);
    assert_eq!(triggers_from(&runner, imp), 1);
    assert!(runner.state().deferred_triggers.is_empty());
}

/// Profane Memento ("Whenever a creature card is put into an opponent's
/// graveyard from anywhere, you gain 1 life.") and Steal Artifact ("Enchant
/// artifact", "You control enchanted artifact.") on a three-player board where
/// `memento_owner` owns the Memento and the other of P0 and P1 owns the Aura
/// on it. P2 controls a Grizzly Bears. P0's Earthquake for 2 ("Earthquake deals
/// X damage to each creature without flying and each player.") leaves only P1
/// at lethal life, so one state-based-action check has P1 lose and the Bears
/// die. Returns how many Memento triggers wait or are on the stack, and who
/// controls them.
fn memento_triggers_when_the_aura_owner_leaves(memento_owner: PlayerId) -> Vec<PlayerId> {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let aura_owner = if memento_owner == P0 { P1 } else { P0 };
    let memento = scenario.add_real_card(memento_owner, "Profane Memento", Zone::Battlefield, db);
    let steal = scenario.add_real_card(aura_owner, "Steal Artifact", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(8));
    scenario.with_life(P1, 2);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    // Fixture: the Aura on the artifact (CR 303.4), its control effect applied.
    {
        let state = runner.state_mut();
        state.objects.get_mut(&steal).unwrap().attached_to = Some(AttachTarget::Object(memento));
        state
            .objects
            .get_mut(&memento)
            .unwrap()
            .attachments
            .push(steal);
        state.layers_dirty.mark_full();
        engine::game::layers::flush_layers(state);
    }
    assert_eq!(
        runner.state().objects[&memento].controller,
        aura_owner,
        "reach guard: Steal Artifact gives its owner the Memento"
    );
    runner.cast(earthquake).x(2).commit();
    for _ in 0..4 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[1].is_eliminated);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    let state = runner.state();
    let mut controllers: Vec<PlayerId> = state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == memento)
        .map(|context| context.pending.controller)
        .collect();
    controllers.extend(
        state
            .stack
            .iter()
            .filter(|entry| entry.source_id == memento)
            .map(|entry| entry.controller),
    );
    controllers
}

/// CR 603.6c + CR 603.10 + CR 603.3a: an ability that triggers when a card is
/// put into a zone "from anywhere" is never a leaves-the-battlefield ability,
/// even for a card put there from the battlefield: it looks at the game after
/// the event, and its controller is the one it has then. P1's Steal Artifact
/// leaves with them in the state-based-action check that kills the Bears, so P0
/// controls their own Memento again and gains the life, once.
#[test]
fn a_from_anywhere_observer_reverted_by_a_departure_triggers_once_for_its_owner() {
    assert_eq!(memento_triggers_when_the_aura_owner_leaves(P0), vec![P0]);
}

/// CR 603.6c + CR 603.10: the same board with the Memento owned by the player
/// who leaves. A "from anywhere" ability reads the game immediately after the
/// event, where the Memento is gone with its owner (CR 800.4a), so it triggers
/// for nobody.
#[test]
fn a_from_anywhere_observer_that_left_with_its_owner_does_not_trigger() {
    assert_eq!(
        memento_triggers_when_the_aura_owner_leaves(P1),
        Vec::<PlayerId>::new()
    );
}

fn finish_metamorph_entry_after_concession(
    runner: &mut GameRunner,
    metamorph: ObjectId,
    bears: ObjectId,
    copy_source: ObjectId,
    origin: Zone,
) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P0,
                kind: ReplacementChoiceKind::OptionalBranch,
                candidates,
                ..
            } if candidates.len() == 2 && candidates.iter().all(|option| option.source_id == metamorph)
        ),
        "expected P0's Metamorph copy replacement, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(zone(runner, metamorph), origin);
    assert_eq!(zone(runner, bears), origin);
    assert_eq!(zone(runner, copy_source), Zone::Battlefield);

    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes while the Metamorph replacement is pending");
    assert!(runner.state().players[2].is_eliminated);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 accepts the Metamorph replacement");
    let WaitingFor::CopyTargetChoice {
        player: P0,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's Metamorph copy choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, metamorph);
    // CR 707.5 + CR 614.12a: the Metamorph copies a permanent already on
    // the battlefield, not another creature entering in the same event.
    assert_eq!(zone(runner, bears), origin);
    assert!(!valid_targets.contains(&bears));
    assert_eq!(zone(runner, copy_source), Zone::Battlefield);
    assert!(valid_targets.contains(&copy_source));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(copy_source)),
        })
        .expect("P0 chooses the pre-existing permanent");

    assert_eq!(zone(runner, bears), Zone::Battlefield);
    assert_eq!(zone(runner, metamorph), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&metamorph].name,
        runner.state().objects[&copy_source].name
    );
}

fn count_and_resolve_entry_triggers(runner: &mut GameRunner, observer: ObjectId) -> usize {
    drive_trigger_prompts(runner);
    assert!(
        runner
            .state()
            .stack
            .iter()
            .all(|entry| entry.source_id == observer && entry.controller == P0),
        "only P0's observer triggers may remain after the entry spell resolves"
    );
    let count = triggers_from(runner, observer);
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the spell and its triggers must finish at priority, got {:?}",
        runner.state().waiting_for
    );
    count
}

/// Whose Hushbringer is on the board of the Rise rows, if any.
#[derive(Clone, Copy, PartialEq)]
enum RiseSuppressor {
    None,
    /// P2 owns and controls it.
    OwnedByLeaver,
    /// P0 owns it and P2 controls it through Turn Against.
    BorrowedByLeaver,
}

/// P0 resolves Rise of the Dark Realms with the Bears and Metamorph in the
/// graveyard and Runeclaw Bear already on the battlefield as the copy choice.
/// P2 concedes at the optional replacement, before the creatures enter.
fn diviner_triggers_after_a_concession_mid_rise(
    diviner_owner: PlayerId,
    suppressor: RiseSuppressor,
) -> usize {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let metamorph = scenario.add_real_card(P0, "Phyrexian Metamorph", Zone::Graveyard, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let runeclaw = scenario.add_real_card(P0, "Runeclaw Bear", Zone::Battlefield, db);
    let diviner = scenario.add_real_card(diviner_owner, "Twilight Diviner", Zone::Battlefield, db);
    let hushbringer = match suppressor {
        RiseSuppressor::None => None,
        RiseSuppressor::OwnedByLeaver => {
            Some(scenario.add_real_card(P2, "Hushbringer", Zone::Battlefield, db))
        }
        RiseSuppressor::BorrowedByLeaver => {
            Some(scenario.add_real_card(P0, "Hushbringer", Zone::Battlefield, db))
        }
    };
    let turn_against = scenario.add_real_card(P0, "Turn Against", Zone::Hand, db);
    // P2's own Turn Against, cast on P0's Hushbringer during P0's turn.
    let p2_turn_against = scenario.add_real_card(P2, "Turn Against", Zone::Hand, db);
    scenario.with_mana_pool(P2, red_mana(6));
    let rise = scenario.add_real_card(P0, "Rise of the Dark Realms", Zone::Hand, db);
    let mut pool = red_mana(5);
    pool.extend((0..9).map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    if let (RiseSuppressor::BorrowedByLeaver, Some(hushbringer)) = (suppressor, hushbringer) {
        // CR 117.3d: stage P2's priority after the preceding players pass; P2
        // casts Turn Against ("Gain control of target creature until end of
        // turn.") at instant speed through the public action path, then
        // priority returns to P0.
        {
            let state = runner.state_mut();
            state.priority_player = P2;
            state.waiting_for = WaitingFor::Priority { player: P2 };
        }
        runner
            .cast(p2_turn_against)
            .target_object(hushbringer)
            .resolve();
        {
            let state = runner.state_mut();
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        assert_eq!(
            runner.state().objects[&hushbringer].controller,
            P2,
            "reach guard: P2 controls P0's Hushbringer through Turn Against"
        );
    }
    if diviner_owner != P0 {
        runner.cast(turn_against).target_object(diviner).resolve();
    }
    assert_eq!(runner.state().objects[&diviner].controller, P0);

    runner.cast(rise).commit();
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Rise of the Dark Realms resolves");
    }
    finish_metamorph_entry_after_concession(
        &mut runner,
        metamorph,
        bears,
        runeclaw,
        Zone::Graveyard,
    );
    assert_eq!(zone(&runner, rise), Zone::Graveyard);
    if diviner_owner == P2 {
        assert!(left_the_game(runner.state(), diviner));
    } else {
        assert_eq!(zone(&runner, diviner), Zone::Battlefield);
    }
    // CR 800.4a: P2's own Hushbringer leaves; the borrowed one returns to
    // P0's control without leaving the battlefield.
    if let Some(hushbringer) = hushbringer {
        if suppressor == RiseSuppressor::BorrowedByLeaver {
            assert_eq!(zone(&runner, hushbringer), Zone::Battlefield);
            assert_eq!(runner.state().objects[&hushbringer].controller, P0);
        } else {
            assert!(left_the_game(runner.state(), hushbringer));
        }
    }

    count_and_resolve_entry_triggers(&mut runner, diviner)
}

/// CR 603.6c + CR 603.10: a "from anywhere" ability is read in the game after
/// the event, so a permanent that left the battlefield in it, the moving
/// source included, does not trigger. P1 owns a Profane Memento that P0
/// controls through their Steal Artifact; March of the Machines ("Each
/// noncreature artifact is an artifact creature with power and toughness each
/// equal to its mana value.") makes it a 1/1 creature. P0's Earthquake for 2
/// leaves only P2 at lethal life, so in one state-based-action check P2 loses
/// and the Memento dies into P1's graveyard, an opponent's. It is not on the
/// battlefield after that, so it does not trigger for itself.
#[test]
fn a_from_anywhere_source_that_died_in_the_event_does_not_trigger_for_itself() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let memento = scenario.add_real_card(P1, "Profane Memento", Zone::Battlefield, db);
    let steal = scenario.add_real_card(P0, "Steal Artifact", Zone::Battlefield, db);
    scenario.add_real_card(P0, "March of the Machines", Zone::Battlefield, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(8));
    scenario.with_life(P2, 2);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.objects.get_mut(&steal).unwrap().attached_to = Some(AttachTarget::Object(memento));
        state
            .objects
            .get_mut(&memento)
            .unwrap()
            .attachments
            .push(steal);
        state.layers_dirty.mark_full();
        engine::game::layers::flush_layers(state);
    }
    assert_eq!(
        runner.state().objects[&memento].controller,
        P0,
        "reach guard: Steal Artifact gives P0 the Memento"
    );
    assert!(
        runner.state().objects[&memento]
            .card_types
            .core_types
            .contains(&engine::types::card_type::CoreType::Creature),
        "reach guard: March of the Machines makes the Memento a creature"
    );
    runner.cast(earthquake).x(2).commit();
    for _ in 0..4 {
        if runner.state().players[2].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(zone(&runner, memento), Zone::Graveyard);
    let state = runner.state();
    let queued = state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == memento)
        .count();
    assert_eq!(queued + triggers_from(&runner, memento), 0);
}

/// CR 603.6c + CR 603.10 + CR 400.7: a "from anywhere" ability that functions
/// in the graveyard belongs to the object that is there. P0 controls Dread
/// ("When Dread is put into a graveyard from anywhere, shuffle it into its
/// owner's library.") and has cast Clone as a copy of it; P0's
/// Earthquake for 6 leaves only P2 at lethal life, so in one state-based-action
/// check P2 loses and both 6/6 creatures die. The Dread card has the ability in
/// the graveyard and triggers once; the Clone card there does not.
#[test]
fn a_copy_of_a_from_anywhere_ability_does_not_trigger_from_the_graveyard() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dread = scenario.add_real_card(P0, "Dread", Zone::Battlefield, db);
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    let mut pool = red_mana(9);
    pool.extend((0..4).map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])));
    pool.extend((0..4).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_life(P2, 6);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    runner.cast(clone).commit();
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("P0 has the Clone enter as a copy");
            }
            WaitingFor::CopyTargetChoice { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(engine::types::ability::TargetRef::Object(dread)),
                    })
                    .expect("P0 copies Dread");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes while the Clone resolves");
            }
            _ => break,
        }
    }
    assert_eq!(zone(&runner, clone), Zone::Battlefield);
    assert_eq!(runner.state().objects[&clone].name, "Dread");
    runner.cast(earthquake).x(6).commit();
    for _ in 0..4 {
        if runner.state().players[2].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(zone(&runner, dread), Zone::Graveyard);
    assert_eq!(zone(&runner, clone), Zone::Graveyard);
    let state = runner.state();
    let from = |source: ObjectId| {
        state
            .pending_trigger_order
            .iter()
            .flat_map(|order| order.groups.iter())
            .flat_map(|group| group.triggers.iter())
            .chain(state.deferred_triggers.iter())
            .filter(|context| context.pending.source_id == source)
            .count()
            + triggers_from(&runner, source)
    };
    assert_eq!(
        from(dread),
        1,
        "the Dread card has the ability in the graveyard"
    );
    assert_eq!(from(clone), 0, "the Clone card there does not");
}

/// CR 704.3 + CR 603.6c + CR 603.10 + CR 603.3a: each state-based-action check
/// is its own event, and a "from anywhere" ability reads the game after the
/// check that triggered it, not after later ones. P1's Platinum Angel ("You
/// can't lose the game and your opponents can't win the game.") keeps P1 in
/// the game while P2, also at 4 life, loses to P0's Hurricane for 4 ("Hurricane
/// deals X damage to each creature with flying and each player."), which also
/// destroys the Angel. P1 then loses in the next check, and their Profane
/// Memento, which P0 controls through their own Steal Artifact, leaves with
/// them. The Angel went to an opponent's graveyard in the first check, with
/// the Memento still there under P0, so P0's trigger stays.
#[test]
fn a_from_anywhere_trigger_of_an_earlier_check_survives_its_source_leaving_in_the_next() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let memento = scenario.add_real_card(P1, "Profane Memento", Zone::Battlefield, db);
    let steal = scenario.add_real_card(P0, "Steal Artifact", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let hurricane = scenario.add_real_card(P0, "Hurricane", Zone::Hand, db);
    let mut pool = (0..5)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect::<Vec<_>>();
    pool.extend((0..2).map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_life(P1, 4);
    scenario.with_life(P2, 4);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        state.objects.get_mut(&steal).unwrap().attached_to = Some(AttachTarget::Object(memento));
        state
            .objects
            .get_mut(&memento)
            .unwrap()
            .attachments
            .push(steal);
        state.layers_dirty.mark_full();
        engine::game::layers::flush_layers(state);
    }
    assert_eq!(
        runner.state().objects[&memento].controller,
        P0,
        "reach guard: Steal Artifact gives P0 the Memento"
    );
    runner.cast(hurricane).x(4).commit();
    for _ in 0..8 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Hurricane resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert!(
        runner.state().players[1].is_eliminated,
        "reach guard: P1 loses in the check after the Angel is destroyed"
    );
    assert!(!runner.state().players[0].is_eliminated);
    assert!(!runner.state().players[3].is_eliminated);
    let state = runner.state();
    let mut controllers: Vec<PlayerId> = state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == memento)
        .map(|context| context.pending.controller)
        .collect();
    controllers.extend(
        state
            .stack
            .iter()
            .filter(|entry| entry.source_id == memento)
            .map(|entry| entry.controller),
    );
    assert_eq!(controllers, vec![P0]);
}

/// CR 603.6c + CR 603.10: a "from anywhere" ability of the card put into the
/// graveyard is the one it has there, not the one it had on the battlefield.
/// P0 controls Dread ("When Dread is put into a graveyard from anywhere, shuffle
/// it into its owner's library.") and Humility ("All creatures lose all
/// abilities and have base power and toughness 1/1."), so Dread has no abilities
/// on the battlefield. P0's Earthquake for 1 leaves only P2 at lethal life, so
/// in one state-based-action check P2 loses and Dread dies; in the graveyard
/// it has its ability again and triggers once.
/// The controllers of the Dread triggers queued or on the stack after the
/// Humility row's Earthquake. With `thief`, that player first casts Turn Against
/// ("Gain control of target creature until end of turn.") on P0's Dread at
/// instant speed, so Dread dies under their control.
fn dread_triggers_under_humility(thief: Option<PlayerId>) -> Vec<PlayerId> {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dread = scenario.add_real_card(P0, "Dread", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Humility", Zone::Battlefield, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    let turn_against = thief.map(|thief| {
        scenario.with_mana_pool(thief, red_mana(6));
        scenario.add_real_card(thief, "Turn Against", Zone::Hand, db)
    });
    scenario.with_mana_pool(P0, red_mana(4));
    scenario.with_life(P2, 1);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        engine::game::functioning_abilities::active_trigger_definitions(
            runner.state(),
            &runner.state().objects[&dread],
        )
        .count(),
        0,
        "reach guard: Humility removed Dread's abilities on the battlefield"
    );
    if let (Some(thief), Some(turn_against)) = (thief, turn_against) {
        {
            let state = runner.state_mut();
            state.priority_player = thief;
            state.waiting_for = WaitingFor::Priority { player: thief };
        }
        runner.cast(turn_against).target_object(dread).resolve();
        {
            let state = runner.state_mut();
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        assert_eq!(
            runner.state().objects[&dread].controller,
            thief,
            "reach guard: the thief controls Dread"
        );
    }
    runner.cast(earthquake).x(1).commit();
    for _ in 0..4 {
        if runner.state().players[2].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(zone(&runner, dread), Zone::Graveyard);
    let state = runner.state();
    let mut controllers: Vec<PlayerId> = state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == dread)
        .map(|context| context.pending.controller)
        .collect();
    controllers.extend(
        state
            .stack
            .iter()
            .filter(|entry| entry.source_id == dread)
            .map(|entry| entry.controller),
    );
    controllers
}

#[test]
fn an_ability_regained_in_the_graveyard_triggers_for_the_card_that_died_in_the_event() {
    assert_eq!(dread_triggers_under_humility(None), vec![P0]);
}

/// CR 108.4a + CR 113.8: the same board with P1 controlling Dread when it dies.
/// The ability Dread has in the graveyard belongs to the card's owner, so the
/// trigger is P0's, not the thief's.
#[test]
fn a_regained_graveyard_ability_is_controlled_by_the_cards_owner_not_the_thief() {
    assert_eq!(dread_triggers_under_humility(Some(P1)), vec![P0]);
}

/// How many triggers `source` has queued or on the stack.
fn triggers_waiting_from(runner: &GameRunner, source: ObjectId) -> usize {
    let state = runner.state();
    state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == source)
        .count()
        + triggers_from(runner, source)
}

/// P1's Hushbringer ("Creatures entering or dying don't cause abilities to
/// trigger.") is on the battlefield, flying, so P0's Earthquake for `x` ("Earthquake
/// deals X damage to each creature without flying and each player.") leaves it.
/// P2 is at lethal life, so P2 loses and `dying` (P0's) dies in one check. Returns
/// how many triggers `dying` has queued or on the stack, and whether Hushbringer
/// is still on the battlefield.
fn triggers_of_a_creature_dying_under_hushbringer(
    dying_card: &str,
    witness_protection: bool,
    x: u32,
) -> (usize, bool) {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dying = scenario.add_real_card(P0, dying_card, Zone::Battlefield, db);
    if witness_protection {
        // Witness Protection's only legal host must be the dying creature.
        scenario.add_real_card(P0, "Witness Protection", Zone::Battlefield, db);
    }
    let hushbringer = scenario.add_real_card(P1, "Hushbringer", Zone::Battlefield, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    scenario.with_mana_pool(P0, red_mana(6));
    scenario.with_life(P2, x as i32);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    runner.cast(earthquake).x(x).commit();
    for _ in 0..4 {
        if runner.state().players[2].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(zone(&runner, dying), Zone::Graveyard);
    (
        triggers_waiting_from(&runner, dying),
        zone(&runner, hushbringer) == Zone::Battlefield,
    )
}

/// CR 603.6c + CR 603.10: Hushbringer does not stop a dying creature's own "from
/// anywhere" graveyard ability (Wizards' Throne of Eldraine release notes: "if the
/// ability is of a dying creature that triggers only when that creature is put
/// into a graveyard from anywhere"). P0's Dread, enchanted with Witness Protection
/// ("Enchanted creature loses all abilities ..."), is a 1/1 that has no abilities
/// on the battlefield; it dies to Earthquake for 1 with Hushbringer active, and
/// its shuffle trigger ("When Dread is put into a graveyard from anywhere,
/// shuffle it into its owner's library.") is queued once.
#[test]
fn hushbringer_does_not_suppress_a_dying_creatures_from_anywhere_graveyard_trigger() {
    assert_eq!(
        triggers_of_a_creature_dying_under_hushbringer("Dread", true, 1),
        (1, true)
    );
}

/// The ordinary control: a creature's own dies ability ("When Solemn Simulacrum
/// dies, you may draw a card.") is still suppressed by Hushbringer.
#[test]
fn hushbringer_still_suppresses_an_ordinary_dies_trigger() {
    assert_eq!(
        triggers_of_a_creature_dying_under_hushbringer("Solemn Simulacrum", false, 2),
        (0, true)
    );
}

/// CR 111.7 + CR 603.6c + CR 603.10: a token's ability triggers before it ceases
/// to exist. P0 controls Dread and a token copy of it (Cackling Counterpart:
/// "Create a token that's a copy of target creature you control."); P0's
/// Earthquake for 6 leaves only P2 at lethal life, so in one state-based-action
/// check P2 loses and both 6/6 creatures die. The token is gone when the
/// abilities are collected, and still triggers, like the Dread card.
#[test]
fn a_token_copy_of_a_from_anywhere_ability_triggers_though_it_has_ceased_to_exist() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let dread = scenario.add_real_card(P0, "Dread", Zone::Battlefield, db);
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db);
    let earthquake = scenario.add_real_card(P0, "Earthquake", Zone::Hand, db);
    let mut pool = red_mana(9);
    pool.extend((0..4).map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])));
    pool.extend((0..4).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_life(P2, 6);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    runner.cast(counterpart).target_object(dread).resolve();
    let token = runner
        .state()
        .objects
        .iter()
        .find(|(id, object)| **id != dread && object.name == "Dread" && object.is_token)
        .map(|(id, _)| *id)
        .expect("reach guard: Cackling Counterpart made a token copy of Dread");
    runner.cast(earthquake).x(6).commit();
    for _ in 0..4 {
        if runner.state().players[2].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Earthquake resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert_eq!(zone(&runner, dread), Zone::Graveyard);
    let state = runner.state();
    let from = |source: ObjectId| {
        state
            .pending_trigger_order
            .iter()
            .flat_map(|order| order.groups.iter())
            .flat_map(|group| group.triggers.iter())
            .chain(state.deferred_triggers.iter())
            .filter(|context| context.pending.source_id == source)
            .count()
            + triggers_from(&runner, source)
    };
    assert_eq!(from(dread), 1, "the Dread card triggers");
    assert_eq!(
        from(token),
        1,
        "so does its token, which has ceased to exist"
    );
}

/// CR 603.3b + CR 510.3a + CR 704.3: what a player's departure in an earlier
/// state-based-action check triggered is put on the stack in the same batch as
/// the combat-damage triggers, so its controller orders all of them together.
/// P0 controls Profane Memento, Bident of Thassa ("Whenever a creature you
/// control deals combat damage to a player, you may draw a card.") and three
/// Air Elementals (4/4 fliers); P1 controls Platinum Angel; P1 and P2 are at 4
/// life. P0 attacks P1 with two Elementals and P2 with the third; the Angel
/// blocks one of those at P1. In the first check P2 loses and the Angel and the
/// blocked Elemental die, while P1 is protected; P1 loses in the second. The
/// Angel went to an opponent's graveyard, so the Memento triggers; it and the
/// two Bident triggers are P0's, ordered in one prompt.
#[test]
fn an_earlier_checks_departure_trigger_is_ordered_with_the_combat_damage_triggers() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let memento = scenario.add_real_card(P0, "Profane Memento", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Bident of Thassa", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    let blocked = scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    let at_p2 = scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    let at_p1 = scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    scenario.with_life(P1, 4);
    scenario.with_life(P2, 4);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (blocked, AttackTarget::Player(P1)),
            (at_p2, AttackTarget::Player(P2)),
            (at_p1, AttackTarget::Player(P1)),
        ])
        .expect("the attack is legal");
    let mut ordered = None;
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { player, .. } => {
                let blocks: Vec<(ObjectId, ObjectId)> = if player == P1 {
                    vec![(angel, blocked)]
                } else {
                    vec![]
                };
                runner
                    .declare_blockers(&blocks)
                    .expect("the blockers are legal");
            }
            WaitingFor::OrderTriggers { player, triggers } => {
                ordered = Some((player, triggers.len()));
                break;
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes through combat");
            }
            other => panic!("unexpected prompt in combat: {other:?}"),
        }
    }
    assert!(runner.state().players[2].is_eliminated);
    assert!(runner.state().players[1].is_eliminated);
    assert_eq!(
        ordered,
        Some((P0, 3)),
        "the Memento trigger and both damage triggers are ordered together (Memento {memento:?})"
    );
}

/// CR 117.3b + CR 800.4j + CR 800.4a: when the active player concedes while a
/// resolution a surviving player controls is paused on their prompt, the
/// resolution finishes and the next player in turn order still in the game
/// receives priority, not the player who left. It is P1's turn. P0 controls
/// Ninth Bridge Patrol ("Whenever another creature you control leaves the
/// battlefield, put a +1/+1 counter on this creature."), Leyline of
/// Anticipation (flash) and P1's commander Karn, Silver Golem, and casts Kor
/// Skyfisher ("When this creature enters, return a permanent you control to its
/// owner's hand.") choosing Karn. P1, the commander's owner, concedes at its
/// command-zone replacement prompt.
fn concede_the_active_player_mid_skyfisher(with_imp: bool) {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario =
        GameScenario::new_with_format(engine::types::format::FormatConfig::commander(), 3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let karn = scenario.add_real_card(P1, "Karn, Silver Golem", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Control Magic", Zone::Battlefield, db);
    let patrol = scenario.add_real_card(P0, "Ninth Bridge Patrol", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
    let imp = with_imp.then(|| scenario.add_real_card(P0, "Nefarious Imp", Zone::Battlefield, db));
    let skyfisher = scenario.add_real_card(P0, "Kor Skyfisher", Zone::Hand, db);
    let mut pool = (0..3)
        .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
        .collect::<Vec<_>>();
    pool.extend((0..2).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let object = state.objects.get_mut(&karn).unwrap();
        object.is_commander = true;
        state.active_player = P1;
        state.priority_player = P0;
        state.waiting_for = WaitingFor::Priority { player: P0 };
        state.layers_dirty.mark_full();
        engine::game::layers::flush_layers(state);
    }
    assert_eq!(runner.state().objects[&karn].controller, P0);
    runner.cast(skyfisher).commit();
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            _ => break,
        }
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { player: P0, .. }
        ),
        "reach guard: Skyfisher asks P0 what to return: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![karn] })
        .expect("P0 returns Karn");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "reach guard: P1 owns the command-zone choice: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().active_player, P1);

    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(runner.state().players[1].is_eliminated);
    // Patrol's counter and the Imp's scry differ, so P0 orders them (CR 603.3b).
    let mut chosen_order_of_sources = None;
    match (with_imp, runner.state().waiting_for.clone()) {
        (true, WaitingFor::OrderTriggers { player, triggers }) => {
            assert_eq!(player, P0, "P0 orders their own triggers");
            let sources: Vec<ObjectId> = triggers.iter().map(|t| t.source_id).collect();
            assert!(
                sources.contains(&patrol) && imp.is_some_and(|imp| sources.contains(&imp)),
                "the prompt holds both sources: {sources:?}"
            );
            // The reverse of the offered order is not the identity (two or more
            // triggers), so the answer decides the stack order.
            let order: Vec<usize> = (0..triggers.len()).rev().collect();
            chosen_order_of_sources = Some(order.iter().map(|&i| sources[i]).collect::<Vec<_>>());
            runner
                .act(GameAction::OrderTriggers { order })
                .expect("P0 submits a non-identity order");
        }
        (true, other) => panic!("P0 must be asked to order the triggers: {other:?}"),
        (false, other) => assert!(
            !matches!(other, WaitingFor::OrderTriggers { .. }),
            "a single trigger needs no ordering"
        ),
    }
    if let Some(chosen) = chosen_order_of_sources {
        // Index 0 is placed first, the bottom of P0's group (CR 603.3b, CR 405.3).
        let stacked: Vec<ObjectId> = runner
            .state()
            .stack
            .iter()
            .filter(|entry| chosen.contains(&entry.source_id))
            .map(|entry| entry.source_id)
            .collect();
        assert_eq!(stacked, chosen, "the stack follows the chosen order");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P2 }
            ),
            "CR 800.4j: the next player in turn order after departed P1 has priority: {:?}",
            runner.state().waiting_for
        );
    }
    let on_stack = |source: ObjectId| {
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == source)
            .count()
    };
    assert_eq!(on_stack(patrol), 1, "the Patrol trigger is on the stack");
    if let Some(imp) = imp {
        // Karn leaves, and P0's Control Magic goes with it: two events.
        assert!(on_stack(imp) >= 1, "the Imp trigger is on the stack");
    }
    let holder = runner.state().waiting_for.acting_player();
    assert!(
        holder.is_some_and(|player| player != P1),
        "an eliminated player holds no priority: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::PassPriority)
        .expect("the player holding priority can act");
}

#[test]
fn a_concession_by_the_active_player_mid_resolution_gives_priority_to_a_living_player() {
    concede_the_active_player_mid_skyfisher(false);
}

/// The same board with P0's Nefarious Imp ("Whenever one or more permanents you
/// control leave the battlefield, scry 1."): Karn's departure triggers two
/// different abilities, so P0 is asked to order them, and priority after that
/// answer still goes to a living player.
#[test]
fn an_ordering_prompt_after_the_active_players_concession_returns_priority_to_a_living_player() {
    concede_the_active_player_mid_skyfisher(true);
}

/// CR 800.4d + CR 704.3: an ability an earlier state-based-action check
/// triggered is removed with its controller when they lose in a later check.
/// P1 owns and controls Profane Memento and Platinum Angel; P0 controls an Air
/// Elemental; P1 and P2 are at 4 life. P0's Hurricane for 4 makes P2 lose and
/// kills both creatures in the first check (the Angel keeps P1 in the game for
/// it), so P1's Memento triggers for P0's Elemental; P1 loses in the second
/// check, and no trigger of theirs remains queued, announced or on the stack.
#[test]
fn an_earlier_checks_trigger_leaves_with_its_controller_who_loses_in_the_next_check() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let memento = scenario.add_real_card(P1, "Profane Memento", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Platinum Angel", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Air Elemental", Zone::Battlefield, db);
    let hurricane = scenario.add_real_card(P0, "Hurricane", Zone::Hand, db);
    let mut pool = (0..5)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect::<Vec<_>>();
    pool.extend((0..2).map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_life(P1, 4);
    scenario.with_life(P2, 4);
    let mut runner = scenario.build();
    runner.cast(hurricane).x(4).commit();
    for _ in 0..8 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Hurricane resolves");
    }
    assert!(runner.state().players[2].is_eliminated);
    assert!(
        runner.state().players[1].is_eliminated,
        "reach guard: P1 loses in the check after the Angel is destroyed"
    );
    let state = runner.state();
    let queued = state
        .pending_trigger_order
        .iter()
        .flat_map(|order| order.groups.iter())
        .flat_map(|group| group.triggers.iter())
        .chain(state.deferred_triggers.iter())
        .filter(|context| context.pending.source_id == memento)
        .count()
        + state
            .pending_trigger
            .iter()
            .filter(|pending| pending.source_id == memento)
            .count();
    assert_eq!(queued + triggers_from(&runner, memento), 0);
}

/// Welcoming Vampire ("Whenever one or more other creatures you control with
/// power 2 or less enter, draw a card. This ability triggers only once each
/// turn.") and Sol Ring on P0's side; with `suppressor`, Hushbringer
/// ("Creatures entering or dying don't cause abilities to trigger.") is P2's.
/// P0 casts Tooth and Nail for its hand mode ("Put up to two creature cards
/// from your hand onto the battlefield."), choosing Grizzly Bears and
/// Phyrexian Metamorph to enter together. P2 concedes at the Metamorph's
/// optional replacement, then P0 has it enter as a copy of Sol Ring.
fn vampire_triggers_after_a_concession_mid_tooth_and_nail(
    suppressor_owner: Option<PlayerId>,
    vampire_owner: PlayerId,
) -> usize {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let vampire = scenario.add_real_card(vampire_owner, "Welcoming Vampire", Zone::Battlefield, db);
    let sol_ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    // `Some(P2)`: P2 owns and controls the Hushbringer. `Some(P0)`: it is in P0's
    // graveyard and P2 reanimates it below, so P0 owns it and P2 controls it.
    let reanimated = suppressor_owner == Some(P0);
    let suppressor = suppressor_owner.map(|_| {
        if reanimated {
            scenario.add_real_card(P0, "Hushbringer", Zone::Graveyard, db)
        } else {
            scenario.add_real_card(P2, "Hushbringer", Zone::Battlefield, db)
        }
    });
    let reanimate = reanimated.then(|| {
        scenario.add_real_card(P0, "Leyline of Anticipation", Zone::Battlefield, db);
        scenario.with_mana_pool(P2, black_mana(3));
        scenario.add_real_card(P2, "Reanimate", Zone::Hand, db)
    });
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let metamorph = scenario.add_real_card(P0, "Phyrexian Metamorph", Zone::Hand, db);
    let tooth_and_nail = scenario.add_real_card(P0, "Tooth and Nail", Zone::Hand, db);
    let turn_against = scenario.add_real_card(P0, "Turn Against", Zone::Hand, db);
    let mut pool = red_mana(8);
    pool.extend((0..8).map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])));
    pool.extend((0..4).map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    let mut runner = scenario.build();
    if let (Some(hushbringer), Some(reanimate)) = (suppressor, reanimate) {
        // CR 117.1a: it is P2's turn and main phase, so P2 casts the sorcery
        // Reanimate through the public path; P0 then casts with Leyline's flash.
        {
            let state = runner.state_mut();
            state.active_player = P2;
            state.priority_player = P2;
            state.waiting_for = WaitingFor::Priority { player: P2 };
        }
        runner.cast(reanimate).target_object(hushbringer).resolve();
        {
            let state = runner.state_mut();
            state.priority_player = P0;
            state.waiting_for = WaitingFor::Priority { player: P0 };
        }
        let object = &runner.state().objects[&hushbringer];
        assert_eq!(
            (object.zone, object.owner, object.controller),
            (Zone::Battlefield, P0, P2),
            "reach guard: P2 reanimated P0's Hushbringer and controls it"
        );
    }
    if vampire_owner != P0 {
        runner.cast(turn_against).target_object(vampire).resolve();
        assert_eq!(runner.state().objects[&vampire].controller, P0);
    }
    runner.cast(tooth_and_nail).modes(&[1]).commit();
    for _ in 0..8 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes while Tooth and Nail resolves");
    }
    let WaitingFor::EffectZoneChoice {
        player: P0,
        source_id,
        zone: Zone::Hand,
        destination: Some(Zone::Battlefield),
        count: 2,
        min_count: 0,
        up_to: true,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's Tooth and Nail hand choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, tooth_and_nail);
    assert!(cards.contains(&bears) && cards.contains(&metamorph));
    runner
        .act(GameAction::SelectCards {
            cards: vec![metamorph, bears],
        })
        .expect("P0 chooses the Metamorph and Bears to enter together");
    finish_metamorph_entry_after_concession(&mut runner, metamorph, bears, sol_ring, Zone::Hand);
    assert_eq!(
        runner.state().objects[&metamorph].card_types.core_types,
        runner.state().objects[&sol_ring].card_types.core_types,
        "the Metamorph enters as a noncreature artifact"
    );
    assert_eq!(zone(&runner, tooth_and_nail), Zone::Graveyard);
    // CR 800.4a: P2's cards leave the game, and the Hushbringer P0 owns and
    // they reanimated, if any, is exiled because they still control it.
    if let Some(hushbringer) = suppressor {
        if suppressor_owner == Some(P2) {
            assert!(left_the_game(runner.state(), hushbringer));
        } else {
            assert_eq!(zone(&runner, hushbringer), Zone::Exile);
            assert_eq!(
                runner.state().objects[&hushbringer].owner,
                suppressor_owner.unwrap()
            );
        }
    }
    if vampire_owner == P2 {
        assert!(left_the_game(runner.state(), vampire));
    } else {
        assert_eq!(zone(&runner, vampire), Zone::Battlefield);
    }
    let hand_before = runner.state().players[0].hand.len();
    let count = count_and_resolve_entry_triggers(&mut runner, vampire);
    assert_eq!(runner.state().players[0].hand.len(), hand_before + count);
    count
}

/// CR 603.6a + CR 603.10 + CR 800.4a: Hushbringer leaves with P2 before the
/// Bears enter, so it does not suppress the surviving Vampire's trigger.
#[test]
fn a_hand_entry_after_the_suppressors_owner_concedes_triggers_the_surviving_observer_once() {
    assert_eq!(
        vampire_triggers_after_a_concession_mid_tooth_and_nail(Some(P2), P0),
        1
    );
}

/// CR 603.6a: without Hushbringer, the same simultaneous entry triggers
/// Welcoming Vampire once for the Bears; the Sol Ring copy is not a creature.
#[test]
fn a_hand_entry_after_an_unrelated_concession_triggers_the_surviving_observer_once() {
    assert_eq!(
        vampire_triggers_after_a_concession_mid_tooth_and_nail(None, P0),
        1
    );
}

/// CR 800.4a + CR 603.6a + CR 603.10: P0 owns the Hushbringer P2 reanimated.
/// P2 still controls it at concession, so it is exiled before the Bears enter
/// and no longer prevents Welcoming Vampire from triggering.
#[test]
fn a_hand_entry_after_the_suppressor_is_exiled_triggers_the_surviving_observer_once() {
    assert_eq!(
        vampire_triggers_after_a_concession_mid_tooth_and_nail(Some(P0), P0),
        1
    );
}

/// CR 800.4a + CR 603.6a + CR 603.10: a suppressor that survives the
/// concession keeps suppressing. P0 owns Twilight Diviner and Hushbringer; P2
/// controls the Hushbringer through Turn Against, which ends when P2 concedes
/// (CR 800.4a: control effects end before anything still controlled is exiled),
/// so the Hushbringer stays on the battlefield under P0 and suppresses both
/// creatures entering when Rise of the Dark Realms resumes.
#[test]
fn a_suppressor_whose_control_reverts_when_its_controller_concedes_keeps_suppressing() {
    assert_eq!(
        diviner_triggers_after_a_concession_mid_rise(P0, RiseSuppressor::BorrowedByLeaver),
        0
    );
}

/// CR 603.6a + CR 603.10 + CR 800.4a: P0 controls P2's Welcoming Vampire
/// through Turn Against, but it leaves with P2 before the Bears enter.
#[test]
fn a_stolen_observer_does_not_trigger_for_a_hand_entry_after_its_owner_concedes() {
    assert_eq!(
        vampire_triggers_after_a_concession_mid_tooth_and_nail(None, P2),
        0
    );
}

/// CR 603.6a + CR 603.10 + CR 800.4a: the Diviner leaves with its owner
/// before Rise of the Dark Realms returns either creature.
#[test]
fn a_departed_observer_does_not_trigger_for_an_entry_after_it_left() {
    assert_eq!(
        diviner_triggers_after_a_concession_mid_rise(P2, RiseSuppressor::None),
        0
    );
}

/// CR 603.6a: when the Diviner stays and no Hushbringer is present, the
/// simultaneous entry of two creatures from the graveyard triggers it once.
#[test]
fn a_graveyard_entry_after_an_unrelated_concession_triggers_the_surviving_observer_once() {
    assert_eq!(
        diviner_triggers_after_a_concession_mid_rise(P0, RiseSuppressor::None),
        1
    );
}

/// CR 800.4a + CR 603.6a + CR 603.10: Hushbringer leaves with P2 before the
/// simultaneous graveyard entry, so the surviving Diviner triggers once.
#[test]
fn a_graveyard_entry_after_the_suppressors_owner_concedes_triggers_the_surviving_observer_once() {
    assert_eq!(
        diviner_triggers_after_a_concession_mid_rise(P0, RiseSuppressor::OwnedByLeaver),
        1
    );
}

/// CR 704.3 + CR 603.3b + CR 603.10a: a player who loses at the state-based
/// check before a step's first batch takes their permanents with them, and
/// what that departure triggered joins the step's own batch. P1 draws from an
/// empty library in their draw step and loses at the check (CR 704.5b). P0's
/// Howling Mine ("At the beginning of each player's draw step, ...", CR 500.6)
/// and P0's Extractor Demon, which sees P1's Grizzly Bears leave the
/// battlefield, wait together, so P0 orders both in one prompt.
///
/// REVERT-FAILING: without the step check stamping the departure's queued
/// triggers into the step's batch, the Mine's trigger is put on the stack
/// alone and the Demon's after it, with no ordering prompt.
#[test]
fn a_departure_at_the_step_check_joins_the_steps_trigger_batch() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Top One", "Top Two", "Top Three"]);
    scenario.with_library_top(P2, &["Top One", "Top Two", "Top Three"]);
    let mine = scenario
        .add_artifact_from_oracle(
            P0,
            "Howling Mine",
            "At the beginning of each player's draw step, if this artifact is untapped, \
             that player draws an additional card.",
        )
        .id();
    let demon = scenario
        .add_creature_from_oracle(P0, "Extractor Demon", 5, 5, EXTRACTOR_DEMON_ORACLE)
        .id();
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();
    assert!(runner.state().players[1].library.is_empty());

    for _ in 0..64 {
        if runner.state().players[1].is_eliminated {
            break;
        }
        let action = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            ref other => panic!("unexpected prompt before P1's draw: {other:?}"),
        };
        runner.act(action).expect("advance to P1's draw step");
    }
    assert!(runner.state().players[1].is_eliminated);
    assert_eq!(runner.state().phase, Phase::Draw);

    let WaitingFor::OrderTriggers { player, .. } = &runner.state().waiting_for else {
        panic!(
            "CR 603.3b: both of P0's abilities wait in one batch, so P0 orders them; got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    drive_trigger_prompts(&mut runner);
    assert_eq!(triggers_from(&runner, mine), 1);
    assert_eq!(triggers_from(&runner, demon), 1);
}

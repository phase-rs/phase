//! P2 replay coverage for resolved mana, scalar, status, counter, and ledger commands.

use engine::analysis::repetition_delta::rendered_eq;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerCounterKind;
use engine::types::resolved_commands::ResolvedContinuousEffectEdit;
use engine::types::resolved_commands::{
    ResolvedCoinFlipLedgerEdit, ResolvedLedgerEdit, ResolvedLedgerEditReplayInvariantError,
    ResolvedManaReplayInvariantError, ResolvedObjectCounterEdit,
    ResolvedObjectCounterReplayInvariantError, ResolvedObjectEditReplayInvariantError,
    ResolvedPlayerEdit, ResolvedPlayerEditCommand, ResolvedPlayerEditReplayInvariantError,
    ResolvedRulesCommand, ResolvedTriggerLedgerEdit, RulesExecutionNodeRef,
};

use crate::support::only_coin_set;

const DIMIR_SIGNET_ORACLE: &str = "{1}, {T}: Add {U}{B}.";
const STONY_STRENGTH_ORACLE: &str =
    "Put a +1/+1 counter on target creature you control. Untap that creature.";
const SHIELD_BROKER_ORACLE: &str = "When this creature enters, put a shield counter on target noncommander creature you don't control. You gain control of that creature for as long as it has a shield counter on it. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)";
const SHOCK_ORACLE: &str = "Shock deals 2 damage to any target.";
const BOON_OF_SAFETY_ORACLE: &str = "Put a shield counter on target creature. (If it would be dealt damage or destroyed, remove a shield counter from it instead.)\nScry 1.";
const GIANT_GROWTH_ORACLE: &str = "Target creature gets +3/+3 until end of turn.";

#[test]
fn shield_broker_expiry_replays_before_later_growth_install() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_vanilla(P1, 4, 4);
    let broker = scenario
        .add_creature_to_hand_from_oracle(P0, "Shield Broker", 3, 4, SHIELD_BROKER_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let boon = scenario
        .add_spell_to_hand_from_oracle(P0, "Boon of Safety", true, BOON_OF_SAFETY_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(broker).target_object(victim).resolve();
    assert_eq!(
        runner.state().objects[&victim]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    assert_eq!(runner.state().objects[&victim].controller, P0);
    assert_eq!(runner.state().transient_continuous_effects.len(), 1);
    let control_effect_id = runner.state().transient_continuous_effects[0].id;

    // The replay prefix begins after the trigger's counter and control install.
    let pre_removal = runner.state().clone();
    let journal_start = pre_removal.resolved_rules_journal.entries().len();

    // With a second shield already present, damage leaves the duration true.
    let mut remaining_shield = GameRunner::from_state(pre_removal.clone());
    remaining_shield.cast(boon).target_object(victim).resolve();
    assert_eq!(
        remaining_shield.state().objects[&victim]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&2)
    );
    remaining_shield.cast(shock).target_object(victim).resolve();
    assert_eq!(
        remaining_shield.state().objects[&victim]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    assert_eq!(remaining_shield.state().objects[&victim].controller, P0);
    assert!(remaining_shield
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| effect.id == control_effect_id));

    runner.cast(shock).target_object(victim).resolve();
    let after_damage = runner.state().clone();
    runner.cast(boon).target_object(victim).resolve();
    let before_growth = runner.state().clone();
    runner.cast(growth).target_object(victim).resolve();
    let live = runner.state();
    let suffix: Vec<_> = live
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(journal_start)
        .filter_map(|entry| entry.command.clone())
        .collect();
    assert!(
        !suffix.iter().any(|command| matches!(command,
        ResolvedRulesCommand::ContinuousEffect(edit)
            if matches!(edit.as_ref(), ResolvedContinuousEffectEdit::Retire(retirement)
                if retirement.effects.iter().any(|effect| effect.id == control_effect_id)))),
        "the final-shield command already owns this retirement"
    );
    let shield_removals: Vec<_> = suffix
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            ResolvedRulesCommand::ObjectCounter(edit)
                if edit.object.object_id == victim
                    && edit.counter_type == CounterType::Shield
                    && matches!(edit.edit, ResolvedObjectCounterEdit::Remove { count: 1 }) =>
            {
                Some((index, command.clone()))
            }
            _ => None,
        })
        .collect();
    let shield_additions: Vec<_> = suffix
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            ResolvedRulesCommand::ObjectCounter(edit)
                if edit.object.object_id == victim
                    && edit.counter_type == CounterType::Shield
                    && matches!(edit.edit, ResolvedObjectCounterEdit::Add { count: 1, .. }) =>
            {
                Some((index, command.clone()))
            }
            _ => None,
        })
        .collect();
    let growth_installs: Vec<_> = suffix
        .iter()
        .enumerate()
        .filter_map(|(index, command)| match command {
            ResolvedRulesCommand::ContinuousEffect(edit)
                if matches!(edit.as_ref(), ResolvedContinuousEffectEdit::Install(install)
                    if install.effect.source_name == "Giant Growth") =>
            {
                Some((index, command.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        shield_removals.len(),
        1,
        "damage consumes exactly one journaled shield removal"
    );
    assert_eq!(
        shield_additions.len(),
        1,
        "Boon delivers exactly one journaled shield addition"
    );
    assert_eq!(
        growth_installs.len(),
        1,
        "Growth delivers exactly one journaled TCE install"
    );
    assert!(
        shield_removals[0].0 < shield_additions[0].0
            && shield_additions[0].0 < growth_installs[0].0
    );
    let ResolvedRulesCommand::ContinuousEffect(edit) = &growth_installs[0].1 else {
        unreachable!()
    };
    let ResolvedContinuousEffectEdit::Install(growth_install) = edit.as_ref() else {
        unreachable!()
    };
    assert_eq!(
        growth_install.expected_installed_count, 0,
        "the recorded Growth install position must reflect permanent retirement"
    );
    assert_eq!(
        after_damage.objects[&victim]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        None
    );
    assert_eq!(after_damage.objects[&victim].controller, P1);
    assert!(after_damage
        .transient_continuous_effects
        .iter()
        .all(|effect| effect.id != control_effect_id));
    assert_eq!(
        before_growth.objects[&victim]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    assert_eq!(
        before_growth.objects[&victim].controller, P1,
        "a later shield cannot revive Shield Broker's old control effect"
    );
    assert!(
        before_growth.transient_continuous_effects.is_empty(),
        "the old id is retired before Growth installs"
    );

    let mut replay = pre_removal;
    apply_semantic_command(&mut replay, &shield_removals[0].1);
    assert!(
        replay.transient_continuous_effects.is_empty(),
        "replaying the exact removal retires the same id"
    );
    assert!(
        matches!(&shield_removals[0].1, ResolvedRulesCommand::ObjectCounter(edit) if engine::game::effects::counters::apply_resolved_counter_edit(&mut replay.clone(), edit).is_err()),
        "replaying the same removal twice must fail its old-count precondition"
    );
    apply_semantic_command(&mut replay, &shield_additions[0].1);
    assert!(replay.transient_continuous_effects.is_empty());
    apply_semantic_command(&mut replay, &growth_installs[0].1);
    engine::game::layers::evaluate_layers(&mut replay);
    assert_eq!(
        replay.objects[&victim].counters(Reader::Outside),
        live.objects[&victim].counters(Reader::Outside)
    );
    assert_eq!(
        replay.objects[&victim].controller,
        live.objects[&victim].controller
    );
    assert_eq!(
        replay.transient_continuous_effects,
        live.transient_continuous_effects
    );
}

fn make_artifact(runner: &mut GameRunner, id: ObjectId) {
    let object = runner.state_mut().objects.get_mut(&id).unwrap();
    object.card_types.core_types = vec![CoreType::Artifact];
    object.base_card_types = object.card_types.clone();
    object.set_power(None);
    object.set_toughness(None);
    object.set_copiable_base_power(None);
    object.set_copiable_base_toughness(None);
}

fn activated_signet_states() -> (GameState, GameState, ObjectId) {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P0, ManaColor::White);
    let signet = scenario
        .add_creature_from_oracle(P0, "Dimir Signet", 0, 0, DIMIR_SIGNET_ORACLE)
        .id();

    let mut runner = scenario.build();
    make_artifact(&mut runner, signet);
    let pre_state = runner.state().clone();
    runner
        .act(GameAction::ActivateAbility {
            source_id: signet,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the real Signet mana ability must activate");
    (pre_state, runner.state().clone(), signet)
}

fn semantic_commands(state: &GameState) -> Vec<ResolvedRulesCommand> {
    state
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|entry| entry.command.clone())
        .collect()
}

fn apply_semantic_command(state: &mut GameState, command: &ResolvedRulesCommand) {
    crate::support::try_apply_resolved_command(state, command).unwrap();
}

/// The real activation inserts the auto-tapped land's exact pip, spends it for
/// the Signet, then inserts the two produced pips. Reapplying the recorded
/// commands in entry order must reproduce that pool and its pip high-water.
#[test]
fn real_mana_activation_replays_recorded_insert_and_spend_commands() {
    let (pre_state, ordinary_state, signet) = activated_signet_states();
    let commands = semantic_commands(&ordinary_state);

    assert!(
        commands
            .iter()
            .any(|command| matches!(command, ResolvedRulesCommand::ManaInsert(_))),
        "the ordinary activation must journal exact insert commands"
    );
    assert!(
        commands
            .iter()
            .any(|command| matches!(command, ResolvedRulesCommand::ManaSpend(_))),
        "the ordinary activation must journal its exact solver-selected payment"
    );

    let mut replay = pre_state;
    replay.resolved_rules_journal = ordinary_state.resolved_rules_journal.clone();
    for command in &commands {
        apply_semantic_command(&mut replay, command);
    }

    for (replayed, ordinary) in replay.players.iter().zip(&ordinary_state.players) {
        assert_eq!(replayed.mana_pool, ordinary.mana_pool);
        assert_eq!(
            replayed
                .mana_pool
                .units()
                .map(|unit| unit.pip_id)
                .collect::<Vec<_>>(),
            ordinary
                .mana_pool
                .units()
                .map(|unit| unit.pip_id)
                .collect::<Vec<_>>(),
            "replay preserves the exact surviving mana identities"
        );
    }
    assert_eq!(replay.next_pip_id, ordinary_state.next_pip_id);
    assert_eq!(
        replay.objects[&signet].tapped, ordinary_state.objects[&signet].tapped,
        "replay preserves the activated source's exact tapped status"
    );
    assert_eq!(
        replay.resolved_rules_journal,
        ordinary_state.resolved_rules_journal
    );
}

/// A mana-spend command composes after its producer's insert command and is
/// not idempotent: applying the same exact removal twice is a typed invariant
/// failure rather than a fresh payment-solver decision.
#[test]
fn exact_mana_spend_rejects_a_second_removal() {
    let (pre_state, ordinary_state, _) = activated_signet_states();
    let commands = semantic_commands(&ordinary_state);
    let mut replay = pre_state;
    replay.resolved_rules_journal = ordinary_state.resolved_rules_journal.clone();

    let mut observed_spend = false;
    for command in &commands {
        match command {
            ResolvedRulesCommand::ManaInsert(_) => apply_semantic_command(&mut replay, command),
            ResolvedRulesCommand::ManaSpend(command) => {
                replay.apply_resolved_mana_spend(command).unwrap();
                assert!(matches!(
                    replay.apply_resolved_mana_spend(command),
                    Err(ResolvedManaReplayInvariantError::MissingExactManaUnit(_))
                ));
                observed_spend = true;
                break;
            }
            ResolvedRulesCommand::PlayerEdit(_)
            | ResolvedRulesCommand::ObjectEdit(_)
            | ResolvedRulesCommand::ObjectCounter(_)
            | ResolvedRulesCommand::ObjectTransform(_)
            | ResolvedRulesCommand::Attachment(_)
            | ResolvedRulesCommand::DelayedTriggerInstall(_)
            | ResolvedRulesCommand::ContinuousEffect(_)
            | ResolvedRulesCommand::CombatMembership(_)
            | ResolvedRulesCommand::ControllerOverride(_)
            | ResolvedRulesCommand::ObjectProvenance(_)
            | ResolvedRulesCommand::ZoneRecord(_)
            | ResolvedRulesCommand::ManaPoolEdit(_)
            | ResolvedRulesCommand::ObjectCease(_)
            | ResolvedRulesCommand::PlayerLeave(_)
            | ResolvedRulesCommand::TokenCreation(_)
            | ResolvedRulesCommand::CopyCreation(_)
            | ResolvedRulesCommand::LedgerEdit(_)
            | ResolvedRulesCommand::LibraryShuffle(_)
            | ResolvedRulesCommand::RandomDraw(_)
            | ResolvedRulesCommand::LibraryArrangement(_)
            | ResolvedRulesCommand::ZoneChange(_)
            | ResolvedRulesCommand::Information(_)
            | ResolvedRulesCommand::FrameTransition(_)
            | ResolvedRulesCommand::PromptTransition(_)
            | ResolvedRulesCommand::TriggerCollection(_)
            | ResolvedRulesCommand::StackPush(_)
            | ResolvedRulesCommand::StackEntryFinalize(_)
            | ResolvedRulesCommand::UncommittedTriggerRemoval(_)
            | ResolvedRulesCommand::StackRemoval(_)
            | ResolvedRulesCommand::StackEntryEdit(_) => {
                apply_semantic_command(&mut replay, command)
            }
        }
    }
    assert!(
        observed_spend,
        "the real activation must include a mana spend command"
    );
}

fn damage_spell_states() -> (GameState, GameState) {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();
    let pre_state = runner.state().clone();

    let outcome = runner.cast(bolt).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);

    (pre_state, runner.state().clone())
}

/// A real damage spell records the final post-replacement life delta. Replaying
/// that semantic command changes only the retained prefix's player resources.
#[test]
fn real_damage_spell_replays_recorded_final_life_delta() {
    let (pre_state, ordinary_state) = damage_spell_states();
    let commands = semantic_commands(&ordinary_state);
    let life_command = commands
        .iter()
        .find(|command| {
            matches!(
                command,
                ResolvedRulesCommand::PlayerEdit(ResolvedPlayerEditCommand {
                    player: P1,
                    edit: ResolvedPlayerEdit::Life { delta: -3 },
                    ..
                })
            )
        })
        .expect("Lightning Bolt must journal its final delivered life delta");

    let mut replay = pre_state;
    replay.resolved_rules_journal = ordinary_state.resolved_rules_journal.clone();
    apply_semantic_command(&mut replay, life_command);

    let replayed = replay
        .players
        .iter()
        .find(|player| player.id == P1)
        .unwrap();
    let ordinary = ordinary_state
        .players
        .iter()
        .find(|player| player.id == P1)
        .unwrap();
    assert_eq!(replayed.life, ordinary.life);
    assert_eq!(
        replayed.life_lost_this_turn, ordinary.life_lost_this_turn,
        "the final delta carries life-loss bookkeeping without rerunning replacement"
    );
}

/// Exact status commands are intentionally non-idempotent: replaying a recorded
/// tap twice fails its old-status precondition, and a same-id new incarnation
/// fails rather than accepting a stale reference.
#[test]
fn recorded_tap_rejects_double_apply_and_stale_incarnation() {
    let (pre_state, ordinary_state, signet) = activated_signet_states();
    let command = semantic_commands(&ordinary_state)
        .into_iter()
        .find_map(|command| match command {
            ResolvedRulesCommand::ObjectEdit(command) if command.object.object_id == signet => {
                Some(command)
            }
            _ => None,
        })
        .expect("the real Signet activation must journal its tap cost");

    let mut replay = pre_state.clone();
    engine::game::object_state::apply_resolved_object_edit(&mut replay, &command).unwrap();
    assert!(matches!(
        engine::game::object_state::apply_resolved_object_edit(&mut replay, &command),
        Err(ResolvedObjectEditReplayInvariantError::StatusPreconditionMismatch { .. })
    ));

    let mut stale = pre_state;
    stale
        .objects
        .get_mut(&command.object.object_id)
        .unwrap()
        .bump_incarnation();
    assert!(matches!(
        engine::game::object_state::apply_resolved_object_edit(&mut stale, &command),
        Err(ResolvedObjectEditReplayInvariantError::StaleObject { .. })
    ));
}

/// Scalar deltas compose until the resource's actual precondition rejects a
/// duplicate removal; no player snapshot is restored over an independent edit.
#[test]
fn exact_scalar_resource_removal_rejects_a_second_underflowing_apply() {
    let mut state = GameState::new_two_player(7);
    state.players[0].energy = 1;
    let command = ResolvedPlayerEditCommand {
        player: P0,
        edit: ResolvedPlayerEdit::Energy { delta: -1 },
        cause: RulesExecutionNodeRef::Proposal(
            engine::types::resolved_commands::ResolvedCommandOrdinal(0),
        ),
    };

    state.apply_resolved_player_edit(&command).unwrap();
    assert!(matches!(
        state.apply_resolved_player_edit(&command),
        Err(ResolvedPlayerEditReplayInvariantError::ResourceUnderflow)
    ));
}

/// The scalar authority edits one resource axis at a time. It records semantic
/// deltas/transitions instead of replacing a player snapshot, so unrelated
/// retained resource edits remain intact.
#[test]
fn scalar_commands_compose_across_life_energy_counters_and_speed() {
    let mut state = GameState::new_two_player(7);

    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Life { delta: 2 })
        .unwrap();
    state
        .resolve_and_apply_player_edit(P0, ResolvedPlayerEdit::Energy { delta: 3 })
        .unwrap();
    state
        .resolve_and_apply_player_edit(
            P0,
            ResolvedPlayerEdit::Counter {
                kind: PlayerCounterKind::Experience,
                delta: 1,
            },
        )
        .unwrap();
    state
        .resolve_and_apply_player_edit(
            P0,
            ResolvedPlayerEdit::Speed {
                old: None,
                new: Some(3),
            },
        )
        .unwrap();

    let player = state.players.iter().find(|player| player.id == P0).unwrap();
    assert_eq!(player.life, 22);
    assert_eq!(player.life_gained_this_turn, 2);
    assert_eq!(player.energy, 3);
    assert_eq!(
        player.player_counter(&PlayerCounterKind::Experience),
        1,
        "the counter edit must not overwrite the preceding scalar edits"
    );
    assert_eq!(player.speed, Some(3));
    assert_eq!(
        semantic_commands(&state).len(),
        4,
        "each final scalar edit has one journal command"
    );
}

fn counter_spell_states() -> (GameState, GameState, ObjectId) {
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P0, "Counter Target", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Stony Strength", false, STONY_STRENGTH_ORACLE)
        .id();
    let mut runner = scenario.build();
    let pre_state = runner.state().clone();

    runner.cast(spell).target_object(target).resolve();

    (pre_state, runner.state().clone(), target)
}

/// A real counter spell records the final object-counter delivery. Replaying
/// the semantic journal never consults the replacement pipeline a second time.
#[test]
fn real_counter_spell_replays_recorded_object_counter_delivery() {
    let (pre_state, ordinary_state, target) = counter_spell_states();
    let commands = semantic_commands(&ordinary_state);
    assert!(commands.iter().any(|command| matches!(
        command,
        ResolvedRulesCommand::ObjectCounter(command)
            if command.object.object_id == target
                && command.counter_type == CounterType::Plus1Plus1
    )));

    let mut replay = pre_state;
    replay.resolved_rules_journal = ordinary_state.resolved_rules_journal.clone();
    for command in &commands {
        apply_semantic_command(&mut replay, command);
    }

    assert_eq!(
        replay.objects[&target].counters(Reader::Outside),
        ordinary_state.objects[&target].counters(Reader::Outside),
        "replay preserves the final post-replacement counter count"
    );
    assert_eq!(
        replay.counter_added_this_turn, ordinary_state.counter_added_this_turn,
        "counter history is part of the semantic counter delivery"
    );
}

/// Counter deliveries are exact occurrence transitions: a duplicate does not
/// add more counters, and an object with the same storage id but a new
/// incarnation is rejected.
#[test]
fn recorded_counter_rejects_double_apply_and_stale_incarnation() {
    let (pre_state, ordinary_state, target) = counter_spell_states();
    let command = semantic_commands(&ordinary_state)
        .into_iter()
        .find_map(|command| match command {
            ResolvedRulesCommand::ObjectCounter(command) if command.object.object_id == target => {
                Some(command)
            }
            _ => None,
        })
        .expect("Stony Strength must journal its object-counter delivery");

    let mut replay = pre_state.clone();
    engine::game::effects::counters::apply_resolved_counter_edit(&mut replay, &command).unwrap();
    assert!(matches!(
        engine::game::effects::counters::apply_resolved_counter_edit(&mut replay, &command),
        Err(ResolvedObjectCounterReplayInvariantError::CounterPreconditionMismatch { .. })
    ));

    let mut stale = pre_state;
    stale.objects.get_mut(&target).unwrap().bump_incarnation();
    assert!(matches!(
        engine::game::effects::counters::apply_resolved_counter_edit(&mut stale, &command),
        Err(ResolvedObjectCounterReplayInvariantError::StaleObject { .. })
    ));
}

/// A finalized cast records an append-only spell history command. Applying it
/// twice fails its captured prefix rather than appending a duplicate history.
#[test]
fn real_spell_cast_replays_its_exact_ledger_record_once() {
    let (pre_state, ordinary_state, _) = counter_spell_states();
    let command = semantic_commands(&ordinary_state)
        .into_iter()
        .find_map(|command| match command {
            ResolvedRulesCommand::LedgerEdit(command)
                if matches!(&command.edit, ResolvedLedgerEdit::SpellCast { .. }) =>
            {
                Some(command)
            }
            _ => None,
        })
        .expect("the real spell cast must journal its exact ledger record");

    let mut replay = pre_state;
    engine::game::ledger::apply_resolved_ledger_edit(&mut replay, &command).unwrap();
    assert_eq!(
        replay.spells_cast_this_turn,
        ordinary_state.spells_cast_this_turn
    );
    assert_eq!(
        replay.spells_cast_this_game,
        ordinary_state.spells_cast_this_game
    );
    assert_eq!(
        replay.spells_cast_this_turn_by_player,
        ordinary_state.spells_cast_this_turn_by_player
    );
    assert!(matches!(
        engine::game::ledger::apply_resolved_ledger_edit(&mut replay, &command),
        Err(ResolvedLedgerEditReplayInvariantError::SpellCastPreconditionMismatch)
    ));
}

/// The trigger-ordering template edits `state`'s journal records from entry `start` on, in
/// journal order.
fn template_edits(
    state: &GameState,
    start: usize,
) -> Vec<engine::types::resolved_commands::ResolvedLedgerEditCommand> {
    state
        .resolved_rules_journal
        .entries_since(start)
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::LedgerEdit(command))
                if matches!(command.edit, ResolvedLedgerEdit::DecisionTemplateKey { .. }) =>
            {
                Some(command.clone())
            }
            _ => None,
        })
        .collect()
}

/// CR 603.3b: P0's order for Blood Artist's and Zulaport Cutthroat's triggers on one death records
/// the batch's ephemeral marker insert and its removal; the persistent template the order saves is
/// a standing preference and records nothing. The recorded edits replay onto the state before the
/// order; the marker's insert applied again finds its slot taken. A batch-boundary clear records
/// one removal per marker it drops, and none when there is none.
#[test]
fn a_trigger_order_marker_replays_its_exact_template_edit_once() {
    use engine::game::ledger::apply_resolved_ledger_edit;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::{CastPaymentMode, WaitingFor};
    use engine::types::mana::{ManaType, ManaUnit};
    use engine::types::zones::Zone;
    let Some(db) = crate::support::shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Blood Artist", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&shock].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: shock,
            card_id,
            targets: vec![bears],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Shock is cast at the Bears");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(engine::types::ability::TargetRef::Object(bears)),
        })
        .expect("the Bears are a legal target");
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("priority passes");
    }
    let WaitingFor::OrderTriggers {
        player, triggers, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the death asks for an order: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((*player, triggers.len()), (P0, 2));
    let before = runner.state().clone();
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("P0 orders its triggers");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(engine::types::ability::TargetRef::Player(P1)),
            })
            .expect("Blood Artist targets P1");
    }
    let after = runner.state();
    let persistent: Vec<_> = after
        .decision_templates
        .iter()
        .filter(|template| template.key.is_persistent())
        .collect();
    assert_eq!(persistent.len(), 1);

    let edits = template_edits(after, before.resolved_rules_journal.entries().len());
    let shape: Vec<_> = edits
        .iter()
        .map(|command| match &command.edit {
            ResolvedLedgerEdit::DecisionTemplateKey {
                expected_old,
                resulting,
            } => (
                expected_old.as_ref().map(|t| t.key.is_persistent()),
                resulting.as_ref().map(|t| t.key.is_persistent()),
            ),
            _ => unreachable!("only template edits are kept"),
        })
        .collect();
    assert!(
        shape
            .iter()
            .all(|(old, new)| *old != Some(true) && *new != Some(true)),
        "{shape:?}"
    );
    assert!(shape.contains(&(None, Some(false))), "{shape:?}");
    assert!(shape.contains(&(Some(false), None)), "{shape:?}");

    let mut replay = before.clone();
    for command in &edits {
        apply_resolved_ledger_edit(&mut replay, command).expect("the recorded edit applies");
    }
    let unsaved: Vec<_> = after
        .decision_templates
        .iter()
        .filter(|template| !template.key.is_persistent())
        .cloned()
        .collect();
    assert_eq!(replay.decision_templates, unsaved);
    let marker = edits
        .iter()
        .find(|command| {
            matches!(&command.edit, ResolvedLedgerEdit::DecisionTemplateKey {
                expected_old: None,
                resulting: Some(template),
            } if template.key.is_ephemeral())
        })
        .expect("the batch's marker insert");
    let mut marked = before;
    apply_resolved_ledger_edit(&mut marked, marker).expect("the marker installs");
    assert!(matches!(
        apply_resolved_ledger_edit(&mut marked.clone(), marker),
        Err(ResolvedLedgerEditReplayInvariantError::DecisionTemplatePreconditionMismatch)
    ));
    let recorded = |state: &GameState| state.resolved_rules_journal.entries().len();
    for markers in [1, 0] {
        let start = recorded(&marked);
        marked.clear_ephemeral_trigger_order_templates();
        assert_eq!(template_edits(&marked, start).len(), markers);
        assert!(marked
            .decision_templates
            .iter()
            .all(|template| !template.key.is_ephemeral()));
    }
}

const ROOTWATER_ORACLE: &str =
    "{T}: Gain control of target creature for as long as that creature is enchanted.";
const HOLY_STRENGTH_ORACLE: &str = "Enchant creature\nEnchanted creature gets +1/+2.";
const DISENCHANT_ORACLE: &str = "Destroy target artifact or enchantment.";
const PACIFISM_ORACLE: &str = "Enchant creature\nEnchanted creature can't attack or block.";

fn rootwater_activation(runner: &mut GameRunner, source: ObjectId, recipient: ObjectId) {
    use engine::types::ability::{AbilityKind, EffectKind};
    use engine::types::events::GameEvent;
    let index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .unwrap();
    let outcome = runner
        .activate(source, index)
        .target_object(recipient)
        .resolve();
    assert!(outcome.state().objects[&source].tapped);
    assert_eq!(outcome.state().objects[&recipient].controller, P0);
    assert!(outcome.events().iter().any(|event| matches!(event,
        GameEvent::ControllerChanged { object_id, old_controller: P1, new_controller: P0, .. }
            if *object_id == recipient)));
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::GainControl,
            ..
        }
    )));
}

fn retirement_batches(
    state: &GameState,
    start: usize,
) -> Vec<engine::types::resolved_commands::ResolvedContinuousEffectRetirementCommand> {
    state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|entry| match entry.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Retire(command) => Some(command.clone()),
                ResolvedContinuousEffectEdit::Install(_)
                | ResolvedContinuousEffectEdit::Rewrite(_)
                | ResolvedContinuousEffectEdit::Restriction(_)
                | ResolvedContinuousEffectEdit::Shield(_)
                | ResolvedContinuousEffectEdit::SingleUsePlay(_) => None,
            },
            _ => None,
        })
        .collect()
}

fn growth_install(
    state: &GameState,
    start: usize,
) -> engine::types::resolved_commands::ResolvedContinuousEffectCommand {
    let installs: Vec<_> = state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|entry| match entry.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Install(command)
                    if command.effect.source_name == "Giant Growth" =>
                {
                    Some(command.clone())
                }
                ResolvedContinuousEffectEdit::Install(_)
                | ResolvedContinuousEffectEdit::Retire(_)
                | ResolvedContinuousEffectEdit::Rewrite(_)
                | ResolvedContinuousEffectEdit::Restriction(_)
                | ResolvedContinuousEffectEdit::Shield(_)
                | ResolvedContinuousEffectEdit::SingleUsePlay(_) => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(installs.len(), 1);
    installs[0].clone()
}

#[test]
fn rootwater_aura_exit_replays_before_later_growth_install() {
    use engine::game::effects::attach::attach_to;
    use engine::types::game_state::TransientContinuousEffect;
    use engine::types::identifiers::ObjectIncarnationRef;
    use engine::types::resolved_commands::ResolvedContinuousEffectReplayInvariantError;
    use engine::types::zones::Zone;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Rootwater Matriarch", 2, 3, ROOTWATER_ORACLE)
        .id();
    let recipient = scenario.add_vanilla(P1, 2, 2);
    let aura = scenario
        .add_enchantment_from_oracle(P0, "Holy Strength", HOLY_STRENGTH_ORACLE)
        .with_subtypes(vec!["Aura"])
        .id();
    let removal = scenario
        .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, recipient);
    rootwater_activation(&mut runner, source, recipient);
    assert_eq!(runner.state().transient_continuous_effects.len(), 1);
    let old: TransientContinuousEffect = runner.state().transient_continuous_effects[0].clone();
    let recipient_ref = ObjectIncarnationRef::from_object(&runner.state().objects[&recipient]);
    assert_eq!(old.affected_recipient, Some(recipient_ref));
    assert_eq!(old.duration_subject, Some(recipient_ref));
    let committed = runner.cast(removal).target_object(aura).commit();
    let prefix = committed.state().clone();
    let start = prefix.resolved_rules_journal.entries().len();
    assert_eq!(prefix.objects[&removal].zone, Zone::Stack);
    assert_eq!(
        prefix.objects[&aura]
            .attached_to
            .and_then(|host| host.as_object()),
        Some(recipient)
    );
    assert_eq!(prefix.transient_continuous_effects[0], old);
    committed.resolve().assert_zone(&[aura], Zone::Graveyard);
    assert!(runner.state().objects[&aura].attached_to.is_none());
    assert!(!runner.state().objects[&recipient]
        .attachments
        .contains(&aura));
    assert_eq!(runner.state().objects[&recipient].controller, P1);
    assert!(runner.state().transient_continuous_effects.is_empty());
    runner.cast(growth).target_object(recipient).resolve();
    let live = runner.state();
    let install = growth_install(live, start);
    assert_eq!(install.expected_installed_count, 0);
    let batches = retirement_batches(live, start);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].effects, vec![old.clone()]);
    let commands: Vec<_> = live
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|entry| entry.command.as_ref())
        .filter(|command| match command {
            ResolvedRulesCommand::ZoneChange(command) => command.object.object_id == aura,
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Retire(_)
                | ResolvedContinuousEffectEdit::Rewrite(_)
                | ResolvedContinuousEffectEdit::Restriction(_)
                | ResolvedContinuousEffectEdit::Shield(_)
                | ResolvedContinuousEffectEdit::SingleUsePlay(_) => true,
                ResolvedContinuousEffectEdit::Install(command) => {
                    command.effect.source_name == "Giant Growth"
                }
            },
            _ => false,
        })
        .collect();
    assert!(matches!(
        commands.as_slice(),
        [
            ResolvedRulesCommand::ZoneChange(_),
            ResolvedRulesCommand::ContinuousEffect(_),
            ResolvedRulesCommand::ContinuousEffect(_)
        ]
    ));
    let mut replay = prefix;
    let journal = replay.resolved_rules_journal.clone();
    apply_semantic_command(&mut replay, commands[0]);
    assert!(replay.objects[&aura].attached_to.is_none());
    assert!(!replay.objects[&recipient].attachments.contains(&aura));
    assert_eq!(
        replay.transient_continuous_effects[0], old,
        "zone replay is structural, so this is the missing-receipt discriminator"
    );
    assert_eq!(
        replay.clone().apply_resolved_continuous_effect(&install),
        Err(
            ResolvedContinuousEffectReplayInvariantError::InstalledCountPreconditionMismatch {
                expected: 0,
                found: 1
            }
        )
    );
    let allocators = (
        replay.next_continuous_effect_id,
        replay.next_timestamp,
        replay.next_end_effect_group_id,
    );
    apply_semantic_command(&mut replay, commands[1]);
    assert!(replay.transient_continuous_effects.is_empty());
    assert_eq!(
        allocators,
        (
            replay.next_continuous_effect_id,
            replay.next_timestamp,
            replay.next_end_effect_group_id
        )
    );
    let mut extra = replay.clone();
    let mut unrelated = old.clone();
    unrelated.id += 1000;
    extra.transient_continuous_effects.push_back(unrelated);
    assert_eq!(
        extra.apply_resolved_continuous_effect(&install),
        Err(
            ResolvedContinuousEffectReplayInvariantError::InstalledCountPreconditionMismatch {
                expected: 0,
                found: 1
            }
        )
    );
    apply_semantic_command(&mut replay, commands[2]);
    assert_eq!(replay.resolved_rules_journal, journal);
    engine::game::layers::evaluate_layers(&mut replay);
    assert_eq!(replay.resolved_rules_journal, journal);
    // CR 611.2b: last Aura loss ends control; Growth alone makes the 2/2 a 5/5.
    for state in [&replay, live] {
        assert_eq!(state.objects[&recipient].controller, P1);
        assert_eq!(
            (
                state.objects[&recipient].power(Reader::Outside),
                state.objects[&recipient].toughness(Reader::Outside)
            ),
            (Some(5), Some(5))
        );
        assert_eq!(
            state
                .transient_continuous_effects
                .iter()
                .collect::<Vec<_>>(),
            vec![&install.effect]
        );
    }
}

fn recipient_condition(
    property: engine::types::ability::FilterProp,
) -> engine::types::ability::StaticCondition {
    use engine::types::ability::{StaticCondition, TargetFilter, TypedFilter};
    StaticCondition::RecipientMatchesFilter {
        filter: TargetFilter::Typed(TypedFilter::default().properties(vec![property])),
    }
}

fn enchanted_condition() -> engine::types::ability::StaticCondition {
    use engine::types::ability::{AttachmentKind, FilterProp, SourceExclusion};
    recipient_condition(FilterProp::HasAttachment {
        kind: AttachmentKind::Aura,
        controller: None,
        exclude_source: SourceExclusion::Include,
    })
}

#[test]
fn settled_compound_and_successive_wave_retirements_replay_exactly() {
    use engine::types::ability::{
        ContinuousModification, Duration, FilterProp, StaticCondition, TargetFilter,
    };
    use engine::types::game_state::TransientContinuousEffectBindings;
    use engine::types::identifiers::ObjectIncarnationRef;
    // Typed contract fixtures, not invented Oracle abilities. The mutations
    // still run through real Disenchant and Giant Growth casts.
    for successive_waves in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let a = scenario.add_vanilla(P0, 2, 2);
        let b = scenario.add_vanilla(P0, 2, 2);
        let holy = scenario
            .add_enchantment_from_oracle(P0, "Holy Strength", HOLY_STRENGTH_ORACLE)
            .with_subtypes(vec!["Aura"])
            .id();
        let pacifism = scenario
            .add_enchantment_from_oracle(P0, "Pacifism", PACIFISM_ORACLE)
            .with_subtypes(vec!["Aura"])
            .id();
        let removal = scenario
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT_ORACLE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let growth = scenario
            .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), holy, a);
        engine::game::effects::attach::attach_to(
            runner.state_mut(),
            pacifism,
            if successive_waves { b } else { a },
        );
        assert!(runner.state().objects[&a].attachments.contains(&holy));
        assert!(
            runner.state().objects[&if successive_waves { b } else { a }]
                .attachments
                .contains(&pacifism)
        );
        let a_ref = ObjectIncarnationRef::from_object(&runner.state().objects[&a]);
        let b_ref = ObjectIncarnationRef::from_object(&runner.state().objects[&b]);
        let power = recipient_condition(FilterProp::PowerExceedsBase);
        let (subject, affected, condition, modification) = if successive_waves {
            (
                a_ref,
                b_ref,
                enchanted_condition(),
                ContinuousModification::AddPower { value: 1 },
            )
        } else {
            (
                a_ref,
                a_ref,
                StaticCondition::And {
                    conditions: vec![enchanted_condition(), power.clone()],
                },
                ContinuousModification::AddToughness { value: 1 },
            )
        };
        let first = runner
            .state_mut()
            .add_transient_continuous_effect_with_bindings(
                a,
                P0,
                Duration::ForAsLongAs { condition },
                TargetFilter::SpecificObject {
                    id: affected.object_id,
                },
                vec![modification],
                None,
                TransientContinuousEffectBindings {
                    affected_recipient: Some(affected),
                    duration_subject: Some(subject),
                    granting_object: None,
                    fixed_affected_set: None,
                },
            )
            .expect("the fixture's duration begins");
        engine::game::layers::flush_layers(runner.state_mut());
        let second = successive_waves.then(|| {
            let id = runner
                .state_mut()
                .add_transient_continuous_effect_with_bindings(
                    b,
                    P0,
                    Duration::ForAsLongAs { condition: power },
                    TargetFilter::SpecificObject { id: b },
                    vec![ContinuousModification::AddToughness { value: 1 }],
                    None,
                    TransientContinuousEffectBindings {
                        affected_recipient: Some(b_ref),
                        duration_subject: Some(b_ref),
                        granting_object: None,
                        fixed_affected_set: None,
                    },
                )
                .expect("the fixture's duration begins");
            engine::game::layers::flush_layers(runner.state_mut());
            id
        });
        assert_eq!(
            runner.state().objects[&affected.object_id].power(Reader::Outside),
            Some(3)
        );
        assert_eq!(
            runner.state().transient_continuous_effects.len(),
            if successive_waves { 2 } else { 1 }
        );
        let committed = runner.cast(removal).target_object(holy).commit();
        let prefix = committed.state().clone();
        let start = prefix.resolved_rules_journal.entries().len();
        committed.resolve();
        assert!(runner.state().objects[&pacifism].attached_to.is_some());
        assert_eq!(
            runner.state().objects[&affected.object_id].power(Reader::Outside),
            Some(2)
        );
        assert!(runner.state().transient_continuous_effects.is_empty());
        runner
            .cast(growth)
            .target_object(affected.object_id)
            .resolve();
        let batches = retirement_batches(runner.state(), start);
        assert_eq!(batches.len(), if successive_waves { 2 } else { 1 });
        assert_eq!(
            batches[0].effects.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![first]
        );
        if let Some(second) = second {
            assert_eq!(
                batches[1].effects.iter().map(|e| e.id).collect::<Vec<_>>(),
                vec![second]
            );
        }
        let install = growth_install(runner.state(), start);
        assert_eq!(install.expected_installed_count, 0);
        let mut replay = prefix;
        let journal = replay.resolved_rules_journal.clone();
        let ordered: Vec<_> = runner
            .state()
            .resolved_rules_journal
            .entries()
            .iter()
            .skip(start)
            .filter_map(|entry| entry.command.as_ref())
            .filter(|command| match command {
                ResolvedRulesCommand::ZoneChange(command) => command.object.object_id == holy,
                ResolvedRulesCommand::ContinuousEffect(_) => true,
                _ => false,
            })
            .collect();
        assert!(matches!(
            ordered.first(),
            Some(ResolvedRulesCommand::ZoneChange(_))
        ));
        assert_eq!(ordered.len(), batches.len() + 2);
        for command in ordered {
            apply_semantic_command(&mut replay, command);
        }
        engine::game::layers::evaluate_layers(&mut replay);
        assert_eq!(replay.resolved_rules_journal, journal);
        assert_eq!(
            replay
                .transient_continuous_effects
                .iter()
                .collect::<Vec<_>>(),
            vec![&install.effect]
        );
        assert_eq!(
            (
                replay.objects[&affected.object_id].power(Reader::Outside),
                replay.objects[&affected.object_id].toughness(Reader::Outside)
            ),
            (Some(5), Some(5))
        );
    }
}

#[test]
fn rootwater_retirement_is_per_recipient_and_only_after_the_last_aura() {
    use engine::types::ability::TargetRef;
    use engine::types::keywords::Keyword;
    use engine::types::zones::Zone;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sources = [0, 1].map(|_| {
        scenario
            .add_creature_from_oracle(P0, "Rootwater Matriarch", 2, 3, ROOTWATER_ORACLE)
            .id()
    });
    let recipients = [0, 1].map(|_| scenario.add_vanilla(P1, 2, 2));
    let auras = [0, 1, 2].map(|_| {
        scenario
            .add_enchantment_from_oracle(P1, "Holy Strength", HOLY_STRENGTH_ORACLE)
            .with_subtypes(vec!["Aura"])
            .id()
    });
    let removals = [0, 1].map(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Disenchant", true, DISENCHANT_ORACLE)
            .with_mana_cost(ManaCost::zero())
            .id()
    });
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let replacement = scenario
        .add_spell_to_hand_from_oracle(P0, "Holy Strength", false, HOLY_STRENGTH_ORACLE)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], HOLY_STRENGTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    for (aura, recipient) in [
        (auras[0], recipients[0]),
        (auras[1], recipients[0]),
        (auras[2], recipients[1]),
    ] {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, recipient);
    }
    for (source, recipient) in sources.into_iter().zip(recipients) {
        rootwater_activation(&mut runner, source, recipient);
    }
    let effects: Vec<_> = sources
        .into_iter()
        .map(|source| {
            runner
                .state()
                .transient_continuous_effects
                .iter()
                .find(|e| e.source_id == source)
                .unwrap()
                .clone()
        })
        .collect();
    let first_start = runner.state().resolved_rules_journal.entries().len();
    runner
        .cast(removals[0])
        .target_object(auras[0])
        .resolve()
        .assert_zone(&[auras[0]], Zone::Graveyard);
    assert_eq!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .collect::<Vec<_>>(),
        effects.iter().collect::<Vec<_>>()
    );
    assert!(retirement_batches(runner.state(), first_start).is_empty());
    assert_eq!(runner.state().objects[&recipients[0]].controller, P0);
    assert!(runner.state().objects[&recipients[0]]
        .attachments
        .contains(&auras[1]));
    let committed = runner.cast(removals[1]).target_object(auras[1]).commit();
    let prefix = committed.state().clone();
    let start = prefix.resolved_rules_journal.entries().len();
    committed
        .resolve()
        .assert_zone(&[auras[1]], Zone::Graveyard);
    assert_eq!(runner.state().objects[&recipients[0]].controller, P1);
    assert_eq!(runner.state().objects[&recipients[1]].controller, P0);
    assert_eq!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .collect::<Vec<_>>(),
        vec![&effects[1]]
    );
    let batches = retirement_batches(runner.state(), start);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].effects, vec![effects[0].clone()]);
    runner.cast(growth).target_object(recipients[0]).resolve();
    let install = growth_install(runner.state(), start);
    assert_eq!(install.expected_installed_count, 1);
    let mut replay = prefix;
    let journal = replay.resolved_rules_journal.clone();
    for command in runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|e| e.command.as_ref())
    {
        match command {
            ResolvedRulesCommand::ZoneChange(c) if c.object.object_id == auras[1] => {
                apply_semantic_command(&mut replay, command)
            }
            ResolvedRulesCommand::ContinuousEffect(_) => {
                apply_semantic_command(&mut replay, command)
            }
            _ => {}
        }
    }
    engine::game::layers::evaluate_layers(&mut replay);
    assert_eq!(replay.resolved_rules_journal, journal);
    assert_eq!(
        replay
            .transient_continuous_effects
            .iter()
            .collect::<Vec<_>>(),
        vec![&effects[1], &install.effect]
    );
    assert_eq!(replay.objects[&recipients[0]].controller, P1);
    let object = &runner.state().objects[&replacement];
    assert_eq!(object.zone, Zone::Hand);
    assert_eq!(object.card_types.core_types, vec![CoreType::Enchantment]);
    assert!(object
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Aura"));
    assert!(object
        .keywords
        .iter()
        .any(|keyword| matches!(keyword, Keyword::Enchant(_))));
    let committed = runner
        .cast(replacement)
        .target_object(recipients[0])
        .commit();
    assert_eq!(committed.state().objects[&replacement].zone, Zone::Stack);
    let entry = committed
        .state()
        .stack
        .back()
        .expect("the Aura must be on the stack");
    assert_eq!(entry.source_id, replacement);
    // CR 303.4a: the replacement Aura must commit its actual enchant target.
    assert_eq!(
        entry
            .ability()
            .expect("the Aura must carry its enchant target")
            .targets,
        vec![TargetRef::Object(recipients[0])]
    );
    committed
        .resolve()
        .assert_zone(&[replacement], Zone::Battlefield);
    // CR 608.3c: reenchantment must actually reach the intended recipient.
    assert_eq!(
        runner.state().objects[&replacement]
            .attached_to
            .and_then(|host| host.as_object()),
        Some(recipients[0])
    );
    assert!(runner.state().objects[&recipients[0]]
        .attachments
        .contains(&replacement));
    // CR 611.2b: a new Aura cannot restart A's retired grant; B remains exact.
    assert_eq!(runner.state().objects[&recipients[0]].controller, P1);
    assert_eq!(runner.state().objects[&recipients[1]].controller, P0);
    assert!(runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|e| e == &effects[1]));
    assert!(!runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|e| e.id == effects[0].id));
}

const MASTER_THIEF_ORACLE: &str = "When this creature enters, gain control of target artifact for as long as you control this creature.";
const SWITCHEROO_ORACLE: &str = "Exchange control of two target creatures.";
const ACT_OF_TREASON_ORACLE: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const CLEVER_CONCEALMENT_ORACLE: &str = "Convoke (Your creatures can help cast this spell. Each creature you tap while casting this spell pays for {1} or one mana of that creature's color.)\nAny number of target nonland permanents you control phase out. (Treat them and anything attached to them as though they don't exist until your next turn.)";

/// A zero-cost spell in P0's hand: (name, is_instant, keywords, Oracle text).
type HandSpell = (&'static str, bool, &'static [&'static str], &'static str);

const SWITCHEROO: HandSpell = ("Switcheroo", false, &[], SWITCHEROO_ORACLE);
const ACT_OF_TREASON: HandSpell = ("Act of Treason", false, &[], ACT_OF_TREASON_ORACLE);
const CLEVER_CONCEALMENT: HandSpell = (
    "Clever Concealment",
    true,
    &["Convoke"],
    CLEVER_CONCEALMENT_ORACLE,
);
const GIANT_GROWTH: HandSpell = ("Giant Growth", true, &[], GIANT_GROWTH_ORACLE);

/// Master Thief (P0) has stolen P1's Loot. Returns the runner just after the
/// steal resolves, `[thief, loot, P1 wolf]` and the given spells in P0's hand.
fn thief_steals_loot(spells: &[HandSpell]) -> (GameRunner, [ObjectId; 3], Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let wolf = scenario.add_vanilla(P1, 2, 2);
    let loot = scenario.add_artifact_from_oracle(P1, "Loot", "").id();
    let thief = scenario
        .add_creature_to_hand_from_oracle(P0, "Master Thief", 2, 2, MASTER_THIEF_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let spells = spells
        .iter()
        .map(|&(name, is_instant, keywords, oracle)| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, is_instant, oracle)
                .from_oracle_text_with_keywords(keywords, oracle)
                .with_mana_cost(ManaCost::zero())
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.cast(thief).target_object(loot).resolve();
    assert_eq!(runner.state().objects[&loot].controller, P0);
    assert!(matches!(
        runner.state().transient_continuous_effects[0].duration,
        engine::types::ability::Duration::WhileControllingHost
    ));
    (runner, [thief, loot, wolf], spells)
}

/// Replays every command journaled after `prefix`, settles, and requires the
/// replayed board to match the live one exactly.
fn assert_suffix_replays_exactly(prefix: GameState, live: &GameState, objects: &[ObjectId]) {
    let start = prefix.resolved_rules_journal.entries().len();
    let mut replay = prefix;
    for command in live
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|entry| entry.command.as_ref())
    {
        apply_semantic_command(&mut replay, command);
    }
    engine::game::layers::evaluate_layers(&mut replay);
    for id in objects {
        assert_eq!(replay.objects[id].controller, live.objects[id].controller);
        assert_eq!(
            replay.objects[id].power(Reader::Outside),
            live.objects[id].power(Reader::Outside)
        );
    }
    assert_eq!(
        replay.transient_continuous_effects,
        live.transient_continuous_effects
    );
}

/// CR 611.2b: losing control of Master Thief ends its steal for good, so Loot
/// stays with its owner after the Thief comes back. The ending is a settled
/// lapse with no command of its own, so exact replay must carry its receipt.
#[test]
fn master_thief_control_loss_replays_before_its_return_and_later_install() {
    let (mut runner, [thief, loot, wolf], spells) =
        thief_steals_loot(&[SWITCHEROO, ACT_OF_TREASON, GIANT_GROWTH]);
    let prefix = runner.state().clone();
    runner
        .cast(spells[0])
        .target_objects(&[thief, wolf])
        .resolve();
    assert_eq!(runner.state().objects[&thief].controller, P1);
    assert_eq!(runner.state().objects[&loot].controller, P1);
    runner.cast(spells[1]).target_object(thief).resolve();
    assert_eq!(runner.state().objects[&thief].controller, P0);
    assert_eq!(runner.state().objects[&loot].controller, P1);
    runner.cast(spells[2]).target_object(thief).resolve();
    assert_suffix_replays_exactly(prefix, runner.state(), &[thief, loot, wolf]);
}

/// CR 702.26f + CR 611.2b: phasing Master Thief out ends its steal, so Loot
/// returns to its owner and stays there; exact replay must agree.
#[test]
fn master_thief_phase_out_replays_before_later_install() {
    let (mut runner, [thief, loot, wolf], spells) =
        thief_steals_loot(&[CLEVER_CONCEALMENT, GIANT_GROWTH]);
    let prefix = runner.state().clone();
    runner.cast(spells[0]).target_object(thief).resolve();
    assert_eq!(runner.state().objects[&loot].controller, P1);
    runner.cast(spells[1]).target_object(wolf).resolve();
    assert_suffix_replays_exactly(prefix, runner.state(), &[thief, loot, wolf]);
}

const DANNY_PINK_ORACLE: &str = "Mentor (Whenever this creature attacks, put a +1/+1 counter on target attacking creature with lesser power.)\nCreatures you control have \"Whenever one or more counters are put on this creature for the first time each turn, draw a card.\"";

fn card_db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("these rows read real cards from the card fixture")
}

/// Basic lands on P0's battlefield: the casts below pay by tapping them, so each slice carries
/// its own mana commands.
fn lands(scenario: &mut GameScenario, colors: &[ManaColor]) {
    for &color in colors {
        scenario.add_basic_land(P0, color);
    }
}

/// Answers every target prompt with P1 and passes priority until `stop` holds or the stack
/// empties.
fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) {
    use engine::types::ability::TargetRef;
    use engine::types::game_state::WaitingFor;
    for _ in 0..80 {
        if stop(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            _ => return,
        };
        runner.act(action).expect("the prompt is answered");
    }
}

fn journal_slice(pre: &GameState, post: &GameState) -> Vec<ResolvedRulesCommand> {
    post.resolved_rules_journal
        .entries_since(pre.resolved_rules_journal.entries().len())
        .iter()
        .filter_map(|entry| entry.command.clone())
        .collect()
}

fn reapply(pre: &GameState, post: &GameState) -> GameState {
    let mut replay = pre.clone();
    for command in journal_slice(pre, post) {
        apply_semantic_command(&mut replay, &command);
    }
    replay
}

fn differing(a: &GameState, b: &GameState) -> Vec<String> {
    engine::analysis::repetition_delta::repetition_state_diff(a, b)
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn ledger_edits(
    pre: &GameState,
    post: &GameState,
    pick: fn(&ResolvedLedgerEdit) -> bool,
) -> Vec<engine::types::resolved_commands::ResolvedLedgerEditCommand> {
    journal_slice(pre, post)
        .into_iter()
        .filter_map(|command| match command {
            ResolvedRulesCommand::LedgerEdit(command) if pick(&command.edit) => Some(command),
            _ => None,
        })
        .collect()
}

/// Applies the slice's `pick` edits to `pre`: the comparator then sees `field` equal to
/// `post`'s, and a second apply of the last edit is refused with the returned error.
fn assert_ledger_edit_replays_once(
    pre: &GameState,
    post: &GameState,
    pick: fn(&ResolvedLedgerEdit) -> bool,
    field: &str,
) -> ResolvedLedgerEditReplayInvariantError {
    let edits = ledger_edits(pre, post, pick);
    assert!(!edits.is_empty(), "the slice records a {field} edit");
    assert!(
        differing(pre, post).iter().any(|f| f == field),
        "the slice changes {field}"
    );
    let mut replay = pre.clone();
    for edit in &edits {
        engine::game::ledger::apply_resolved_ledger_edit(&mut replay, edit).unwrap();
    }
    assert!(
        !differing(&replay, post).iter().any(|f| f == field),
        "replayed {field} equals live"
    );
    engine::game::ledger::apply_resolved_ledger_edit(&mut replay, edits.last().unwrap())
        .expect_err("a second apply is refused")
}

/// Niv-Mizzet, Parun on P0's battlefield and Divination committed; the state before the cast.
fn niv_board() -> (GameRunner, GameState) {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Niv-Mizzet, Parun", Zone::Battlefield, db);
    let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D"]);
    lands(&mut scenario, &[ManaColor::Blue; 3]);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    drop(runner.cast(divination).commit());
    (runner, pre)
}

/// The Niv board driven until `stop`, every Niv target P1.
fn niv_divination(stop: impl Fn(&GameState) -> bool) -> (GameState, GameState) {
    let (mut runner, pre) = niv_board();
    drive_until(&mut runner, stop);
    (pre, runner.state().clone())
}

/// The Niv board before the cast, at Niv's first damage trigger's target prompt, and after P0
/// answers it with P1.
fn niv_trigger_target() -> (GameState, GameState, GameState) {
    use engine::types::ability::TargetRef;
    use engine::types::game_state::WaitingFor;
    let (mut runner, pre) = niv_board();
    drive_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::TriggerTargetSelection { .. })
    });
    let prompt = runner.state().clone();
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Niv's trigger takes its target");
    (pre, prompt, runner.state().clone())
}

fn settled(state: &GameState) -> bool {
    state.stack.is_empty()
}

#[test]
fn damage_dealt_edit_replays_once() {
    let (pre, post) = niv_divination(settled);
    assert_eq!(
        post.players[1].life,
        pre.players[1].life - 3,
        "three Niv triggers"
    );
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        |edit| matches!(edit, ResolvedLedgerEdit::DamageDealt { .. }),
        "damage_dealt_this_turn",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::AppendLengthMismatch { .. }
    ));
    assert!(differing(&pre, &post)
        .iter()
        .any(|f| f == "objects_that_dealt_damage"));
    let mut replay = pre.clone();
    for edit in ledger_edits(&pre, &post, |edit| {
        matches!(edit, ResolvedLedgerEdit::DamageDealt { .. })
    }) {
        engine::game::ledger::apply_resolved_ledger_edit(&mut replay, &edit).unwrap();
    }
    assert!(!differing(&replay, &post)
        .iter()
        .any(|f| f == "objects_that_dealt_damage"));
}

#[test]
fn player_action_edit_replays_once() {
    let (pre, post) = niv_divination(settled);
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        |edit| matches!(edit, ResolvedLedgerEdit::PlayerActionRecorded { .. }),
        "player_actions_this_turn",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::AppendLengthMismatch { .. }
    ));
}

#[test]
fn loop_decision_tally_edit_replays_once() {
    let (pre, post) = niv_divination(settled);
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        |edit| matches!(edit, ResolvedLedgerEdit::LoopDecisionTallied { .. }),
        "loop_decision_tally",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::LoopDecisionTallyMismatch { .. }
    ));
}

#[test]
fn turn_tally_edit_replays_once() {
    let (pre, post) = niv_divination(settled);
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        |edit| {
            matches!(
                edit,
                ResolvedLedgerEdit::TurnTally {
                    tally: engine::types::resolved_commands::ResolvedTurnTally::AbilityResolved { .. },
                    ..
                }
            )
        },
        "ability_resolutions_this_turn",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::TurnTallyMismatch { .. }
    ));
}

/// CR 701.14a: Prey Upon twice with the same creature you control records that fighter once.
#[test]
fn creature_fought_edit_replays_once() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let mine = scenario.add_vanilla(P0, 5, 5);
    let theirs = [(); 2].map(|()| scenario.add_real_card(P1, "Memnite", Zone::Battlefield, db));
    let preys = [(); 2].map(|()| scenario.add_real_card(P0, "Prey Upon", Zone::Hand, db));
    lands(&mut scenario, &[ManaColor::Green; 2]);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    runner
        .cast(preys[0])
        .target_objects(&[mine, theirs[0]])
        .resolve();
    let first = runner.state().clone();
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &first,
        |edit| matches!(edit, ResolvedLedgerEdit::CreatureFought { .. }),
        "creatures_fought_this_turn",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::CreatureAlreadyFought(_)
    ));

    runner
        .cast(preys[1])
        .target_objects(&[mine, theirs[1]])
        .resolve();
    let second = runner.state().clone();
    let fighters: Vec<_> = ledger_edits(&first, &second, |edit| {
        matches!(edit, ResolvedLedgerEdit::CreatureFought { .. })
    })
    .into_iter()
    .map(|command| match command.edit {
        ResolvedLedgerEdit::CreatureFought { fighter } => fighter.object_id,
        _ => unreachable!(),
    })
    .collect();
    assert_eq!(fighters, [theirs[1]]);
    assert_eq!(
        second.creatures_fought_this_turn.len(),
        first.creatures_fought_this_turn.len() + 1
    );
    assert_eq!(
        second.objects[&mine].damage_marked(Reader::Outside),
        2,
        "both fights dealt their damage"
    );
    assert_eq!(second.objects[&theirs[1]].zone, Zone::Graveyard);
}

fn is_ring_edit(edit: &ResolvedLedgerEdit) -> bool {
    matches!(
        edit,
        ResolvedLedgerEdit::RingTierGained { .. } | ResolvedLedgerEdit::RingTempted { .. }
    )
}

/// The states before and after the Ring tempts P0 as `card` is cast from their hand, a creature
/// already on the battlefield and itself chosen where a Ring-bearer is asked for.
fn tempted(runner: &mut GameRunner, card: ObjectId) -> [GameState; 2] {
    use engine::types::game_state::WaitingFor;
    let mut pre = runner.state().clone();
    drop(runner.cast(card).commit());
    drive_until(runner, |state| state.battlefield.contains(&card));
    if runner.state().battlefield.contains(&card) {
        pre = runner.state().clone();
    }
    drive_until(runner, |state| {
        matches!(state.waiting_for, WaitingFor::ChooseRingBearer { .. }) || state.stack.is_empty()
    });
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseRingBearer { .. }
    ) {
        runner
            .act(GameAction::ChooseRingBearer { target: card })
            .expect("a Ring-bearer is chosen");
        drive_until(runner, |state| state.stack.is_empty());
    }
    [pre, runner.state().clone()]
}

/// CR 701.54a + CR 701.54c + CR 701.54d: Nazgûl ("When this creature enters, the Ring tempts you.")
/// cast twice, each its own Ring-bearer, and Birthday Escape ("Draw a card. The Ring
/// tempts you.") with no creature to choose: a replay gives the tier, the bearer and the count, and
/// refuses to count a temptation again.
#[test]
fn ring_temptation_edits_replay_once() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let nazguls = [(); 2].map(|()| scenario.add_real_card(P0, "Nazgûl", Zone::Hand, db));
    lands(&mut scenario, &[ManaColor::Black; 6]);
    let mut runner = scenario.build();
    for (at, nazgul) in nazguls.into_iter().enumerate() {
        let [pre, post] = tempted(&mut runner, nazgul);
        let tempts = at as u32 + 1;
        assert_eq!(post.ring_level[&P0], tempts as u8);
        assert_eq!(post.ring_bearer[&P0], Some(nazgul));
        assert_eq!(post.ring_tempt_count[&P0], tempts);
        for field in ["ring_level", "ring_bearer", "ring_tempt_count"] {
            let refused = assert_ledger_edit_replays_once(&pre, &post, is_ring_edit, field);
            assert_eq!(
                refused,
                ResolvedLedgerEditReplayInvariantError::RingTemptationMismatch {
                    expected: tempts - 1,
                    found: tempts,
                }
            );
        }
    }

    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let escape = scenario.add_real_card(P0, "Birthday Escape", Zone::Hand, db);
    scenario.with_library_top(P0, &["Card A", "Card B"]);
    lands(&mut scenario, &[ManaColor::Blue]);
    let mut runner = scenario.build();
    let [pre, post] = tempted(&mut runner, escape);
    assert_eq!(post.ring_tempt_count[&P0], 1);
    assert_eq!(post.ring_bearer.get(&P0).copied().flatten(), None);
    let bearers: Vec<_> = (ledger_edits(&pre, &post, is_ring_edit).into_iter())
        .filter_map(|command| match command.edit {
            ResolvedLedgerEdit::RingTempted { bearer, .. } => Some(bearer),
            _ => None,
        })
        .collect();
    assert_eq!(bearers, [None]);
}

/// CR 106.4: Priest of Gix ("When this creature enters, add {B}{B}{B}.") notes once that its
/// trigger added mana this turn.
#[test]
fn a_triggers_added_mana_edit_replays_once() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let priest = scenario.add_real_card(P0, "Priest of Gix", Zone::Hand, db);
    lands(&mut scenario, &[ManaColor::Black; 3]);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    runner.cast(priest).resolve();
    let post = runner.state().clone();
    let is_added_mana = |edit: &ResolvedLedgerEdit| {
        matches!(
            edit,
            ResolvedLedgerEdit::TriggerFired {
                edit: ResolvedTriggerLedgerEdit::AddedMana { .. },
                ..
            }
        )
    };
    assert_eq!(ledger_edits(&pre, &post, is_added_mana).len(), 1);
    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        is_added_mana,
        "triggered_abilities_added_mana_this_turn",
    );
    assert_eq!(
        refused,
        ResolvedLedgerEditReplayInvariantError::TriggerAlreadyRecorded
    );
}

/// Danny Pink and a creature P0 controls, with `fangs` Unexpected Fangs in P0's hand.
fn danny_pink_board() -> (GameRunner, ObjectId, [ObjectId; 2]) {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Danny Pink", 4, 3, DANNY_PINK_ORACLE);
    let creature = scenario.add_vanilla(P0, 2, 2);
    let fangs = [(); 2].map(|()| scenario.add_real_card(P0, "Unexpected Fangs", Zone::Hand, db));
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    lands(&mut scenario, &[ManaColor::Black; 4]);
    (scenario.build(), creature, fangs)
}

/// CR 122.1 + CR 603.2: Fangs puts two kinds of counter on the creature in one event, so the
/// granted "first time each turn" trigger draws once; a second Fangs that turn draws nothing.
#[test]
fn a_two_kind_placement_replays_one_counter_placement() {
    let (mut runner, creature, fangs) = danny_pink_board();
    let pre = runner.state().clone();
    drop(runner.cast(fangs[0]).target_object(creature).commit());
    let on_stack = runner.state().clone();
    drive_until(&mut runner, settled);
    let post = runner.state().clone();
    assert_eq!(
        post.players[0].library.len(),
        pre.players[0].library.len() - 1
    );

    let slice = journal_slice(&pre, &post);
    assert!(slice.iter().any(|command| matches!(command,
        ResolvedRulesCommand::LedgerEdit(edit) if matches!(&edit.edit, ResolvedLedgerEdit::TurnTally {
            tally: engine::types::resolved_commands::ResolvedTurnTally::CounterPlacement { object }, ..
        } if *object == creature))));
    assert_eq!(
        slice
            .iter()
            .filter(|command| matches!(command, ResolvedRulesCommand::ObjectCounter(_)))
            .count(),
        2
    );
    let routed = [
        "loop_decision_tally",
        "ability_resolutions_this_turn",
        "object_tap_count_this_turn",
        "object_counter_placement_count_this_turn",
        "player_actions_this_turn",
        "damage_dealt_this_turn",
        "objects_that_dealt_damage",
        "creatures_fought_this_turn",
        "batched_zone_change_trigger_fired",
    ];
    let left: Vec<_> = differing(&reapply(&on_stack, &post), &post)
        .into_iter()
        .filter(|field| routed.contains(&field.as_str()))
        .collect();
    assert_eq!(left, Vec::<String>::new());

    drop(runner.cast(fangs[1]).target_object(creature).commit());
    drive_until(&mut runner, settled);
    assert_eq!(
        runner.state().players[0].library.len(),
        pre.players[0].library.len() - 1,
        "a second Fangs that turn draws nothing"
    );
}

fn stack_edits(
    pre: &GameState,
    post: &GameState,
) -> Vec<engine::types::resolved_commands::ResolvedStackEntryEditCommand> {
    journal_slice(pre, post)
        .into_iter()
        .filter_map(|command| match command {
            ResolvedRulesCommand::StackEntryEdit(edit) => Some(*edit),
            _ => None,
        })
        .collect()
}

/// CR 405.2 + CR 603.3d: Niv's damage trigger takes its target as an edit of its own entry.
#[test]
fn stack_entry_edit_replays_once() {
    use engine::types::resolved_commands::ResolvedStackEntryEditReplayInvariantError as E;
    let (_, prompt, post) = niv_trigger_target();
    assert_eq!(
        post.stack.len(),
        2,
        "Divination under Niv's targeted trigger"
    );
    let edits = stack_edits(&prompt, &post);
    let edit = edits
        .last()
        .expect("the trigger's target is a stack-entry edit")
        .clone();
    assert!(!rendered_eq(&edit.expected_old, &edit.resulting));
    let mut replay = reapply(&prompt, &post);
    assert!(rendered_eq(&replay.stack, &post.stack));
    assert!(matches!(
        engine::game::stack::apply_resolved_stack_entry_edit(&mut replay, &edit),
        Err(E::ExpectedOldMismatch(_))
    ));
    let mut misplaced = edit.clone();
    misplaced.entry_position = 1 - edit.entry_position;
    assert!(matches!(
        engine::game::stack::apply_resolved_stack_entry_edit(&mut replay, &misplaced),
        Err(E::EntryIdentityMismatch { .. })
    ));
}

/// From `pre` to `post` the edit sits between its entry's push and its removal, and the slice
/// of the action that made it (`prompt` to `post`) re-applied reaches the live stack.
fn assert_edit_composes(pre: &GameState, prompt: &GameState, post: &GameState, object: ObjectId) {
    let slice = journal_slice(pre, post);
    let position = |pick: &dyn Fn(&ResolvedRulesCommand) -> bool| slice.iter().position(pick);
    let edit = position(&|command| {
        matches!(command, ResolvedRulesCommand::StackEntryEdit(edit) if edit.object == object)
    })
    .unwrap_or_else(|| panic!("{object:?} records a stack-entry edit"));
    let edits = slice
        .iter()
        .filter(|command| matches!(command, ResolvedRulesCommand::StackEntryEdit(edit) if edit.object == object))
        .count();
    assert_eq!(edits, 1, "{object:?} records one edit");
    let pushed = position(
        &|command| matches!(command, ResolvedRulesCommand::StackPush(push) if push.entry.id == object),
    );
    assert!(
        pushed.is_none_or(|pushed| pushed < edit),
        "push precedes the edit"
    );
    assert!(
        post.stack.iter().any(|entry| entry.id == object),
        "the edited entry is not yet removed"
    );
    assert!(
        !rendered_eq(&prompt.stack, &post.stack),
        "the action edits the stack"
    );
    assert!(rendered_eq(&reapply(prompt, post).stack, &post.stack));
}

/// CR 400.7 + CR 115.7d + CR 608.2b: Deflecting Swat moves Shock onto the creature Cloudshift
/// returned, a new object under the same id, so only the target's pin changes; the edit lands,
/// and Shock resolves against the returned creature.
#[test]
fn a_pin_only_retarget_lands_and_replays() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::TargetRef;
    use engine::types::game_state::WaitingFor;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_vanilla(P0, 2, 2);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let swat = scenario.add_real_card(P0, "Deflecting Swat", Zone::Hand, db);
    lands(
        &mut scenario,
        &[
            ManaColor::Red,
            ManaColor::White,
            ManaColor::Red,
            ManaColor::Red,
            ManaColor::Red,
        ],
    );
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    let incarnation = pre.objects[&bear].incarnation;
    drop(runner.cast(shock).target_object(bear).commit());
    drop(runner.cast(cloudshift).target_object(bear).commit());
    drive_until(&mut runner, |state| state.stack.len() == 1);
    assert!(
        runner.state().objects[&bear].incarnation > incarnation,
        "Cloudshift returns the creature as a new object"
    );
    drop(runner.cast(swat).target_object(shock).commit());
    let mut prompt = None;
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice { .. } => {
                prompt = Some(runner.state().clone());
                GameAction::RetargetSpell {
                    new_targets: vec![Some(TargetRef::Object(bear))],
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.len() == 2 => {
                GameAction::PassPriority
            }
            _ => break,
        };
        runner.act(action).expect("Deflecting Swat resolves");
    }
    let prompt = prompt.expect("Deflecting Swat offers new targets");
    let retargeted = runner.state().clone();
    assert_eq!(retargeted.stack.len(), 1, "{:?}", retargeted.waiting_for);
    let edit = stack_edits(&prompt, &retargeted)
        .into_iter()
        .find(|edit| edit.object == shock)
        .expect("the retarget is a stack-entry edit");
    let (old, new) = (
        edit.expected_old.ability().expect("Shock's ability"),
        edit.resulting.ability().expect("Shock's ability"),
    );
    assert_eq!(old.targets, new.targets, "the same object id is retargeted");
    assert_ne!(old.target_pins, new.target_pins, "only the pin changes");
    assert_edit_composes(&pre, &prompt, &retargeted, shock);

    drive_until(&mut runner, settled);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
}

/// CR 107.3i: Unbound Flourishing doubles an X Aura spell's X, which its targeting chain
/// (CR 303.4a) also carries, so the doubling is one stack-entry edit that replays and reloads;
/// the Aura then enters with the doubled X in counters (CR 614.1c).
#[test]
fn an_x_aura_spell_doubled_x_is_one_edit_that_replays_and_reloads() {
    use engine::game::game_object::AttachTarget;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::StackEntryKind;
    use engine::types::resolved_commands::ResolvedRulesJournal;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_vanilla(P0, 2, 2);
    scenario.add_real_card(P0, "Unbound Flourishing", Zone::Battlefield, db);
    let scream = scenario.add_real_card(P0, "Endless Scream", Zone::Hand, db);
    lands(&mut scenario, &[ManaColor::Black; 3]);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    drop(runner.cast(scream).x(2).commit());
    let prompt = runner.state().clone();
    let entry = prompt
        .stack
        .iter()
        .find(|entry| entry.id == scream)
        .expect("Endless Scream is on the stack");
    assert!(
        matches!(
            entry.kind,
            StackEntryKind::Spell {
                ability: Some(_),
                ..
            }
        ),
        "the Aura spell carries its targeting chain"
    );
    drive_until(&mut runner, |state| state.stack.len() == 1);
    let post = runner.state().clone();
    assert_eq!(post.objects[&scream].cost_x_paid, Some(4));
    assert_edit_composes(&pre, &prompt, &post, scream);

    let wire = serde_json::to_value(&post.resolved_rules_journal).unwrap();
    let mut reloaded = post.clone();
    reloaded.resolved_rules_journal =
        serde_json::from_value::<ResolvedRulesJournal>(wire).expect("the edit reloads");
    assert!(rendered_eq(&reapply(&prompt, &reloaded).stack, &post.stack));

    drive_until(&mut runner, settled);
    let state = runner.state();
    assert_eq!(
        state.objects[&scream].attached_to,
        Some(AttachTarget::Object(bear))
    );
    assert_eq!(
        state.objects[&scream]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("scream".to_string())),
        Some(&4)
    );
    assert_eq!(state.objects[&bear].power(Reader::Outside), Some(6));
}

/// CR 107.3i, CR 707.10c, CR 115.7 and CR 603.3d: each printed member's entry edit composes.
#[test]
fn stack_entry_edits_compose_in_entry_order() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::TargetRef;
    use engine::types::game_state::WaitingFor;
    use engine::types::zones::Zone;
    let db = card_db();

    // Niv-Mizzet, Parun: the damage trigger's target.
    let (pre, prompt, post) = niv_trigger_target();
    let trigger = post.stack.back().expect("Niv's trigger is on top").id;
    assert_edit_composes(&pre, &prompt, &post, trigger);

    // Unbound Flourishing doubles Walking Ballista's X, which a permanent spell's entry does not
    // carry: the unchanged entry records no edit.
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Unbound Flourishing", Zone::Battlefield, db);
    let ballista = scenario.add_real_card(P0, "Walking Ballista", Zone::Hand, db);
    lands(&mut scenario, &[ManaColor::Green; 4]);
    let mut runner = scenario.build();
    drop(runner.cast(ballista).x(2).commit());
    let prompt = runner.state().clone();
    drive_until(&mut runner, |state| state.stack.len() == 1);
    assert_eq!(runner.state().objects[&ballista].cost_x_paid, Some(4));
    assert!(stack_edits(&prompt, runner.state()).is_empty());

    // Twincast's copy of Shock takes a new target.
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    lands(
        &mut scenario,
        &[ManaColor::Red, ManaColor::Blue, ManaColor::Blue],
    );
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    let mut original = runner.cast(shock).target_player(P1).commit();
    let copied = original
        .cast(twincast)
        .target_object(shock)
        .commit()
        .resolve();
    let WaitingFor::CopyRetarget { copy_id, .. } = copied.final_waiting_for() else {
        panic!("Twincast offers new targets for the copy");
    };
    let copy_id = *copy_id;
    let prompt = original.state().clone();
    original
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("the copy takes a new target");
    drop(original);
    assert_edit_composes(&pre, &prompt, runner.state(), copy_id);

    // Deflecting Swat retargets Shock.
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let swat = scenario.add_real_card(P0, "Deflecting Swat", Zone::Hand, db);
    lands(&mut scenario, &[ManaColor::Red; 4]);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    drop(runner.cast(shock).target_player(P1).commit());
    drop(runner.cast(swat).target_object(shock).commit());
    let mut prompt = None;
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice { .. } => {
                prompt = Some(runner.state().clone());
                GameAction::RetargetSpell {
                    new_targets: vec![Some(TargetRef::Player(P0))],
                }
            }
            WaitingFor::Priority { .. } if runner.state().stack.len() == 2 => {
                GameAction::PassPriority
            }
            _ => break,
        };
        runner.act(action).expect("Deflecting Swat resolves");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "{:?}",
        runner.state().waiting_for
    );
    let prompt = prompt.expect("Deflecting Swat offers new targets");
    assert_edit_composes(&pre, &prompt, runner.state(), shock);
}

/// The ordinals of the `ObjectCounter` commands recorded on `object` from entry `from` on, with
/// their counter types.
fn counter_commands(
    state: &GameState,
    object: ObjectId,
    from: usize,
) -> Vec<(
    engine::types::resolved_commands::ResolvedCommandOrdinal,
    CounterType,
)> {
    state
        .resolved_rules_journal
        .entries_since(from)
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ObjectCounter(command))
                if command.object.object_id == object =>
            {
                Some((entry.ordinal, command.counter_type.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Unexpected Fangs cast at Grizzly Bears and resolved, beside a Spike Feeder with its two +1/+1
/// counters: the runner, the Bears and the Feeder.
fn fangs_resolved_on_bears() -> (GameRunner, ObjectId, ObjectId) {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;

    let db = crate::support::shared_card_db().expect("the checked-in fixture holds the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let fangs = scenario.add_real_card(P0, "Unexpected Fangs", Zone::Hand, db);
    let feeder = scenario.add_real_card(P0, "Spike Feeder", Zone::Battlefield, db);
    scenario.add_basic_land(P0, ManaColor::Black);
    scenario.add_basic_land(P0, ManaColor::Black);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&feeder)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 2);
    runner.cast(fangs).target_object(bears).resolve();
    (runner, bears, feeder)
}

/// CR 613.1 + CR 608.2c: Unexpected Fangs ("Put a +1/+1 counter and a lifelink counter on target
/// creature.") settles layers between its two counter deliveries, and the journal records that
/// settle point between their commands. Spike Feeder's "Remove a +1/+1 counter from this
/// creature: You gain 2 life." removes its counter with layers already settled, so no point is
/// recorded at that command.
#[test]
fn fangs_settles_between_its_two_counters() {
    use engine::types::ability::{AbilityKind, Effect};

    let (mut runner, bears, feeder) = fangs_resolved_on_bears();
    let counters = counter_commands(runner.state(), bears, 0);
    assert_eq!(counters.len(), 2, "{counters:?}");
    let (plus, lifelink) = (counters[0].0, counters[1].0);
    assert_eq!(counters[0].1, CounterType::Plus1Plus1);
    let settles = runner.state().resolved_rules_journal.settles().clone();
    assert_eq!(
        settles
            .iter()
            .filter(|point| plus < **point && **point <= lifelink)
            .count(),
        1,
        "{settles:?} between {plus:?} and {lifelink:?}"
    );

    let gain = runner.state().objects[&feeder]
        .abilities
        .iter()
        .position(|a| {
            a.kind == AbilityKind::Activated && matches!(*a.effect, Effect::GainLife { .. })
        })
        .expect("Spike Feeder's life gain");
    let life = runner.state().players[0].life;
    let activation = runner.state().resolved_rules_journal.entries().len();
    runner
        .act(GameAction::ActivateAbility {
            source_id: feeder,
            ability_index: gain,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the counter-removal ability activates");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, life + 2);
    let removal = counter_commands(runner.state(), feeder, activation);
    assert_eq!(removal.len(), 1, "{removal:?}");
    assert!(
        !runner
            .state()
            .resolved_rules_journal
            .settles()
            .contains(&removal[0].0),
        "no settle point at the removal's command"
    );
}

/// A checked restore of the resolved Unexpected Fangs board derives layers for the loaded state
/// without recording a settle point, so the restored journal keeps the saved one's.
#[test]
fn a_checked_restore_keeps_the_settle_points() {
    use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};

    let (runner, _, _) = fangs_resolved_on_bears();
    let saved = runner.state().resolved_rules_journal.clone();
    assert!(
        saved
            .settles()
            .last()
            .is_some_and(|last| last.0 < saved.next_command_ordinal().0),
        "reach: a point recorded at the restore would follow the saved ones, {:?}",
        saved.settles()
    );
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the board serializes");
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .expect("the save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("the save is admitted")
        .finalize_immediately()
        .expect("the save finalizes");
    assert_eq!(restored.resolved_rules_journal.settles(), saved.settles());
}

/// CR 700.4: Phyrexian Altar ("Sacrifice a creature: Add one mana of any color.") sacrifices
/// Gravecrawler ("This creature can't block. / You may cast this card from your graveyard as long
/// as you control a Zombie.") beside Zulaport Cutthroat ("Whenever this creature or another
/// creature you control dies, each opponent loses 1 life and you gain 1 life."), whose trigger
/// goes on the stack.
fn altar_board() -> GameState {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::{CastPaymentMode, ManaChoice};
    use engine::types::mana::ManaType;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let altar = scenario.add_real_card(P0, "Phyrexian Altar", Zone::Battlefield, db);
    let gravecrawler = scenario.add_real_card(P0, "Gravecrawler", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Zulaport Cutthroat", Zone::Battlefield, db);
    let mut runner = scenario.build();
    for action in [
        GameAction::ActivateAbility {
            source_id: altar,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
        GameAction::SelectCards {
            cards: vec![gravecrawler],
        },
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Black),
            count: 1,
        },
    ] {
        runner.act(action).expect("the Altar activates");
    }
    runner.state().clone()
}

/// CR 202.1 + CR 707.2: a trigger source's latched mana cost is part of the position, so two
/// states differing only in it differ, and a replayed edit recorded against the other is refused.
#[test]
fn a_trigger_sources_mana_cost_is_compared() {
    use engine::analysis::repetition_delta::repetition_states_equal;
    use engine::types::mana::ManaCostShard;
    use engine::types::resolved_commands::{
        ResolvedStackEntryEditCommand, ResolvedStackEntryEditReplayInvariantError as E,
    };
    let state = altar_board();
    let position = state.stack.len() - 1;
    let entry = state.stack[position].clone();
    let cost = |generic| ManaCost::Cost {
        shards: vec![ManaCostShard::Black],
        generic,
    };
    assert_eq!(
        entry
            .ability()
            .and_then(|ability| ability.trigger_source.as_ref())
            .map(|context| &context.mana_cost),
        Some(&cost(1)),
        "Zulaport's trigger carries Zulaport's cost"
    );
    let mut recosted = entry.clone();
    recosted
        .ability_mut()
        .unwrap()
        .trigger_source
        .as_mut()
        .unwrap()
        .mana_cost = cost(0);
    assert_ne!(entry, recosted);
    let mut other = state.clone();
    other.stack.set(position, recosted.clone());
    assert_eq!(differing(&state, &other), ["stack"]);
    assert!(!repetition_states_equal(&state, &other));

    let edit =
        |expected_old: &engine::types::game_state::StackEntry| ResolvedStackEntryEditCommand {
            object: entry.id,
            entry_position: position,
            expected_old: Box::new(expected_old.clone()),
            resulting: Box::new(recosted.clone()),
            cause: state
                .resolved_rules_journal
                .entries()
                .back()
                .expect("the board's play is journaled")
                .node,
        };
    assert_eq!(
        engine::game::stack::apply_resolved_stack_entry_edit(&mut state.clone(), &edit(&entry)),
        Ok(())
    );
    assert_eq!(
        engine::game::stack::apply_resolved_stack_entry_edit(&mut state.clone(), &edit(&recosted)),
        Err(E::ExpectedOldMismatch(position))
    );
}

/// Two Niv frames equal but for the order a hashed map inside them was filled in are one
/// position to the window comparison and its namer.
#[test]
fn an_order_only_map_difference_is_no_difference() {
    use engine::analysis::repetition_delta::repetition_states_equal;
    use engine::game::combat::{CombatState, DamageAssignment, DamageTarget};
    let (_, prompt, _) = niv_trigger_target();
    let keys: Vec<ObjectId> = (100..116).map(ObjectId).collect();
    let assigned = |id: ObjectId| {
        (
            id,
            vec![DamageAssignment {
                target: DamageTarget::Object(id),
                amount: 1,
            }],
        )
    };
    let combat = |order: &mut dyn Iterator<Item = ObjectId>| CombatState {
        damage_assignments: order.map(assigned).collect(),
        ..CombatState::default()
    };
    let mut a = prompt.clone();
    a.combat = Some(combat(&mut keys.iter().copied()));
    let rendered = format!("{:?}", a.combat);
    let mut b = prompt.clone();
    b.combat = (0..64)
        .map(|_| Some(combat(&mut keys.iter().rev().copied())))
        .find(|combat| format!("{combat:?}") != rendered)
        .expect("a separately built map renders in a different order");
    assert_ne!(format!("{:?}", a.combat), format!("{:?}", b.combat));
    assert!(repetition_states_equal(&a, &b));
    assert_eq!(differing(&a, &b), Vec::<String>::new());
}

/// A copy of the journal that appends shares every entry it did not write.
#[test]
fn a_journal_copy_that_appends_shares_the_entries_it_did_not_write() {
    use engine::types::resolved_commands::ResolvedRulesJournal;
    use std::sync::Arc;
    let mut source = ResolvedRulesJournal::default();
    // More than one 64-entry chunk.
    for _ in 0..100 {
        source.begin_proposal().expect("the journal has room");
    }
    let mut copy = source.clone();
    copy.begin_proposal().expect("the journal has room");

    assert_eq!(copy.entries().len(), source.entries().len() + 1);
    let appended = copy.entries().back().expect("the copy appended");
    assert!(source
        .entries()
        .iter()
        .all(|entry| entry.ordinal != appended.ordinal));
    let unshared: Vec<usize> = source
        .entries()
        .iter()
        .zip(copy.entries())
        .enumerate()
        .filter(|(_, (a, b))| !Arc::ptr_eq(a, b))
        .map(|(position, _)| position)
        .collect();
    assert_eq!(unshared, Vec::<usize>::new());
}

fn is_coin_flip_set_begun(edit: &ResolvedLedgerEdit) -> bool {
    matches!(
        edit,
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::SetBegun { .. },
        }
    )
}

fn is_coin_flip_result(edit: &ResolvedLedgerEdit) -> bool {
    matches!(
        edit,
        ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::Result { .. },
        }
    )
}

/// Crazed Firecat resolved with its first flip lost, and two Divinations in hand; the states
/// before the cast and after it settles.
fn firecat_lost_flip() -> (GameRunner, GameState, GameState, ObjectId, [ObjectId; 2]) {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::GameRng;
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let firecat = scenario.add_real_card(P0, "Crazed Firecat", Zone::Hand, db);
    let divinations = [(); 2].map(|()| scenario.add_real_card(P0, "Divination", Zone::Hand, db));
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C", "Card D", "Card E"]);
    lands(&mut scenario, &[ManaColor::Red; 7]);
    lands(&mut scenario, &[ManaColor::Blue; 9]);
    let mut runner = scenario.build();
    // Seed 1's first flip is a loss, so the Firecat flips once.
    runner.state_mut().rng = GameRng::seed_from_u64(1);
    let pre = runner.state().clone();
    drop(runner.cast(firecat).commit());
    drive_until(&mut runner, settled);
    let post = runner.state().clone();
    (runner, pre, post, firecat, divinations)
}

/// CR 705.2 + CR 705.3: a flip records the flipper's first set and its result as ledger edits.
#[test]
fn coin_flip_edits_replay_once() {
    use engine::types::ability::CoinFlipResult;
    use engine::types::game_state::ResolutionCoinFlip;
    let (_, pre, post, firecat, _) = firecat_lost_flip();
    let lost = Some(ResolutionCoinFlip {
        flipper: P0,
        result: CoinFlipResult::Lost,
    });
    assert_eq!(
        post.resolution_coin_flip, lost,
        "reach: the one flip was lost"
    );
    assert!(post.objects[&firecat].counters(Reader::Outside).is_empty());
    assert!(post.players_who_flipped_coins_this_turn.contains(&P0));

    let refused = assert_ledger_edit_replays_once(
        &pre,
        &post,
        is_coin_flip_set_begun,
        "players_who_flipped_coins_this_turn",
    );
    assert_eq!(
        refused,
        ResolvedLedgerEditReplayInvariantError::CoinFlipperAlreadyRecorded(P0)
    );
    let refused =
        assert_ledger_edit_replays_once(&pre, &post, is_coin_flip_result, "resolution_coin_flip");
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::ResolutionCoinFlipMismatch { .. }
    ));
    let results: Vec<_> = ledger_edits(&pre, &post, is_coin_flip_result)
        .into_iter()
        .map(|command| command.edit)
        .collect();
    assert_eq!(
        results,
        [ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::Result {
                expected_old: None,
                resulting: lost,
            },
        }]
    );
}

/// CR 705.2 + CR 608.2c: a resolution's start clears the flip result through the journal, and
/// a resolution with nothing to clear records nothing.
#[test]
fn a_resolution_start_clears_the_coin_flip_result_through_the_journal() {
    use engine::types::zones::Zone;
    let (mut runner, _, post, _, divinations) = firecat_lost_flip();
    let lost = post.resolution_coin_flip;
    assert!(lost.is_some(), "reach: the Firecat's flip is recorded");

    drop(runner.cast(divinations[0]).commit());
    drive_until(&mut runner, settled);
    let post2 = runner.state().clone();
    drop(runner.cast(divinations[1]).commit());
    drive_until(&mut runner, settled);
    let post3 = runner.state().clone();
    assert!(divinations
        .iter()
        .all(|id| post3.objects[id].zone == Zone::Graveyard));
    assert_eq!(post2.resolution_coin_flip, None);

    let coin_flip = |edit: &ResolvedLedgerEdit| matches!(edit, ResolvedLedgerEdit::CoinFlip { .. });
    let clears: Vec<_> = ledger_edits(&post, &post2, coin_flip)
        .into_iter()
        .map(|command| command.edit)
        .collect();
    assert_eq!(
        clears,
        [ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::Result {
                expected_old: lost,
                resulting: None,
            },
        }]
    );
    let refused =
        assert_ledger_edit_replays_once(&post, &post2, is_coin_flip_result, "resolution_coin_flip");
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::ResolutionCoinFlipMismatch { .. }
    ));
    assert!(ledger_edits(&post2, &post3, coin_flip).is_empty());
    assert!(!differing(&post2, &post3)
        .iter()
        .any(|f| f == "resolution_coin_flip"));
}

/// CR 705.2 + CR 614.1a: under Krark's Thumb ("If you would flip a coin, instead flip two coins
/// and ignore one."), the kept coin's result is journaled when the keep resumes the flip, and the
/// flipper's set, already begun, records nothing again.
#[test]
fn a_kept_coin_records_its_result_through_the_journal() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::ability::CoinFlipResult;
    use engine::types::game_state::{GameRng, ResolutionCoinFlip, WaitingFor};
    use engine::types::zones::Zone;
    let db = card_db();
    let mut scenario = GameScenario::new_n_player(2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Krark's Thumb", Zone::Battlefield, db);
    let firecat = scenario.add_real_card(P0, "Crazed Firecat", Zone::Hand, db);
    lands(&mut scenario, &[ManaColor::Red; 7]);
    let mut runner = scenario.build();
    runner.state_mut().rng = GameRng::seed_from_u64(1);
    drop(runner.cast(firecat).commit());
    drive_until(&mut runner, settled);
    let WaitingFor::CoinFlipKeepChoice { sets, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "reach: the doubled flip asks which coin to keep, got {:?}",
            runner.state().waiting_for
        );
    };
    let lost = only_coin_set(&sets)
        .iter()
        .position(|won| !won)
        .expect("reach: one of the two coins is lost");
    let pre_keep = runner.state().clone();
    assert!(pre_keep.players_who_flipped_coins_this_turn.contains(&P0));
    runner
        .act(GameAction::SelectCoinFlips {
            keep_indices: vec![lost],
        })
        .expect("the lost coin is kept");
    drive_until(&mut runner, settled);
    let post = runner.state().clone();
    let kept = Some(ResolutionCoinFlip {
        flipper: P0,
        result: CoinFlipResult::Lost,
    });
    assert_eq!(
        post.resolution_coin_flip, kept,
        "reach: the kept loss ends the run"
    );
    assert!(post.objects[&firecat].counters(Reader::Outside).is_empty());

    let edits: Vec<_> = ledger_edits(&pre_keep, &post, |edit| {
        matches!(edit, ResolvedLedgerEdit::CoinFlip { .. })
    })
    .into_iter()
    .map(|command| command.edit)
    .collect();
    assert_eq!(
        edits,
        [ResolvedLedgerEdit::CoinFlip {
            edit: ResolvedCoinFlipLedgerEdit::Result {
                expected_old: None,
                resulting: kept,
            },
        }]
    );
    let refused = assert_ledger_edit_replays_once(
        &pre_keep,
        &post,
        is_coin_flip_result,
        "resolution_coin_flip",
    );
    assert!(matches!(
        refused,
        ResolvedLedgerEditReplayInvariantError::ResolutionCoinFlipMismatch { .. }
    ));
}

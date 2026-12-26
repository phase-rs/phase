//! CR733 P2 coverage for the two modifier-installation families.
//!
//! Both families install a modifier that outlives the effect that created it,
//! and both wrote their mutation raw before this change, so a retained-prefix
//! replay had no record that the modifier was ever created.
//!
//! They are deliberately TWO command variants rather than one parameterized
//! variant, because the parameterization axis would straddle two CR sections the
//! engine resolves through entirely separate machinery:
//!
//! - A delayed triggered ability is CR 603.7. It never touches the CR 613 layer
//!   system; it waits in `delayed_triggers` until its condition occurs, then goes
//!   on the stack as an ordinary triggered ability (CR 603.7b). It draws NO
//!   allocator value.
//! - A transient continuous effect is CR 611.2a. It never uses the stack; it
//!   applies continuously through the CR 613 layers until its duration ends. It
//!   draws TWO allocator values — an effect id, and a CR 613.7b timestamp that
//!   orders it within its layer.
//!
//! Their `expected_*`/`resulting_*` shapes therefore differ in kind, not in a
//! leaf value: one command has an allocator receipt to verify and the other has
//! nothing to verify. Collapsing them would put two unrelated invariants behind
//! one validator arm and one applier, which is the "categorical boundary"
//! failure CLAUDE.md warns about, not the sibling-cluster smell it warns about.
//!
//! Both tests drive the REAL pipeline: a verbatim-Oracle spell cast from hand and
//! resolved off the stack, never a direct call to the authority.

use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0};
use engine::types::ability::DelayedTriggerCondition;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::resolved_commands::ResolvedContinuousEffectEdit;
use engine::types::resolved_commands::{
    ResolvedContinuousEffectReplayInvariantError, ResolvedDelayedTriggerReplayInvariantError,
    ResolvedRulesCommand,
};

/// Verbatim Scryfall Oracle text. A paraphrase could take a different parser
/// branch and pass while the real card stays unjournaled.
const DISTORTION_STRIKE_ORACLE: &str = "Target creature gets +1/+0 until end of turn and can't be blocked this turn.\nRebound (If you cast this spell from your hand, exile it as it resolves. At the beginning of your next upkeep, you may cast this card from exile without paying its mana cost.)";

/// Verbatim Scryfall Oracle text.
const GIANT_GROWTH_ORACLE: &str = "Target creature gets +3/+3 until end of turn.";

/// CR 603.7 + CR 702.88a: a Rebound spell cast from hand arms a delayed
/// triggered ability that fires at its controller's next upkeep. The install
/// goes through `triggers::install_delayed_trigger`, the single authority, so it
/// lands in the journal as an exact resolved command.
#[test]
fn rebound_journals_an_exact_resolved_delayed_trigger_install() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creature = scenario.add_vanilla(P0, 2, 2);
    // The MTGJSON keyword hint is what lets the keyword-only "Rebound (...)"
    // line be recognized as `Keyword::Rebound` rather than prose.
    let spell = scenario
        .add_spell_to_hand(P0, "Distortion Strike", true)
        .from_oracle_text_with_keywords(&["Rebound"], DISTORTION_STRIKE_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();

    // Captured before the cast so the recorded command replays against the exact
    // predecessor state it was resolved from.
    let pre_state = runner.state().clone();
    let journal_start = pre_state.resolved_rules_journal.entries().len();
    assert!(
        pre_state.delayed_triggers.is_empty(),
        "the fixture must start with no delayed triggers, or the recorded install \
         position would not be the one this cast produced"
    );

    let outcome = runner.cast(spell).target_object(creature).resolve();
    let state = outcome.state();

    // REACH GUARD. Without this the journal assertion below could pass vacuously
    // on a cast whose Rebound never armed (e.g. a parser branch that dropped the
    // keyword, or a cast the engine treated as not-from-hand).
    assert_eq!(
        state.delayed_triggers.len(),
        1,
        "CR 702.88a: resolving Distortion Strike from hand must arm exactly one \
         delayed triggered ability"
    );
    assert!(
        matches!(
            state.delayed_triggers[0].condition,
            DelayedTriggerCondition::AtNextPhaseForPlayer {
                phase: Phase::Upkeep,
                player: P0,
                ..
            }
        ),
        "CR 702.88a: the armed trigger fires at its controller's next upkeep, found {:?}",
        state.delayed_triggers[0].condition
    );

    // DISCRIMINATING ASSERTION: a raw `delayed_triggers.push` records nothing here.
    let installs: Vec<_> = state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(journal_start)
        .filter_map(|entry| entry.command.clone())
        .filter_map(|command| match command {
            ResolvedRulesCommand::DelayedTriggerInstall(command) => Some(*command),
            _ => None,
        })
        .collect();
    assert_eq!(
        installs.len(),
        1,
        "the delayed-trigger authority must journal exactly one resolved install"
    );

    let install = &installs[0];
    assert_eq!(
        install.trigger, state.delayed_triggers[0],
        "the journaled trigger is the trigger that was actually installed, with its \
         CR 603.7c bound ability intact"
    );
    assert_eq!(
        install.expected_installed_count, 0,
        "the recorded precondition is the install position observed at resolve time"
    );

    // REPLAY EXACTNESS: installing the recorded command into the captured
    // predecessor reproduces the same trigger, with no re-derivation of its
    // condition, controller, source, or bound targets.
    let mut replay = pre_state;
    engine::game::triggers::apply_resolved_delayed_trigger(&mut replay, install)
        .expect("the recorded install must replay against its captured predecessor");
    assert_eq!(
        replay.delayed_triggers, state.delayed_triggers,
        "replay installs the exact recorded delayed trigger"
    );

    // FAIL-CLOSED: the same command against a state that already has the trigger
    // is a diverged replay, and the applier must refuse rather than install a
    // duplicate CR 603.7 ability.
    assert_eq!(
        engine::game::triggers::apply_resolved_delayed_trigger(&mut replay, install),
        Err(
            ResolvedDelayedTriggerReplayInvariantError::InstalledCountPreconditionMismatch {
                expected: 0,
                found: 1,
            }
        ),
        "the applier must reject an install whose recorded position no longer matches \
         live state"
    );
    assert_eq!(
        replay.delayed_triggers.len(),
        1,
        "a rejected install must leave the collection untouched"
    );

    // A one-shot leaves the live queue once it fires, but its installation is
    // still a durable journal root. Replaying it after consumption must not
    // reuse its token/instance merely because the live queue is empty.
    let mut consumed = state.clone();
    consumed.delayed_triggers.clear();
    assert_eq!(
        engine::game::triggers::apply_resolved_delayed_trigger(&mut consumed, install),
        Err(
            ResolvedDelayedTriggerReplayInvariantError::DuplicateProvenanceToken {
                token: install.token,
            }
        ),
        "a consumed delayed trigger must retain its journaled install identity"
    );
    assert!(
        consumed.delayed_triggers.is_empty(),
        "a duplicate historical replay must not reinstall a consumed one-shot"
    );
}

/// CR 611.2a + CR 613.7b: a "gets +3/+3 until end of turn" spell creates a
/// transient continuous effect that draws an effect id and a layer timestamp.
/// `GameState::add_transient_continuous_effect` is the single authority, and it
/// journals both allocator draws so replay installs them instead of re-drawing.
#[test]
fn pump_spell_journals_an_exact_resolved_continuous_effect_install() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let creature = scenario.add_vanilla(P0, 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();

    let pre_state = runner.state().clone();
    let journal_start = pre_state.resolved_rules_journal.entries().len();
    assert!(
        pre_state.transient_continuous_effects.is_empty(),
        "the fixture must start with no continuous effects, or the recorded install \
         position would not be the one this cast produced"
    );

    let outcome = runner.cast(spell).target_object(creature).resolve();
    let state = outcome.state();

    // REACH GUARD. A pump that never resolved, or one the parser routed to a
    // different effect, would leave the creature at 2/2 and make the journal
    // assertion below vacuous.
    assert_eq!(
        (
            state.objects[&creature].power(Reader::Outside),
            state.objects[&creature].toughness(Reader::Outside)
        ),
        (Some(5), Some(5)),
        "CR 613.1: the resolved +3/+3 must apply to the 2/2 through the layer system"
    );
    assert_eq!(
        state.transient_continuous_effects.len(),
        1,
        "CR 611.2a: the resolved pump must install exactly one continuous effect"
    );

    // DISCRIMINATING ASSERTION: a raw `push_back` records nothing here.
    let installs: Vec<_> = state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(journal_start)
        .filter_map(|entry| entry.command.clone())
        .filter_map(|command| match command {
            ResolvedRulesCommand::ContinuousEffect(command) => match *command {
                ResolvedContinuousEffectEdit::Install(install) => Some(install),
                ResolvedContinuousEffectEdit::Retire(_)
                | ResolvedContinuousEffectEdit::Rewrite(_)
                | ResolvedContinuousEffectEdit::Restriction(_)
                | ResolvedContinuousEffectEdit::Shield(_)
                | ResolvedContinuousEffectEdit::SingleUsePlay(_) => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        installs.len(),
        1,
        "the continuous-effect authority must journal exactly one resolved install"
    );

    let install = &installs[0];
    let live = &state.transient_continuous_effects[0];
    assert_eq!(
        &install.effect, live,
        "the journaled effect is the effect that was actually installed, with its \
         CR 611.2c affected set fixed"
    );
    assert_eq!(
        install.expected_installed_count, 0,
        "the recorded precondition is the install position observed at resolve time"
    );
    // CR 613.7b: the recorded timestamp is the one the effect actually received.
    // These two assertions are what make replay reproducible rather than
    // merely plausible.
    assert!(
        install.effect.timestamp < install.resulting_next_timestamp,
        "the recorded timestamp must lie below the high-water its draw left behind"
    );
    assert!(
        install.effect.id < install.resulting_next_continuous_effect_id,
        "the recorded effect id must lie below the high-water its draw left behind"
    );

    // REPLAY EXACTNESS: the effect, its id, and its layer timestamp are installed
    // verbatim, and both allocators are advanced past them so a later live draw
    // cannot hand the same values out again.
    let mut replay = pre_state;
    replay
        .apply_resolved_continuous_effect(install)
        .expect("the recorded install must replay against its captured predecessor");
    assert_eq!(
        replay.transient_continuous_effects, state.transient_continuous_effects,
        "replay installs the exact recorded continuous effect, id and timestamp included"
    );
    assert!(
        replay.next_continuous_effect_id >= install.resulting_next_continuous_effect_id,
        "replay must advance the effect-id allocator past the installed id"
    );
    assert!(
        replay.next_timestamp >= install.resulting_next_timestamp,
        "CR 613.7b: replay must advance the timestamp allocator past the installed timestamp"
    );

    // FAIL-CLOSED on the install position.
    assert_eq!(
        replay.apply_resolved_continuous_effect(install),
        Err(
            ResolvedContinuousEffectReplayInvariantError::InstalledCountPreconditionMismatch {
                expected: 0,
                found: 1,
            }
        ),
        "the applier must reject an install whose recorded position no longer matches \
         live state"
    );

    // FAIL-CLOSED on id uniqueness: a command whose position precondition DOES
    // match but whose id is already live must still be refused, because effects
    // are addressed by id and two live effects sharing one are indistinguishable
    // to every later lookup.
    let mut collides = install.clone();
    collides.expected_installed_count = 1;
    assert_eq!(
        replay.apply_resolved_continuous_effect(&collides),
        Err(ResolvedContinuousEffectReplayInvariantError::DuplicateEffectId(install.effect.id)),
        "the applier must reject an install that would duplicate a live effect id"
    );
    assert_eq!(
        replay.transient_continuous_effects.len(),
        1,
        "a rejected install must leave the collection untouched"
    );
}

fn retirement_fixture() -> (
    engine::types::game_state::GameState,
    Vec<engine::types::game_state::TransientContinuousEffect>,
) {
    use engine::types::ability::{
        ContinuousModification, Duration, ObjectScope, StaticCondition, TargetFilter,
    };
    use engine::types::game_state::TransientContinuousEffectBindings;
    use engine::types::identifiers::ObjectIncarnationRef;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_vanilla(P0, 2, 2);
    let recipient = scenario.add_vanilla(P0, 2, 2);
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&source).unwrap().tapped = true;
    let source_ref = ObjectIncarnationRef::from_object(&runner.state().objects[&source]);
    let recipient_ref = ObjectIncarnationRef::from_object(&runner.state().objects[&recipient]);
    for _ in 0..3 {
        runner
            .state_mut()
            .add_transient_continuous_effect_with_bindings(
                source,
                P0,
                Duration::ForAsLongAs {
                    condition: StaticCondition::IsTapped {
                        scope: ObjectScope::Recipient,
                    },
                },
                TargetFilter::SpecificObject { id: recipient },
                vec![ContinuousModification::AddPower { value: 1 }],
                None,
                TransientContinuousEffectBindings {
                    affected_recipient: Some(recipient_ref),
                    duration_subject: Some(source_ref),
                    granting_object: None,
                    fixed_affected_set: None,
                },
            );
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&recipient].power(Reader::Outside),
        Some(5)
    );
    assert_eq!(runner.state().transient_continuous_effects.len(), 3);
    let state = runner.state().clone();
    let effects = state.transient_continuous_effects.iter().cloned().collect();
    (state, effects)
}

fn assert_exact_retirement_rejection(
    state: engine::types::game_state::GameState,
    effects: Vec<engine::types::game_state::TransientContinuousEffect>,
    expected: engine::types::resolved_commands::ResolvedContinuousEffectRetirementInvariantError,
) {
    use engine::types::resolved_commands::{
        ResolvedContinuousEffectEditReplayInvariantError, ResolvedContinuousEffectRetirementCommand,
    };
    let mut after = state.clone();
    let cause = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| entry.command.as_ref().map(|_| entry.node))
        .unwrap();
    let edit = ResolvedContinuousEffectEdit::Retire(ResolvedContinuousEffectRetirementCommand {
        effects,
        cause,
    });
    assert_eq!(
        after.apply_resolved_continuous_effect_edit(&edit),
        Err(ResolvedContinuousEffectEditReplayInvariantError::Retire(
            expected
        ))
    );
    assert_eq!(
        serde_json::to_value(&after).unwrap(),
        serde_json::to_value(&state).unwrap()
    );
    assert_eq!(after.layers_dirty, state.layers_dirty);
    assert_eq!(after.resolved_rules_journal, state.resolved_rules_journal);
    assert_eq!(
        (
            after.next_timestamp,
            after.next_continuous_effect_id,
            after.next_end_effect_group_id
        ),
        (
            state.next_timestamp,
            state.next_continuous_effect_id,
            state.next_end_effect_group_id
        )
    );
}

#[test]
fn exact_retirement_validates_the_whole_batch_before_any_mutation() {
    use engine::game::scenario::P1;
    use engine::types::ability::{ContinuousModification, Duration};
    use engine::types::game_state::LayersDirty;
    use engine::types::resolved_commands::{
        ResolvedContinuousEffectRetirementCommand,
        ResolvedContinuousEffectRetirementInvariantError as Error,
    };
    let (state, effects) = retirement_fixture();
    let cause = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| entry.command.as_ref().map(|_| entry.node))
        .unwrap();
    let command = ResolvedContinuousEffectRetirementCommand {
        effects: vec![effects[2].clone(), effects[0].clone()],
        cause,
    };
    let mut success = state.clone();
    let journal = success.resolved_rules_journal.clone();
    let allocators = (
        success.next_timestamp,
        success.next_continuous_effect_id,
        success.next_end_effect_group_id,
    );
    success
        .apply_resolved_continuous_effect_edit(&ResolvedContinuousEffectEdit::Retire(
            command.clone(),
        ))
        .unwrap();
    assert_eq!(
        success
            .transient_continuous_effects
            .iter()
            .collect::<Vec<_>>(),
        vec![&effects[1]]
    );
    assert_eq!(success.layers_dirty, LayersDirty::Full);
    assert_eq!(success.resolved_rules_journal, journal);
    assert_eq!(
        allocators,
        (
            success.next_timestamp,
            success.next_continuous_effect_id,
            success.next_end_effect_group_id
        )
    );
    assert_exact_retirement_rejection(
        success,
        command.effects,
        Error::MissingEffect(effects[2].id),
    );
    assert_exact_retirement_rejection(state.clone(), vec![], Error::EmptyBatch);
    assert_exact_retirement_rejection(
        state.clone(),
        vec![effects[0].clone(), effects[0].clone()],
        Error::DuplicateOperandId(effects[0].id),
    );
    let mut missing = effects[2].clone();
    missing.id += 100;
    assert_exact_retirement_rejection(
        state.clone(),
        vec![effects[0].clone(), missing.clone()],
        Error::MissingEffect(missing.id),
    );
    let mut non_state = effects[1].clone();
    non_state.duration = Duration::Permanent;
    assert_exact_retirement_rejection(
        state.clone(),
        vec![non_state.clone(), non_state],
        Error::DuplicateOperandId(effects[1].id),
    );
    let mut ambiguous = state.clone();
    ambiguous
        .transient_continuous_effects
        .push_back(effects[1].clone());
    assert_exact_retirement_rejection(
        ambiguous,
        vec![effects[0].clone(), effects[1].clone()],
        Error::AmbiguousStoredId(effects[1].id),
    );
    let mut mismatches = Vec::new();
    let mut changed = effects[1].clone();
    changed.duration = Duration::ForAsLongAs {
        condition: engine::types::ability::StaticCondition::DevotionGE {
            colors: vec![],
            threshold: 0,
        },
    };
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.condition = Some(engine::types::ability::StaticCondition::DevotionGE {
        colors: vec![],
        threshold: 0,
    });
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.controller = P1;
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.timestamp += 1;
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.duration_subject = changed.affected_recipient;
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.duration_subject.as_mut().unwrap().incarnation += 1;
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.affected_recipient.as_mut().unwrap().incarnation += 1;
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.modifications = vec![ContinuousModification::AddPower { value: 9 }];
    mismatches.push(changed);
    let mut changed = effects[1].clone();
    changed.source_name.push_str(" altered");
    mismatches.push(changed);
    for changed in mismatches {
        assert_exact_retirement_rejection(
            state.clone(),
            vec![effects[0].clone(), changed],
            Error::EffectMismatch(effects[1].id),
        );
    }
    // CR 400.7: an ended old occurrence remains the exact removal operand;
    // it must not be rebound to the same storage id's new occurrence.
    let mut stale = state.clone();
    stale
        .objects
        .get_mut(&effects[0].duration_subject.unwrap().object_id)
        .unwrap()
        .bump_incarnation();
    assert!(stale
        .transient_continuous_effects
        .iter()
        .any(|e| e == &effects[0]));
    stale
        .apply_resolved_continuous_effect_edit(&ResolvedContinuousEffectEdit::Retire(
            ResolvedContinuousEffectRetirementCommand {
                effects: vec![effects[0].clone()],
                cause,
            },
        ))
        .unwrap();
    assert!(!stale
        .transient_continuous_effects
        .iter()
        .any(|e| e.id == effects[0].id));
    let mut replacement = state.clone();
    replacement.transient_continuous_effects[0]
        .duration_subject
        .as_mut()
        .unwrap()
        .incarnation += 1;
    assert_exact_retirement_rejection(
        replacement,
        vec![effects[0].clone()],
        Error::EffectMismatch(effects[0].id),
    );
}

#[test]
fn continuous_effect_edit_preserves_all_strict_install_checks() {
    use engine::types::game_state::EndEffectGroupId;
    use engine::types::game_state::EndEffectPermission;
    use engine::types::resolved_commands::ResolvedContinuousEffectEditReplayInvariantError;
    let (state, _) = retirement_fixture();
    let install = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match entry.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Install(c) => Some(c.clone()),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    let mut empty = state.clone();
    empty.transient_continuous_effects.clear();
    let mut invalid = Vec::new();
    let mut c = install.clone();
    c.expected_installed_count = 1;
    invalid.push((
        c,
        ResolvedContinuousEffectReplayInvariantError::InstalledCountPreconditionMismatch {
            expected: 1,
            found: 0,
        },
    ));
    let mut c = install.clone();
    c.resulting_next_continuous_effect_id = c.effect.id;
    invalid.push((
        c,
        ResolvedContinuousEffectReplayInvariantError::IdAboveHighWater {
            id: install.effect.id,
            high_water: install.effect.id,
        },
    ));
    let mut c = install.clone();
    c.resulting_next_timestamp = c.effect.timestamp;
    invalid.push((
        c,
        ResolvedContinuousEffectReplayInvariantError::TimestampAboveHighWater {
            timestamp: install.effect.timestamp,
            high_water: install.effect.timestamp,
        },
    ));
    let mut c = install.clone();
    c.effect.end_permission = Some(EndEffectPermission {
        group: EndEffectGroupId(4),
        cost: ManaCost::zero(),
    });
    c.resulting_next_end_effect_group_id = 4;
    invalid.push((
        c,
        ResolvedContinuousEffectReplayInvariantError::EndEffectGroupAboveHighWater {
            group: 4,
            high_water: 4,
        },
    ));
    for (command, expected) in invalid {
        for unified in [false, true] {
            let mut replay = empty.clone();
            if unified {
                assert_eq!(
                    replay.apply_resolved_continuous_effect_edit(
                        &ResolvedContinuousEffectEdit::Install(command.clone())
                    ),
                    Err(ResolvedContinuousEffectEditReplayInvariantError::Install(
                        expected.clone()
                    ))
                );
            } else {
                assert_eq!(
                    replay.apply_resolved_continuous_effect(&command),
                    Err(expected.clone())
                );
            }
            assert_eq!(
                serde_json::to_value(&replay).unwrap(),
                serde_json::to_value(&empty).unwrap()
            );
            assert_eq!(replay.layers_dirty, empty.layers_dirty);
        }
    }
    let mut duplicate = install.clone();
    duplicate.expected_installed_count = state.transient_continuous_effects.len();
    assert_eq!(
        state.clone().apply_resolved_continuous_effect_edit(
            &ResolvedContinuousEffectEdit::Install(duplicate)
        ),
        Err(ResolvedContinuousEffectEditReplayInvariantError::Install(
            ResolvedContinuousEffectReplayInvariantError::DuplicateEffectId(install.effect.id)
        ))
    );
}

#[test]
fn continuous_effect_wire_reads_strict_legacy_and_tagged_operations() {
    use engine::types::resolved_commands::{
        ResolvedContinuousEffectRetirementCommand, ResolvedRulesJournal,
    };
    let (mut state, effects) = retirement_fixture();
    let install = state
        .resolved_rules_journal
        .entries()
        .iter()
        .find_map(|entry| match entry.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Install(c) => Some(c.clone()),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    let retire = ResolvedContinuousEffectRetirementCommand {
        effects: vec![effects[0].clone()],
        cause: install.cause,
    };
    for edit in [
        ResolvedContinuousEffectEdit::Install(install.clone()),
        ResolvedContinuousEffectEdit::Retire(retire.clone()),
    ] {
        let value = serde_json::to_value(&edit).unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedContinuousEffectEdit>(value).unwrap(),
            edit
        );
    }
    let mut legacy = serde_json::to_value(&install).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("resulting_next_end_effect_group_id");
    let mut legacy_install = install.clone();
    legacy_install.resulting_next_end_effect_group_id = 0;
    assert_eq!(
        serde_json::from_value::<ResolvedContinuousEffectEdit>(legacy.clone()).unwrap(),
        ResolvedContinuousEffectEdit::Install(legacy_install.clone())
    );
    let old_outer = serde_json::json!({"ContinuousEffectInstall": legacy.clone()});
    assert_eq!(
        serde_json::from_value::<ResolvedRulesCommand>(old_outer).unwrap(),
        ResolvedRulesCommand::ContinuousEffect(Box::new(ResolvedContinuousEffectEdit::Install(
            legacy_install.clone()
        )))
    );
    let mut old_journal = serde_json::to_value(&state.resolved_rules_journal).unwrap();
    for entry in old_journal["entries"].as_array_mut().unwrap() {
        if let Some(install) = entry["command"]["ContinuousEffect"].get("Install").cloned() {
            entry["command"] = serde_json::json!({"ContinuousEffectInstall": install});
        }
    }
    assert_eq!(
        serde_json::from_value::<ResolvedRulesJournal>(old_journal).unwrap(),
        state.resolved_rules_journal
    );
    let mut mixed = legacy.clone();
    mixed["Retire"] = serde_json::to_value(&retire).unwrap();
    for invalid in [
        serde_json::json!({}),
        serde_json::json!({"Unknown": retire}),
        serde_json::json!({"Install": install, "Retire": retire}),
        mixed,
        serde_json::json!({"Retire": {"cause": install.cause}}),
    ] {
        assert!(serde_json::from_value::<ResolvedContinuousEffectEdit>(invalid).is_err());
    }
    let text = format!(
        "{{\"Retire\":{},\"Retire\":{}}}",
        serde_json::to_string(&retire).unwrap(),
        serde_json::to_string(&retire).unwrap()
    );
    assert!(serde_json::from_str::<ResolvedContinuousEffectEdit>(&text).is_err());
    state
        .resolved_rules_journal
        .record_continuous_effect_edit(ResolvedContinuousEffectEdit::Retire(retire.clone()))
        .unwrap();
    let valid = serde_json::to_value(&state.resolved_rules_journal).unwrap();
    assert_eq!(
        serde_json::from_value::<ResolvedRulesJournal>(valid.clone()).unwrap(),
        state.resolved_rules_journal
    );
    let index = valid["entries"].as_array().unwrap().len() - 1;
    let mut bad_cause = valid.clone();
    bad_cause["entries"][index]["command"]["ContinuousEffect"]["Retire"]["cause"] =
        serde_json::json!({"Proposal": 999999});
    let mut empty = valid.clone();
    empty["entries"][index]["command"]["ContinuousEffect"]["Retire"]["effects"] =
        serde_json::json!([]);
    let mut duplicate = valid.clone();
    duplicate["entries"][index]["command"]["ContinuousEffect"]["Retire"]["effects"] =
        serde_json::json!([effects[0], effects[0]]);
    let mut wrong_duration = valid.clone();
    wrong_duration["entries"][index]["command"]["ContinuousEffect"]["Retire"]["effects"][0]
        ["duration"] = serde_json::to_value(engine::types::ability::Duration::Permanent).unwrap();
    let mut invalid_install = valid.clone();
    let entry = invalid_install["entries"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|e| e["command"]["ContinuousEffect"].get("Install").is_some())
        .unwrap();
    entry["command"]["ContinuousEffect"]["Install"]["resulting_next_timestamp"] =
        serde_json::json!(0);
    for invalid in [bad_cause, empty, duplicate, invalid_install] {
        assert!(serde_json::from_value::<ResolvedRulesJournal>(invalid).is_err());
    }
    // CR 800.4a: an effect with no stated duration ends when the player it gives control
    // leaves the game, so its retirement is lawful.
    assert!(serde_json::from_value::<ResolvedRulesJournal>(wrong_duration).is_ok());
    type Holds = fn(&ResolvedContinuousEffectEdit) -> bool;
    let boards: [(engine::types::game_state::GameState, Holds); 4] = [
        (echoing_echo_board().0.state().clone(), |edit| {
            matches!(edit, ResolvedContinuousEffectEdit::Rewrite(_))
        }),
        (skullcrack_board().1.state().clone(), |edit| {
            matches!(edit, ResolvedContinuousEffectEdit::Restriction(_))
        }),
        (healing_salve_board().1.state().clone(), |edit| {
            matches!(edit, ResolvedContinuousEffectEdit::Shield(_))
        }),
        (unlucky_witness_board().1.state().clone(), |edit| {
            matches!(edit, ResolvedContinuousEffectEdit::SingleUsePlay(_))
        }),
    ];
    for (board, holds) in boards {
        assert!(continuous_effect_edits(&board, 0).iter().any(holds));
        let wire = serde_json::to_value(&board.resolved_rules_journal).unwrap();
        assert_eq!(
            serde_json::from_value::<ResolvedRulesJournal>(wire).unwrap(),
            board.resolved_rules_journal
        );
    }
}

#[test]
fn populated_retirement_persists_checked_but_never_enters_viewer_authority() {
    use engine::game::derived_views::{ClientGameState, ClientGameStateRef};
    use engine::game::scenario::P1;
    use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
    use engine::types::game_state::PersistedGameState;
    let (mut state, effects) = retirement_fixture();
    state
        .objects
        .get_mut(&effects[0].duration_subject.unwrap().object_id)
        .unwrap()
        .tapped = false;
    engine::game::layers::mark_layers_full(&mut state);
    engine::game::layers::flush_layers(&mut state);
    assert!(state.transient_continuous_effects.is_empty());
    let retirements: Vec<_> = state
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|e| match e.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => match edit.as_ref() {
                ResolvedContinuousEffectEdit::Retire(c) => Some(c),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(retirements.len(), 1);
    assert_eq!(retirements[0].effects, effects);
    for persisted in [
        PersistedGameState::Raw(Box::new(state.clone())),
        PersistedGameState::capture(state.clone()),
    ] {
        let bytes = serde_json::to_string(&persisted).unwrap();
        let decoded: PersistedGameState = serde_json::from_str(&bytes).unwrap();
        let restored = decoded
            .into_game_state()
            .expect("checked restore accepts complete retirement authority");
        assert_eq!(
            restored.resolved_rules_journal,
            state.resolved_rules_journal
        );
        assert_eq!(
            restored.transient_continuous_effects,
            state.transient_continuous_effects
        );
    }
    for viewer in [Some(P0), Some(P1), None] {
        let projected = match viewer {
            Some(player) => filter_state_for_viewer(&state, player),
            None => filter_state_for_unseated_viewer(&state),
        };
        assert!(projected.resolved_rules_journal.entries().is_empty());
        // Visibility filtering redacts the journal in a GameState. The client
        // wire wrapper adds the marker that rejects it as restore authority.
        let filtered = serde_json::to_value(&projected).unwrap();
        assert!(filtered.get("wire_projection").is_none());
        let wire = serde_json::to_value(ClientGameStateRef::wrap(&state, viewer)).unwrap();
        assert!(wire["state"].get("resolved_rules_journal").is_none());
        assert_eq!(wire["state"]["wire_projection"], serde_json::json!(true));
        let decoded: ClientGameState = serde_json::from_value(wire.clone())
            .expect("redacted client state remains decodable for display");
        assert!(decoded.state.resolved_rules_journal.entries().is_empty());
        assert_eq!(decoded.state.viewer_projection, viewer);
        assert!(serde_json::from_value::<PersistedGameState>(wire["state"].clone()).is_err());
    }
}

const SKULLCRACK_ORACLE: &str = "Players can't gain life this turn. Damage can't be prevented this turn. Skullcrack deals 3 damage to target player or planeswalker.";
const HEALING_SALVE_ORACLE: &str = "Choose one —\n• Target player gains 3 life.\n• Prevent the next 3 damage that would be dealt to any target this turn.";
const SHOCK_ORACLE: &str = "Shock deals 2 damage to any target.";
const UNSUMMON_ORACLE: &str = "Return target creature to its owner's hand.";
const AZOR_ORACLE: &str = "Flying\nWhen Azor enters, each opponent can't cast instant or sorcery spells during that player's next turn.\nWhenever Azor attacks, you may pay {X}{W}{U}{U}. If you do, you gain X life and draw X cards.";
const ECHOING_ECHO_ORACLE: &str = "Target creature and all creatures that share a name with that creature gain echo {3} until the end of your next turn. (At the beginning of the upkeep of each of those creature's controllers, if that creature came under its owner's control since the beginning of their last upkeep, they sacrifice it unless they pay its echo cost.)";

/// The continuous-effect-family edits the journal holds from entry `start` on.
fn continuous_effect_edits(
    state: &engine::types::game_state::GameState,
    start: usize,
) -> Vec<ResolvedContinuousEffectEdit> {
    state
        .resolved_rules_journal
        .entries()
        .iter()
        .skip(start)
        .filter_map(|entry| match entry.command.as_ref()? {
            ResolvedRulesCommand::ContinuousEffect(edit) => Some(edit.as_ref().clone()),
            _ => None,
        })
        .collect()
}

/// The effects each `Retire` the journal holds from entry `start` on names.
fn retired_since(
    state: &engine::types::game_state::GameState,
    start: usize,
) -> Vec<Vec<engine::types::game_state::TransientContinuousEffect>> {
    continuous_effect_edits(state, start)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Retire(command) => Some(command.effects),
            _ => None,
        })
        .collect()
}

/// `base` with the continuous-effect-family edits `live` recorded from entry `start` on applied.
fn replayed(
    base: &engine::types::game_state::GameState,
    live: &engine::types::game_state::GameState,
    start: usize,
) -> engine::types::game_state::GameState {
    let mut replay = base.clone();
    for edit in continuous_effect_edits(live, start) {
        replay
            .apply_resolved_continuous_effect_edit(&edit)
            .expect("a recorded edit replays on the state it was recorded from");
    }
    replay
}

fn journal_len(state: &engine::types::game_state::GameState) -> usize {
    state.resolved_rules_journal.entries().len()
}

fn fund(
    runner: &mut engine::game::scenario::GameRunner,
    player: engine::types::player::PlayerId,
    mana: engine::types::mana::ManaType,
    count: usize,
) {
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::ManaUnit;
    let pool = &mut runner.state_mut().players[player.0 as usize].mana_pool;
    for _ in 0..count {
        pool.add(ManaUnit::new(mana, ObjectId(0), false, vec![]));
    }
}

/// Three Forests in each player's library, so the turns a test passes through can draw.
fn stock_libraries(scenario: &mut GameScenario) {
    use engine::game::scenario::P1;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::zones::Zone;
    let db = crate::support::shared_card_db().expect("card db");
    for player in [P0, P1] {
        for _ in 0..3 {
            scenario.add_real_card(player, "Forest", Zone::Library, db);
        }
    }
}

/// CR 514.2: cleanup ends Giant Growth's "until end of turn" effect, and that end is journaled as
/// one `Retire` naming exactly the effect, so replaying the cleanup's edits ends it too.
#[test]
fn cleanup_journals_the_end_of_an_until_end_of_turn_effect() {
    use engine::game::turns::execute_cleanup;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let creature = scenario.add_vanilla(P0, 2, 2);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let mut quiet = runner.state().clone();
    runner.cast(spell).target_object(creature).resolve();
    let pumped = runner.state().clone();
    assert_eq!(
        pumped.transient_continuous_effects.len(),
        1,
        "reach: Giant Growth installed its effect"
    );
    let start = journal_len(&pumped);
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let live = runner.state();
    assert!(live.transient_continuous_effects.is_empty());
    assert_eq!(
        retired_since(live, start),
        vec![pumped
            .transient_continuous_effects
            .iter()
            .cloned()
            .collect::<Vec<_>>()]
    );
    assert_eq!(
        replayed(&pumped, live, start).transient_continuous_effects,
        live.transient_continuous_effects
    );
    let quiet_start = journal_len(&quiet);
    execute_cleanup(&mut quiet, &mut Vec::new());
    assert!(
        continuous_effect_edits(&quiet, quiet_start).is_empty(),
        "a cleanup that ends nothing records nothing"
    );
}

/// CR 611.2b + CR 400.7: Sower of Temptation's control effect lasts "for as long as this creature
/// remains on the battlefield"; when Sower leaves, the effect ends and its end is journaled.
#[test]
fn a_departing_host_journals_the_end_of_its_effect() {
    use engine::game::scenario::P1;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::ManaType;
    use engine::types::zones::Zone;
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sower = scenario.add_real_card(P0, "Sower of Temptation", Zone::Hand, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::Blue, 4);
    runner.cast(sower).target_object(bears).resolve();
    let stolen = runner.state().clone();
    assert_eq!(
        stolen.objects[&bears].controller, P0,
        "reach: Sower's effect gave P0 control"
    );
    let control: Vec<_> = stolen
        .transient_continuous_effects
        .iter()
        .filter(|effect| effect.source_id == sower)
        .cloned()
        .collect();
    assert_eq!(control.len(), 1);
    let start = journal_len(&stolen);
    runner.cast(shock).target_object(sower).resolve();
    let live = runner.state();
    assert_eq!(live.objects[&sower].zone, Zone::Graveyard);
    assert_eq!(live.objects[&bears].controller, P1);
    assert_eq!(retired_since(live, start), vec![control]);
    assert_eq!(
        replayed(&stolen, live, start).transient_continuous_effects,
        live.transient_continuous_effects
    );
}

/// CR 611.2a: Soul Sculptor's effect lasts "until a player casts a creature spell"; the cast ends
/// it, and the end is journaled.
#[test]
fn a_cast_journals_the_end_of_an_until_cast_effect() {
    use engine::game::scenario::P1;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::mana::ManaType;
    use engine::types::zones::Zone;
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario.add_real_card(P0, "Soul Sculptor", Zone::Battlefield, db);
    let target = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let creature_spell = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::White, 2);
    runner.activate(sculptor, 0).target_object(target).resolve();
    let sculpted = runner.state().clone();
    let effects: Vec<_> = sculpted
        .transient_continuous_effects
        .iter()
        .filter(|effect| effect.source_id == sculptor)
        .cloned()
        .collect();
    assert!(!effects.is_empty(), "reach: Soul Sculptor's effect began");
    let start = journal_len(&sculpted);
    fund(&mut runner, P0, ManaType::Green, 2);
    runner.cast(creature_spell).resolve();
    let live = runner.state();
    assert_eq!(live.objects[&creature_spell].zone, Zone::Battlefield);
    assert_eq!(retired_since(live, start), vec![effects]);
    assert_eq!(
        replayed(&sculpted, live, start).transient_continuous_effects,
        live.transient_continuous_effects
    );
}

/// Three players: P2's Turn Against ("Gain control of target creature until end of turn. Untap
/// that creature. It gains haste until end of turn.") has taken P1's Grizzly Bears, and P0 holds
/// Bitter Triumph. Returns the runner at P0's priority, the Bears and Bitter Triumph.
fn stolen_bears_board() -> (
    engine::game::scenario::GameRunner,
    engine::types::identifiers::ObjectId,
    engine::types::identifiers::ObjectId,
) {
    use engine::game::scenario::P1;
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::GameAction;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::mana::ManaType;
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;
    let p2 = PlayerId(2);
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new_n_player(3, 9751);
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let steal = scenario.add_real_card(p2, "Turn Against", Zone::Hand, db);
    crate::support::add_breach(&mut scenario);
    let triumph = scenario.add_real_card(P0, "Bitter Triumph", Zone::Graveyard, db);
    let mut runner = scenario.build();
    fund(&mut runner, p2, ManaType::Red, 5);
    fund(&mut runner, P0, ManaType::Black, 2);
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.act(GameAction::PassPriority).expect("P1 passes");
    let card_id = runner.state().objects[&steal].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: steal,
            card_id,
            targets: vec![bears],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P2 casts Turn Against");
    while !runner.state().stack.is_empty() {
        runner
            .act(GameAction::PassPriority)
            .expect("Turn Against resolves");
    }
    assert_eq!(
        runner.state().objects[&bears].controller,
        p2,
        "reach: Turn Against gave P2 control"
    );
    (runner, bears, triumph)
}

/// The control effect Turn Against installed: the one effect that changes the Bears' controller.
fn control_effect(
    state: &engine::types::game_state::GameState,
) -> Vec<engine::types::game_state::TransientContinuousEffect> {
    use engine::types::ability::ContinuousModification;
    state
        .transient_continuous_effects
        .iter()
        .filter(|effect| {
            effect.modifications.iter().any(|modification| {
                matches!(modification, ContinuousModification::ChangeController)
            })
        })
        .cloned()
        .collect()
}

/// CR 800.4a: when P2 concedes, the effect giving P2 control of the Bears ends, and the end is
/// journaled as one `Retire` naming it.
#[test]
fn a_concession_journals_the_end_of_the_leavers_control_effect() {
    use engine::game::scenario::P1;
    use engine::types::actions::GameAction;
    use engine::types::player::PlayerId;
    let (mut runner, bears, _) = stolen_bears_board();
    let stolen = runner.state().clone();
    let control = control_effect(&stolen);
    assert_eq!(control.len(), 1);
    let start = journal_len(&stolen);
    runner
        .act(GameAction::Concede {
            player_id: PlayerId(2),
        })
        .expect("P2 concedes");
    let live = runner.state();
    assert!(live.players[2].is_eliminated);
    assert_eq!(live.objects[&bears].controller, P1);
    assert_eq!(retired_since(live, start), vec![control]);
    assert_eq!(
        replayed(&stolen, live, start).transient_continuous_effects,
        live.transient_continuous_effects
    );
}

/// CR 733.1 + CR 104.3a + CR 800.4a: P2 concedes while P0's Bitter Triumph waits for exile, and P0
/// then cancels it. The cancel reverses the cast and its 3-life payment, but not the concession,
/// so the `Retire` the concession journaled survives it.
#[test]
fn a_concession_during_a_cancelled_cast_keeps_its_retirement() {
    use engine::game::scenario::P1;
    use engine::types::actions::GameAction;
    use engine::types::game_state::{CastPaymentMode, WaitingFor};
    use engine::types::player::PlayerId;
    use engine::types::zones::Zone;
    let (mut runner, bears, triumph) = stolen_bears_board();
    let control = control_effect(runner.state());
    assert_eq!(control.len(), 1);
    let card_id = runner.state().objects[&triumph].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: triumph,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("P0 casts Bitter Triumph");
    runner
        .act(GameAction::DecideOptionalCost { index: 1 })
        .expect("P0 pays 3 life");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ));
    assert_eq!(runner.life(P0), 20);
    runner.act(GameAction::PassPriority).unwrap();
    crate::support::assert_exile_payment(runner.state());
    assert_eq!(runner.life(P0), 17);
    runner
        .act(GameAction::Concede {
            player_id: PlayerId(2),
        })
        .expect("P2 concedes");
    assert!(runner.state().players[2].is_eliminated);
    assert!(control_effect(runner.state()).is_empty());
    runner.act(GameAction::CancelCast).expect("P0 cancels");
    let live = runner.state();
    assert_eq!(runner.life(P0), 20);
    assert_eq!(live.objects[&triumph].zone, Zone::Graveyard);
    assert!(matches!(
        live.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert!(live.players[2].is_eliminated);
    assert_eq!(live.objects[&bears].controller, P1);
    assert!(control_effect(live).is_empty());
    assert_eq!(retired_since(live, 0), vec![control]);
}

/// Skullcrack cast at P1 and resolved in P0's end step: the state before the cast, and the runner.
fn skullcrack_board() -> (
    engine::types::game_state::GameState,
    engine::game::scenario::GameRunner,
) {
    use engine::game::scenario::P1;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Skullcrack", true, SKULLCRACK_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let before = runner.state().clone();
    runner.cast(spell).target_player(P1).resolve();
    (before, runner)
}

/// CR 611.2a + CR 514.2: Skullcrack's "Damage can't be prevented this turn" is a restriction its
/// resolution appends and cleanup withdraws; both are journaled and replay to the live registry.
#[test]
fn a_restriction_is_journaled_when_it_begins_and_when_cleanup_ends_it() {
    use engine::game::scenario::P1;
    use engine::game::turns::execute_cleanup;
    use engine::types::ability::GameRestriction;
    use engine::types::resolved_commands::{ResolvedCausedEdit, ResolvedRowEdit};
    let (before, mut runner) = skullcrack_board();
    let cracked = runner.state().clone();
    assert_eq!(runner.life(P1), 17, "reach: Skullcrack resolved");
    let appended: Vec<_> = continuous_effect_edits(&cracked, journal_len(&before))
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Restriction(ResolvedCausedEdit { edit, .. }) => {
                Some(edit)
            }
            _ => None,
        })
        .collect();
    assert!(matches!(
        appended.as_slice(),
        [ResolvedRowEdit::Append {
            expected_len: 0,
            row: GameRestriction::DamagePreventionDisabled { .. }
        }]
    ));
    assert_eq!(
        replayed(&before, &cracked, journal_len(&before)).restrictions,
        cracked.restrictions
    );
    let start = journal_len(&cracked);
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let live = runner.state();
    assert!(live.restrictions.is_empty());
    let withdrawn: Vec<_> = continuous_effect_edits(live, start)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Restriction(ResolvedCausedEdit {
                edit: ResolvedRowEdit::Withdraw(withdrawal),
                ..
            }) => Some((withdrawal.positions, withdrawal.removed)),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, vec![(vec![0], cracked.restrictions.clone())]);
    assert_eq!(
        replayed(&cracked, live, start).restrictions,
        live.restrictions
    );
}

/// CR 611.2a + CR 514.2: Azor's "each opponent can't cast instant or sorcery spells during that
/// player's next turn" is rewritten to end that turn when the opponent's turn begins, and that
/// turn's cleanup withdraws it.
#[test]
fn a_next_turn_restriction_is_rewritten_at_that_turn_and_withdrawn_at_its_cleanup() {
    use engine::game::scenario::P1;
    use engine::game::turns::execute_cleanup;
    use engine::types::ability::{GameRestriction, RestrictionExpiry};
    use engine::types::resolved_commands::{ResolvedCausedEdit, ResolvedRowEdit};
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    stock_libraries(&mut scenario);
    let azor = scenario
        .add_creature_to_hand(P0, "Azor, the Lawbringer", 6, 6)
        .from_oracle_text_with_keywords(&["Flying"], AZOR_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(azor).resolve();
    let expiry = |restriction: &GameRestriction| match restriction {
        GameRestriction::ProhibitActivity { expiry, .. }
        | GameRestriction::DamagePreventionDisabled { expiry, .. }
        | GameRestriction::CantEnterBattlefieldFrom { expiry, .. } => expiry.clone(),
    };
    assert_eq!(
        runner
            .state()
            .restrictions
            .iter()
            .map(expiry)
            .collect::<Vec<_>>(),
        vec![RestrictionExpiry::UntilEndOfNextTurnOf { player: P1 }],
        "reach: Azor's restriction lasts through P1's next turn"
    );
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    let rewrites: Vec<_> = continuous_effect_edits(runner.state(), 0)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Restriction(ResolvedCausedEdit {
                edit: ResolvedRowEdit::Rewrite(rewrite),
                ..
            }) => Some((
                rewrite.index,
                expiry(&rewrite.expected_old),
                expiry(&rewrite.resulting),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        rewrites,
        vec![(
            0,
            RestrictionExpiry::UntilEndOfNextTurnOf { player: P1 },
            RestrictionExpiry::EndOfTurn
        )]
    );
    runner.advance_to_end_step();
    assert_eq!(
        (runner.state().active_player, runner.state().phase),
        (P1, Phase::End)
    );
    let start = journal_len(runner.state());
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let withdrawn: Vec<_> = continuous_effect_edits(runner.state(), start)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Restriction(ResolvedCausedEdit {
                edit: ResolvedRowEdit::Withdraw(withdrawal),
                ..
            }) => Some(withdrawal.positions),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, vec![vec![0]]);
    assert!(runner.state().restrictions.is_empty());
}

/// Healing Salve's shield on P0, then Shock at P0: the journal length before the Salve, and the
/// runner.
fn healing_salve_board() -> (usize, engine::game::scenario::GameRunner) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let salve = scenario
        .add_spell_to_hand_from_oracle(P0, "Healing Salve", true, HEALING_SALVE_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let start = journal_len(runner.state());
    runner.cast(salve).modes(&[1]).target_player(P0).resolve();
    runner.cast(shock).target_player(P0).resolve();
    (start, runner)
}

/// Healing Salve's prevention shield, journaled as it is added, as it is used up in place
/// (CR 615.7: two of its three prevented, one left), and as cleanup ends it (CR 514.2).
#[test]
fn a_prevention_shield_is_journaled_when_added_used_and_ended() {
    use engine::game::turns::execute_cleanup;
    use engine::types::ability::{PreventionAmount, ShieldKind};
    use engine::types::resolved_commands::{ResolvedCausedEdit, ResolvedRowEdit};
    let (start, mut runner) = healing_salve_board();
    assert_eq!(runner.life(P0), 20, "reach: the shield prevented Shock's 2");
    let shielded = runner.state().clone();
    let shield_edits = |state: &engine::types::game_state::GameState, start: usize| {
        continuous_effect_edits(state, start)
            .into_iter()
            .filter_map(|edit| match edit {
                ResolvedContinuousEffectEdit::Shield(ResolvedCausedEdit { edit, .. }) => Some(edit),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let edits = shield_edits(&shielded, start);
    let [ResolvedRowEdit::Append {
        expected_len: 0,
        row,
    }, ResolvedRowEdit::Rewrite(rewrite)] = edits.as_slice()
    else {
        panic!("one append, then one rewrite: {edits:?}");
    };
    assert_eq!(rewrite.index, 0);
    assert_eq!(&rewrite.expected_old, row);
    assert_eq!(
        rewrite.resulting.shield_kind,
        ShieldKind::Prevention {
            amount: PreventionAmount::Next(1)
        }
    );
    assert_eq!(
        shielded.pending_damage_replacements,
        vec![rewrite.resulting.clone()]
    );
    let cleanup_start = journal_len(&shielded);
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let ended = shield_edits(runner.state(), cleanup_start);
    assert!(matches!(
        ended.as_slice(),
        [ResolvedRowEdit::Withdraw(withdrawal)] if withdrawal.positions == vec![0]
    ));
    assert!(runner.state().pending_damage_replacements.is_empty());
}

/// Two Healing Salves leave two shields, and cleanup withdraws both rows in one edit.
#[test]
fn cleanup_withdraws_every_ended_shield_in_one_edit() {
    use engine::game::turns::execute_cleanup;
    use engine::types::resolved_commands::{ResolvedCausedEdit, ResolvedRowEdit};
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let salves: Vec<_> = (0..2)
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Healing Salve", true, HEALING_SALVE_ORACLE)
                .with_mana_cost(ManaCost::zero())
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    for salve in salves {
        runner.cast(salve).modes(&[1]).target_player(P0).resolve();
    }
    assert_eq!(runner.state().pending_damage_replacements.len(), 2);
    let start = journal_len(runner.state());
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let withdrawn: Vec<_> = continuous_effect_edits(runner.state(), start)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Shield(ResolvedCausedEdit {
                edit: ResolvedRowEdit::Withdraw(withdrawal),
                ..
            }) => Some(withdrawal.positions),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn, vec![vec![0, 1]]);
}

/// The repetition comparator names `pending_damage_replacements` when two states differ only by a
/// used-up shield, which the loop comparator does not see.
#[test]
fn the_repetition_comparator_sees_a_used_up_shield() {
    use engine::analysis::repetition_delta::repetition_state_diff;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    let salve = scenario
        .add_spell_to_hand_from_oracle(P0, "Healing Salve", true, HEALING_SALVE_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let without = runner.state().clone();
    runner.cast(salve).modes(&[1]).target_player(P0).resolve();
    let mut spent = runner.state().pending_damage_replacements[0].clone();
    spent.is_consumed = true;
    let mut with_spent = without.clone();
    with_spent.pending_damage_replacements.push(spent);
    assert!(repetition_state_diff(&without, &without).is_empty());
    assert!(repetition_state_diff(&without, &with_spent)
        .iter()
        .any(|field| field.field == "pending_damage_replacements"));
}

/// CR 400.7: Muldrotha's "once each turn" per permanent type belongs to that object, so its
/// leaving releases its used types, on replay of the zone change as live; another source's use
/// stays.
#[test]
fn a_departing_permission_source_releases_its_uses_on_replay() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::card_type::CoreType;
    use engine::types::identifiers::ObjectId;
    use engine::types::mana::ManaType;
    use engine::types::zones::Zone;
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let muldrotha = scenario.add_real_card(P0, "Muldrotha, the Gravetide", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::Green, 2);
    runner.cast(bears).resolve();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    let other = (ObjectId(9999), CoreType::Land);
    runner
        .state_mut()
        .graveyard_cast_permissions_used_per_type
        .insert(other);
    let used = runner.state().clone();
    assert!(
        used.graveyard_cast_permissions_used_per_type
            .contains(&(muldrotha, CoreType::Creature)),
        "reach: the cast used Muldrotha's creature slot"
    );
    runner.cast(unsummon).target_object(muldrotha).resolve();
    let live = runner.state();
    assert_eq!(live.objects[&muldrotha].zone, Zone::Hand);
    let slice = engine::analysis::repetition_delta::slice_between(&used, live).expect("one turn");
    let mut replay = used.clone();
    engine::game::period_batch::apply_slice(&mut replay, &slice).expect("the slice replays");
    for state in [live, &replay] {
        assert!(!state
            .graveyard_cast_permissions_used_per_type
            .iter()
            .any(|(source, _)| *source == muldrotha));
        assert!(state
            .graveyard_cast_permissions_used_per_type
            .contains(&other));
    }
}

/// Unlucky Witness Shocked, then P0 plays one of the two Forests it exiled: the journal length
/// before the Shock, the runner, and the played Forest.
fn unlucky_witness_board() -> (
    usize,
    engine::game::scenario::GameRunner,
    engine::types::identifiers::ObjectId,
) {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::actions::GameAction;
    use engine::types::zones::Zone;
    let db = crate::support::shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let witness = scenario.add_real_card(P0, "Unlucky Witness", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
    }
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, SHOCK_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    let start = journal_len(runner.state());
    runner.cast(shock).target_object(witness).resolve();
    let exiled: Vec<_> = runner
        .state()
        .exile
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].name == "Forest")
        .collect();
    assert_eq!(exiled.len(), 2, "reach: the Witness exiled two Forests");
    let card_id = runner.state().objects[&exiled[0]].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: exiled[0],
            card_id,
        })
        .expect("P0 plays an exiled Forest");
    (start, runner, exiled[0])
}

/// Unlucky Witness: "When this creature dies, exile the top two cards of your library. Until your
/// next end step, you may play one of those cards." Playing one uses the grant up, journaled as a
/// consume a second consume of the same group is refused by; once the grant has ended, cleanup
/// releases the group.
#[test]
fn a_single_use_play_is_journaled_when_used_and_when_released() {
    use engine::game::turns::execute_cleanup;
    use engine::types::resolved_commands::{
        ResolvedCausedEdit, ResolvedContinuousEffectEditReplayInvariantError, ResolvedKeyEdit,
    };
    use engine::types::zones::Zone;
    let (start, mut runner, played) = unlucky_witness_board();
    assert_eq!(runner.state().objects[&played].zone, Zone::Battlefield);
    let consumed: Vec<_> = continuous_effect_edits(runner.state(), start)
        .into_iter()
        .filter(|edit| {
            matches!(
                edit,
                ResolvedContinuousEffectEdit::SingleUsePlay(ResolvedCausedEdit {
                    edit: ResolvedKeyEdit::Consume(_),
                    ..
                })
            )
        })
        .collect();
    let [consume @ ResolvedContinuousEffectEdit::SingleUsePlay(ResolvedCausedEdit {
        edit: ResolvedKeyEdit::Consume(group),
        ..
    })] = consumed.as_slice()
    else {
        panic!("one consume: {consumed:?}");
    };
    assert_eq!(
        runner
            .state()
            .clone()
            .apply_resolved_continuous_effect_edit(consume),
        Err(ResolvedContinuousEffectEditReplayInvariantError::SingleUsePlayConsumed(*group))
    );
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    let cleanup_start = journal_len(runner.state());
    execute_cleanup(runner.state_mut(), &mut Vec::new());
    let released: Vec<_> = continuous_effect_edits(runner.state(), cleanup_start)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::SingleUsePlay(ResolvedCausedEdit {
                edit: ResolvedKeyEdit::Release(groups),
                ..
            }) => Some(groups),
            _ => None,
        })
        .collect();
    assert_eq!(released, vec![vec![*group]]);
    assert!(runner.state().exile_play_single_use_consumed.is_empty());
}

/// Echoing Echo cast on a P0 creature, then advanced to P0's next upkeep: the runner, and the
/// effects the Echo installed.
fn echoing_echo_board() -> (
    engine::game::scenario::GameRunner,
    Vec<engine::types::game_state::TransientContinuousEffect>,
) {
    use engine::types::ability::{Duration, PlayerScope};
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    stock_libraries(&mut scenario);
    let creature = scenario.add_vanilla(P0, 2, 2);
    let echo = scenario
        .add_spell_to_hand_from_oracle(P0, "Echoing Echo", false, ECHOING_ECHO_ORACLE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    runner.cast(echo).target_object(creature).resolve();
    let installed: Vec<_> = runner
        .state()
        .transient_continuous_effects
        .iter()
        .cloned()
        .collect();
    assert!(
        installed.iter().any(|effect| effect.duration
            == Duration::UntilEndOfNextTurnOf {
                player: PlayerScope::Controller
            }),
        "reach: the effect lasts through P0's next turn"
    );
    let turn = runner.state().turn_number;
    for phase in [Phase::Upkeep, Phase::Draw, Phase::Upkeep] {
        runner.advance_to_phase(phase);
    }
    assert_eq!(
        (
            runner.state().turn_number,
            runner.state().active_player,
            runner.state().phase
        ),
        (turn + 2, P0, Phase::Upkeep)
    );
    (runner, installed)
}

/// CR 611.2a + CR 613.7b: Echoing Echo's "until the end of your next turn" effect is rewritten
/// in place to end that turn when its controller's next turn begins, keeping its id and timestamp.
#[test]
fn an_until_end_of_next_turn_effect_is_rewritten_at_that_turn() {
    use engine::types::ability::Duration;
    use engine::types::resolved_commands::ResolvedCausedEdit;
    let (runner, installed) = echoing_echo_board();
    let rewrites: Vec<_> = continuous_effect_edits(runner.state(), 0)
        .into_iter()
        .filter_map(|edit| match edit {
            ResolvedContinuousEffectEdit::Rewrite(ResolvedCausedEdit { edit, .. }) => Some(edit),
            _ => None,
        })
        .collect();
    assert!(!rewrites.is_empty());
    for rewrite in &rewrites {
        assert!(installed.contains(&rewrite.expected_old));
        assert_eq!(rewrite.resulting.duration, Duration::UntilEndOfTurn);
        assert_eq!(
            (rewrite.resulting.id, rewrite.resulting.timestamp),
            (rewrite.expected_old.id, rewrite.expected_old.timestamp)
        );
        assert_eq!(
            runner.state().transient_continuous_effects[rewrite.index],
            rewrite.resulting
        );
    }
}

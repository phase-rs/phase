//! CR 702.43a + CR 614.1a + CR 616.1 + CR 616.2 + CR 603.5: keyword-origin provenance on counter placements — the building block behind Zabaz, the Glimmerwasp's modular-gated replacement.
//!
//! Every card is built from its verbatim Oracle text. The parser produces
//! Zabaz's second-line replacement; [`crate::support::assert_parsed_zabaz_line2`] asserts that
//! the parsed definition is the expected origin-gated one, so these rows run
//! against parser output with nothing attached by hand.

use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::AbilityTag;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::proposed_event::{CounterPlacement, ProposedEvent};
use engine::types::zones::Zone;
use engine::types::{PlayerId, TargetRef};

use crate::support::{
    arcbound_hybrid, assert_complete, assert_parsed_zabaz_line2, bolt, ornithopter, p1p1,
    pass_until_prompt, restore, save, zabaz, zabaz_applications, ARCBOUND_HYBRID, ARCBOUND_WORKER,
};

const BATTLEGROWTH: &str = "Put a +1/+1 counter on target creature.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";
const EXPERIMENT_ONE: &str = "Evolve (Whenever a creature you control enters, if that creature has greater power or toughness than this creature, put a +1/+1 counter on this creature.)\nRemove two +1/+1 counters from this creature: Regenerate it. (The next time this creature would be destroyed this turn, instead tap it, remove it from combat, and heal all damage on it.)";

fn hardened_scales(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(player, "Hardened Scales", HARDENED_SCALES)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id()
}

fn battlegrowth(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Battlegrowth", true, BATTLEGROWTH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .id()
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_life(player, 20);
        scenario.with_library_top(player, &["Plains"; 8]);
    }
    let mut pool = vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 6];
    pool.extend(vec![
        ManaUnit::new(
            ManaType::Green,
            ObjectId(0),
            false,
            vec![]
        );
        6
    ]);
    scenario.with_mana_pool(P0, pool);
    scenario
}

fn modular_trigger(state: &GameState, source: ObjectId) -> ObjectId {
    let triggers: Vec<ObjectId> = state
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .map(|entry| entry.id)
        .collect();
    assert_eq!(triggers.len(), 1, "exactly one Modular dies trigger");
    triggers[0]
}

/// CR 704.5g + CR 603.10a + CR 603.3d: Bolt the Hybrid; it dies with its
/// counters and its Modular trigger asks its controller for an artifact
/// creature target. Both `ornithopter` and `also_legal` must be offered; the
/// trigger targets `ornithopter`. Returns with the trigger on the stack and a
/// priority window open.
fn kill_hybrid_and_target(
    runner: &mut GameRunner,
    bolt: ObjectId,
    hybrid: ObjectId,
    ornithopter: ObjectId,
    also_legal: Option<ObjectId>,
) {
    let mut cast = runner.cast(bolt).target_object(hybrid).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Bolt");
    pass_until_prompt(runner);
    assert_eq!(runner.state().objects[&hybrid].zone, Zone::Graveyard);
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Modular dies trigger must ask for a target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let legal = &target_slots[0].legal_targets;
    assert!(legal.contains(&TargetRef::Object(ornithopter)));
    if let Some(other) = also_legal {
        assert!(
            legal.contains(&TargetRef::Object(other)),
            "a second legal artifact creature must be offered: {legal:?}"
        );
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(ornithopter)),
        })
        .expect("target Ornithopter");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "trigger on the stack, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 603.5: resolve the Modular trigger to its "you may" offer and accept.
/// Returns the events the acceptance emitted.
fn accept_modular(runner: &mut GameRunner) -> Vec<GameEvent> {
    pass_until_prompt(runner);
    let WaitingFor::OptionalEffectChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "Modular's \"you may\" must be offered, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the Modular transfer")
        .events
}

/// R-1 — CR 702.43a + CR 603.5 + CR 614.1a: a Modular 2 dies trigger that puts
/// its counters on a creature you control places 3 under Zabaz's origin-gated
/// replacement, while an instant's placement in the same game is unmodified.
#[test]
fn modular_trigger_placement_gets_one_more_under_zabaz() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let thopter = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let growth = battlegrowth(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    // (a) Non-modular placement: Battlegrowth's resolving instant has no
    // keyword origin, so Zabaz does not apply.
    let before = p1p1(runner.state(), thopter);
    runner.cast(growth).target_object(thopter).resolve();
    assert_complete(runner.state());
    let growth_delta = p1p1(runner.state(), thopter) - before;

    // (b) Modular placement.
    kill_hybrid_and_target(&mut runner, bolt, hybrid, thopter, Some(zabaz));
    let before = p1p1(runner.state(), thopter);
    accept_modular(&mut runner);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    let modular_delta = p1p1(runner.state(), thopter) - before;

    // Positive reach-guard first: Zabaz's replacement is live for the modular
    // placement; then the non-modular negative.
    assert_eq!(modular_delta, 3, "Modular 2 under Zabaz places 2 + 1");
    assert_eq!(
        growth_delta, 1,
        "Battlegrowth is not a modular triggered ability"
    );
    assert_eq!(p1p1(runner.state(), zabaz), 1, "Zabaz itself is untouched");
}

/// R-2 — CR 616.1 + CR 616.1f + CR 616.2 + CR 614.5: Hardened Scales and
/// Zabaz both apply to the modular placement, each exactly once, giving
/// 2 + 1 + 1. Two `Plus` modifiers commute, so the engine applies them without an
/// ordering prompt (`replacement_ordering_is_material`); the board is built in
/// both timestamp orders and the applied order is read from the emitted
/// `ReplacementApplied` events. The fixture where Hardened Scales applies
/// first proves the modified placement keeps its keyword origin: had the
/// applier dropped it, Zabaz would no longer apply and the delta would be 3.
#[test]
fn modular_placement_keeps_origin_through_hardened_scales() {
    let mut scales_applied_first = false;
    for scales_before_zabaz in [true, false] {
        let mut scenario = scenario();
        let (zabaz, scales) = if scales_before_zabaz {
            let scales = hardened_scales(&mut scenario, P0);
            (zabaz(&mut scenario, P0), scales)
        } else {
            let zabaz = zabaz(&mut scenario, P0);
            (zabaz, hardened_scales(&mut scenario, P0))
        };
        let thopter = ornithopter(&mut scenario, P0);
        let hybrid = arcbound_hybrid(&mut scenario, P0);
        let bolt = bolt(&mut scenario, P0);
        let mut runner = scenario.build();
        assert_parsed_zabaz_line2(runner.state(), zabaz);

        kill_hybrid_and_target(&mut runner, bolt, hybrid, thopter, Some(zabaz));
        let before = p1p1(runner.state(), thopter);
        let events = accept_modular(&mut runner);
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "commuting Plus modifiers need no ordering prompt: {:?}",
            runner.state().waiting_for
        );
        pass_until_prompt(&mut runner);
        assert_complete(runner.state());
        let applied: Vec<ObjectId> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::ReplacementApplied { source_id, .. }
                    if *source_id == zabaz || *source_id == scales =>
                {
                    Some(*source_id)
                }
                _ => None,
            })
            .collect();
        let delta = p1p1(runner.state(), thopter) - before;
        // CR 614.5: each replacement applies exactly once.
        assert_eq!(
            applied.len(),
            2,
            "both replacements applied once: {applied:?}"
        );
        assert!(applied.contains(&zabaz) && applied.contains(&scales));
        scales_applied_first |= applied[0] == scales;
        assert_eq!(delta, 4, "2 + 1 (Hardened Scales) + 1 (Zabaz)");
    }
    assert!(
        scales_applied_first,
        "some fixture must apply Hardened Scales before Zabaz to exercise origin preservation"
    );
}

fn doubling_season(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(player, "Doubling Season", DOUBLING_SEASON)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 4,
        })
        .id()
}

/// CR 616.1: the affected object's controller (P0) is asked to order exactly
/// `expected` applicable replacements, and the paused counter placement on
/// `recipient` carries the `origin` keyword tag. Returns the offered sources in
/// prompt order.
fn assert_parked_ordering_choice(
    state: &GameState,
    expected: &[ObjectId],
    recipient: ObjectId,
    origin: AbilityTag,
) -> Vec<ObjectId> {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &state.waiting_for
    else {
        panic!(
            "a CR 616.1 ordering prompt must be raised, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P0);
    let sources: Vec<ObjectId> = candidates.iter().map(|c| c.source_id).collect();
    assert_eq!(
        sources.len(),
        expected.len(),
        "exactly the expected candidates: {sources:?}"
    );
    assert!(
        expected.iter().all(|source| sources.contains(source)),
        "every expected candidate is offered: {sources:?}"
    );
    let pending = state
        .pending_replacement
        .as_ref()
        .expect("the ordering choice parks the placement");
    assert!(
        matches!(
            &pending.proposed,
            ProposedEvent::AddCounter {
                placement: CounterPlacement::Object {
                    object_id,
                    ability_tag: Some(tag),
                    ..
                },
                ..
            } if *object_id == recipient && *tag == origin
        ),
        "the parked placement keeps its {origin:?} origin: {:?}",
        pending.proposed
    );
    sources
}

/// R-2c — CR 616.1 + CR 616.1e + CR 616.1f + CR 614.16 + CR 702.43a: Doubling
/// Season and Zabaz do not commute on the modular placement, so P0 is asked to
/// order them. The choice pauses the placement in `pending_replacement`; after
/// the chosen effect applies, the remaining one is re-collected against the
/// *modified* event, which must still carry the modular origin for Zabaz to
/// apply. Choosing Doubling Season first gives 2 × 2 + 1 = 5; choosing Zabaz
/// first gives (2 + 1) × 2 = 6. Had the origin been dropped, Zabaz would never
/// be a candidate: no prompt, and a delta of 4. The game is saved and loaded at
/// the prompt, and the loaded placement must still carry the origin.
#[test]
fn modular_placement_keeps_origin_through_doubling_season_ordering_choice() {
    for (choose_doubling_season, expected_delta) in [(true, 5), (false, 6)] {
        let mut scenario = scenario();
        let zabaz = zabaz(&mut scenario, P0);
        let season = doubling_season(&mut scenario, P0);
        let thopter = ornithopter(&mut scenario, P0);
        let hybrid = arcbound_hybrid(&mut scenario, P0);
        let bolt = bolt(&mut scenario, P0);
        let mut runner = scenario.build();
        assert_parsed_zabaz_line2(runner.state(), zabaz);

        kill_hybrid_and_target(&mut runner, bolt, hybrid, thopter, Some(zabaz));
        let before = p1p1(runner.state(), thopter);
        accept_modular(&mut runner);
        assert_parked_ordering_choice(
            runner.state(),
            &[zabaz, season],
            thopter,
            AbilityTag::Modular,
        );

        // The paused ordering choice survives a save and load: the restored
        // prompt offers the same two effects, and the restored placement still
        // carries its modular origin, so Zabaz stays a candidate afterwards.
        let saved = save(&runner);
        runner = GameRunner::from_state(
            restore(&saved).expect("a save at the ordering prompt restores"),
        );
        let sources = assert_parked_ordering_choice(
            runner.state(),
            &[zabaz, season],
            thopter,
            AbilityTag::Modular,
        );

        let chosen = if choose_doubling_season {
            season
        } else {
            zabaz
        };
        let index = sources
            .iter()
            .position(|source| *source == chosen)
            .expect("chosen candidate offered");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the ordering prompt");
        // CR 616.1f: the remaining replacement is the only one still
        // applicable, so it applies without a second prompt.
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "one remaining replacement needs no prompt: {:?}",
            runner.state().waiting_for
        );
        pass_until_prompt(&mut runner);
        assert_complete(runner.state());
        let delta = p1p1(runner.state(), thopter) - before;
        assert_eq!(
            delta, expected_delta,
            "Doubling Season first: 2*2+1 = 5; Zabaz first: (2+1)*2 = 6"
        );
    }
}

/// R-3 — CR 702.43a + CR 122.6: the "enters with N counters" half of Modular is
/// static, not a modular triggered ability. Hardened Scales still applies to
/// the entering counters and Zabaz does not, which the final count proves.
#[test]
fn modular_entry_counters_are_not_boosted_by_zabaz() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    hardened_scales(&mut scenario, P0);
    let worker = scenario
        .add_creature_to_hand(P0, "Arcbound Worker", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(ManaCost::generic(1))
        .from_oracle_text_with_keywords(&["Modular"], ARCBOUND_WORKER)
        .id();
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    let mut cast = runner.cast(worker).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Worker");
    pass_until_prompt(&mut runner);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "the entry must finish without an ordering prompt: {:?}",
        runner.state().waiting_for
    );
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&worker].zone, Zone::Battlefield);
    // Positive reach-guard: 2 (not 1) proves the entry reached the counter
    // replacements (Hardened Scales applied); not 3, so Zabaz did not.
    assert_eq!(p1p1(runner.state(), worker), 2);
}

/// R-4 — CR 702.100a: an Evolve trigger's placement is not boosted by a
/// modular-gated replacement. That the placement carries its Evolve origin is
/// observed in `evolve_placement_keeps_its_origin_through_an_ordering_choice_and_zabaz_ignores_it`.
#[test]
fn evolve_trigger_placement_is_not_boosted_by_zabaz() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let experiment = scenario
        .add_creature(P0, "Experiment One", 1, 1)
        .with_subtypes(vec!["Human", "Ooze"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        })
        .from_oracle_text_with_keywords(&["Evolve"], EXPERIMENT_ONE)
        .id();
    let hybrid = scenario
        .add_creature_to_hand(P0, "Arcbound Hybrid", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Beast"])
        .with_mana_cost(ManaCost::generic(4))
        .from_oracle_text_with_keywords(&["Haste", "Modular"], ARCBOUND_HYBRID)
        .id();
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    let before = p1p1(runner.state(), experiment);
    let mut cast = runner.cast(hybrid).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Hybrid");
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(runner.state().objects[&hybrid].zone, Zone::Battlefield);
    assert_eq!(p1p1(runner.state(), hybrid), 2, "Modular 2 entry untouched");
    let delta = p1p1(runner.state(), experiment) - before;
    assert_eq!(
        delta, 1,
        "an evolve trigger is not a modular triggered ability"
    );
}

/// R-4b — CR 702.100a + CR 616.1 + CR 616.1e + CR 616.1f + CR 614.16: Ornithopter
/// (0/2) enters under Experiment One (1/1), so evolve puts a +1/+1 counter on
/// Experiment One. Doubling Season and Hardened Scales don't commute on it, so
/// P0 orders them; the parked placement carries `AbilityTag::Evolve`, and Zabaz,
/// whose replacement applies only to a modular triggered ability, is not a
/// candidate and never applies. Doubling Season first: 1 × 2 + 1 = 3; Hardened
/// Scales first: (1 + 1) × 2 = 4.
#[test]
fn evolve_placement_keeps_its_origin_through_an_ordering_choice_and_zabaz_ignores_it() {
    for (choose_doubling_season, expected_delta) in [(true, 3), (false, 4)] {
        let mut scenario = scenario();
        let zabaz = zabaz(&mut scenario, P0);
        let experiment = scenario
            .add_creature(P0, "Experiment One", 1, 1)
            .with_subtypes(vec!["Human", "Ooze"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 0,
            })
            .from_oracle_text_with_keywords(&["Evolve"], EXPERIMENT_ONE)
            .id();
        let season = doubling_season(&mut scenario, P0);
        let scales = hardened_scales(&mut scenario, P0);
        let thopter = scenario
            .add_creature_to_hand(P0, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .with_subtypes(vec!["Thopter"])
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text_with_keywords(&["Flying"], crate::support::ORNITHOPTER)
            .id();
        let mut runner = scenario.build();
        assert_parsed_zabaz_line2(runner.state(), zabaz);

        let before = p1p1(runner.state(), experiment);
        let mut cast = runner.cast(thopter).commit();
        cast.act(GameAction::PassPriority)
            .expect("P0 passes on Ornithopter");
        pass_until_prompt(&mut runner);
        assert_eq!(runner.state().objects[&thopter].zone, Zone::Battlefield);
        let sources = assert_parked_ordering_choice(
            runner.state(),
            &[season, scales],
            experiment,
            AbilityTag::Evolve,
        );
        assert!(
            !sources.contains(&zabaz),
            "Zabaz is not a candidate for an evolve placement: {sources:?}"
        );

        let chosen = if choose_doubling_season {
            season
        } else {
            scales
        };
        let index = sources
            .iter()
            .position(|source| *source == chosen)
            .expect("chosen candidate offered");
        let events = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the ordering prompt")
            .events;
        assert!(
            !matches!(
                runner.state().waiting_for,
                WaitingFor::ReplacementChoice { .. }
            ),
            "one remaining replacement needs no prompt: {:?}",
            runner.state().waiting_for
        );
        pass_until_prompt(&mut runner);
        assert_complete(runner.state());
        assert_eq!(
            p1p1(runner.state(), experiment) - before,
            expected_delta,
            "Doubling Season first: 1*2+1 = 3; Hardened Scales first: (1+1)*2 = 4"
        );
        assert_eq!(zabaz_applications(&events, zabaz), 0);
        assert_eq!(p1p1(runner.state(), zabaz), 1, "Zabaz itself is untouched");
    }
}

fn reach_of(state: &GameState, entry_id: ObjectId) -> Vec<TargetRef> {
    let entry = state
        .stack
        .iter()
        .find(|entry| entry.id == entry_id)
        .expect("stack entry");
    let reaches = stack_entry_node_reach(state, entry);
    assert!(!reaches.is_empty(), "the entry has a root node");
    reaches[0].acted_on.clone()
}

/// R-5(a)/(b) — CR 608.2c + CR 614.1 + CR 702.43a: the stack-reach probe
/// mirrors the PutCounter producer's origin stamp. A Modular trigger aimed at
/// Ornithopter answers nothing under Zabaz (a replacement may apply), and
/// answers Ornithopter without Zabaz.
#[test]
fn stack_reach_sees_zabaz_on_a_pending_modular_trigger() {
    for with_zabaz in [true, false] {
        let mut scenario = scenario();
        let zabaz = with_zabaz.then(|| zabaz(&mut scenario, P0));
        let thopter = ornithopter(&mut scenario, P0);
        // A second legal artifact creature keeps the target prompt live
        // without Zabaz.
        let spare = ornithopter(&mut scenario, P0);
        let hybrid = arcbound_hybrid(&mut scenario, P0);
        let bolt = bolt(&mut scenario, P0);
        let mut runner = scenario.build();
        if let Some(zabaz) = zabaz {
            assert_parsed_zabaz_line2(runner.state(), zabaz);
        }

        kill_hybrid_and_target(&mut runner, bolt, hybrid, thopter, Some(spare));
        let trigger = modular_trigger(runner.state(), hybrid);
        let acted_on = reach_of(runner.state(), trigger);
        if with_zabaz {
            assert!(
                acted_on.is_empty(),
                "Zabaz may modify the placement, so the node answers nothing"
            );
        } else {
            assert_eq!(acted_on, vec![TargetRef::Object(thopter)]);
        }

        let before = p1p1(runner.state(), thopter);
        accept_modular(&mut runner);
        pass_until_prompt(&mut runner);
        assert_complete(runner.state());
        let expected = if with_zabaz { 3 } else { 2 };
        assert_eq!(p1p1(runner.state(), thopter) - before, expected);
    }
}

/// R-5(c) — CR 608.2c + CR 614.1: the stack-reach gate is origin-keyed, not
/// blanket — an untagged PutCounter on the stack under Zabaz still answers its
/// target.
#[test]
fn stack_reach_ignores_zabaz_for_an_untagged_counter_spell() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let thopter = ornithopter(&mut scenario, P0);
    let growth = battlegrowth(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    let cast = runner.cast(growth).target_object(thopter).commit();
    let acted_on = reach_of(cast.state(), growth);
    assert_eq!(acted_on, vec![TargetRef::Object(thopter)]);
    cast.resolve();
    assert_complete(runner.state());
    assert_eq!(p1p1(runner.state(), thopter), 1);
}

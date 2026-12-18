//! CR 702.43a + CR 614.1a + CR 603.5 + CR 707.10 + CR 109.5: Zabaz, the Glimmerwasp's parsed modular-gated counter replacement, end to end through production entry points; every card from verbatim Oracle text; no hand-attached definitions.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityTag, ControllerRef, QuantityModification, ReplacementCondition, ReplacementDefinition,
    TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::counter::{CounterMatch, CounterType};
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const ZABAZ: &str = "Modular 1\nIf a modular triggered ability would put one or more +1/+1 counters on a creature you control, that many plus one +1/+1 counters are put on it instead.\n{R}: Destroy target artifact you control.\n{W}: Zabaz gains flying until end of turn.";
const ZABAZ_LINE_2: &str = "If a modular triggered ability would put one or more +1/+1 counters on a creature you control, that many plus one +1/+1 counters are put on it instead.";
const ARCBOUND_HYBRID: &str = "Haste\nModular 2 (This creature enters with two +1/+1 counters on it. When it dies, you may put its +1/+1 counters on target artifact creature.)";
const ARCBOUND_WORKER: &str = "Modular 1 (This creature enters with a +1/+1 counter on it. When it dies, you may put its +1/+1 counters on target artifact creature.)";
const ORNITHOPTER: &str = "Flying";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SCAR: &str = "Put a -1/-1 counter on target creature.";
const STRIONIC_RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";

/// CR 614.1a + CR 702.43a: the replacement Zabaz's second line denotes, derived
/// from the card text clause by clause — "If a modular triggered ability"
/// (origin gate), "would put one or more +1/+1 counters" (`AddCounter`,
/// +1/+1 only), "on a creature you control" (recipient scope), "that many plus
/// one … instead" (`Plus { value: 1 }`).
fn expected_line2() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::AddCounter)
        .quantity_modification(QuantityModification::Plus { value: 1 })
        .counter_match(CounterMatch::OfType(CounterType::Plus1Plus1))
        .valid_card(TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::You),
        ))
        .condition(ReplacementCondition::PlacementByTaggedAbility {
            tag: AbilityTag::Modular,
        })
}

/// Z-1(i) structural reach-guard: Zabaz built from Oracle text carries exactly
/// the parsed line-2 replacement and the synthesized Modular 1 entry
/// replacement (CR 702.43a static half) — nothing hand-attached.
fn assert_parsed_line2(state: &GameState, zabaz: ObjectId) {
    let defs: Vec<&ReplacementDefinition> = state.objects[&zabaz]
        .replacement_definitions
        .iter_all()
        .collect();
    assert_eq!(defs.len(), 2, "line 2 + Modular entry: {defs:?}");
    let add_counter: Vec<&&ReplacementDefinition> = defs
        .iter()
        .filter(|def| def.event == ReplacementEvent::AddCounter)
        .collect();
    assert_eq!(
        add_counter.len(),
        1,
        "exactly one parsed AddCounter replacement on Zabaz"
    );
    let mut parsed = (**add_counter[0]).clone();
    assert_eq!(parsed.description.as_deref(), Some(ZABAZ_LINE_2));
    parsed.description = None;
    assert_eq!(parsed, expected_line2());
    assert!(
        defs.iter().any(|def| def.event == ReplacementEvent::Moved
            && def.destination_zone == Some(Zone::Battlefield)),
        "the synthesized Modular entry replacement is present: {defs:?}"
    );
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_life(player, 20);
        scenario.with_library_top(player, &["Plains"; 8]);
    }
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 8],
    );
    scenario
}

/// Zabaz, the Glimmerwasp from verbatim Oracle text, with one +1/+1 counter
/// (pregame board state for a 0/0 Modular 1 creature).
fn zabaz(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let zabaz = scenario
        .add_creature(player, "Zabaz, the Glimmerwasp", 0, 0)
        .as_artifact_creature()
        .as_legendary()
        .with_subtypes(vec!["Insect"])
        .with_mana_cost(ManaCost::generic(1))
        .from_oracle_text_with_keywords(&["Modular"], ZABAZ)
        .id();
    scenario.with_counter(zabaz, CounterType::Plus1Plus1, 1);
    zabaz
}

fn arcbound_hybrid(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    let hybrid = scenario
        .add_creature(player, "Arcbound Hybrid", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Beast"])
        .with_mana_cost(ManaCost::generic(4))
        .from_oracle_text_with_keywords(&["Haste", "Modular"], ARCBOUND_HYBRID)
        .id();
    scenario.with_counter(hybrid, CounterType::Plus1Plus1, 2);
    hybrid
}

/// Arcbound Worker from verbatim Oracle text with `counters` pregame +1/+1
/// counters.
fn arcbound_worker(scenario: &mut GameScenario, player: PlayerId, counters: u32) -> ObjectId {
    let worker = scenario
        .add_creature(player, "Arcbound Worker", 0, 0)
        .as_artifact_creature()
        .with_subtypes(vec!["Construct"])
        .with_mana_cost(ManaCost::generic(1))
        .from_oracle_text_with_keywords(&["Modular"], ARCBOUND_WORKER)
        .id();
    if counters > 0 {
        scenario.with_counter(worker, CounterType::Plus1Plus1, counters);
    }
    worker
}

fn ornithopter(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .with_subtypes(vec!["Thopter"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Flying"], ORNITHOPTER)
        .id()
}

fn bolt(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id()
}

fn scar(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Scar", true, SCAR)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::BlackRed],
            generic: 0,
        })
        .id()
}

fn p1p1(state: &GameState, object: ObjectId) -> u32 {
    state.objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn assert_complete(state: &GameState) {
    assert!(
        state.stack.is_empty(),
        "unresolved stack: {:?}",
        state.stack
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        state.waiting_for
    );
}

/// Pass priority while the stack is non-empty and a priority window is open,
/// stopping at the first non-priority prompt or once the stack is empty.
fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..16 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!(
        "priority passing did not reach a prompt: {:?}",
        runner.state().waiting_for
    );
}

fn zabaz_applications(events: &[GameEvent], zabaz: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::ReplacementApplied { source_id, .. } if *source_id == zabaz)
        })
        .count()
}

/// CR 603.3d: answer a Modular dies trigger's single target slot. The
/// trigger's controller is asked; every object in `legal` must be offered.
/// Returns with the trigger on the stack and a priority window open.
fn target_modular_trigger(
    runner: &mut GameRunner,
    controller: PlayerId,
    target: ObjectId,
    legal: &[ObjectId],
) {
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
    assert_eq!(*player, controller);
    // CR 702.43a: "target artifact creature" — one target slot; the counters
    // can't be split among two or more artifact creatures (Modular ruling).
    assert_eq!(target_slots.len(), 1, "a single target slot");
    for object in legal.iter().chain(std::iter::once(&target)) {
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(*object)),
            "{object:?} must be a legal target: {:?}",
            target_slots[0].legal_targets
        );
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("target the artifact creature");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "trigger on the stack, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 704.5g + CR 603.10a: cast Lightning Bolt at `victim`, a Modular
/// creature; it dies and its controller targets `target` with the dies
/// trigger.
fn bolt_modular_creature(
    runner: &mut GameRunner,
    bolt: ObjectId,
    victim: ObjectId,
    controller: PlayerId,
    target: ObjectId,
    legal: &[ObjectId],
) {
    let mut cast = runner.cast(bolt).target_object(victim).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Bolt");
    pass_until_prompt(runner);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    target_modular_trigger(runner, controller, target, legal);
}

/// CR 603.5: resolve the top Modular trigger to its "you may" offer, asked of
/// `controller`, and answer it. Returns the events the answer emitted.
fn decide_modular(runner: &mut GameRunner, controller: PlayerId, accept: bool) -> Vec<GameEvent> {
    pass_until_prompt(runner);
    let WaitingFor::OptionalEffectChoice { player, .. } = &runner.state().waiting_for else {
        panic!(
            "Modular's \"you may\" must be offered, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, controller);
    runner
        .act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the Modular transfer")
        .events
}

/// Z-1 — CR 702.43a + CR 603.5 + CR 614.1a + CR 614.5 + Modular rulings (single
/// target, no split; count taken before it left the battlefield):
/// the parsed replacement turns a Modular 2 dies transfer (lethal damage) onto
/// a creature you control into 3 counters, applied once, on the single target.
#[test]
fn zabaz_parsed_replacement_adds_one_to_modular_dies_transfer() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    bolt_modular_creature(&mut runner, bolt, hybrid, P0, a, &[b]);
    let events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());

    assert_eq!(p1p1(runner.state(), a), 3, "Modular 2 under Zabaz: 2 + 1");
    assert_eq!(
        p1p1(runner.state(), b),
        0,
        "no split: the counters go to a single target"
    );
    assert_eq!(
        zabaz_applications(&events, zabaz),
        1,
        "CR 614.5: Zabaz applies once per placement"
    );
    assert_eq!(p1p1(runner.state(), zabaz), 1, "Zabaz itself is untouched");
}

/// Z-2 — CR 113.6 + CR 603.10a + Zabaz ruling ("requires it to be on the
/// battlefield to work … it won't increase the counters given by its own
/// modular ability"): Zabaz's replacement works only
/// while Zabaz is on the battlefield, so its own modular is not boosted.
#[test]
fn zabaz_does_not_boost_its_own_modular_trigger() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let first_bolt = bolt(&mut scenario, P0);
    let second_bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    // (a) Positive control: the replacement is live while Zabaz is on the
    // battlefield.
    bolt_modular_creature(&mut runner, first_bolt, hybrid, P0, a, &[b, zabaz]);
    decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(p1p1(runner.state(), a), 3);

    // (b) Zabaz dies; its own Modular 1 trigger resolves with Zabaz gone.
    bolt_modular_creature(&mut runner, second_bolt, zabaz, P0, b, &[a]);
    let events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(
        p1p1(runner.state(), b),
        1,
        "Zabaz's own Modular 1 places its LKI count, unmodified"
    );
    assert_eq!(zabaz_applications(&events, zabaz), 0);
}

/// Z-3 — CR 704.3 + CR 704.5f + CR 704.5q + Modular ruling (count = +1/+1
/// counters "before it left the battlefield"): Arcbound Worker
/// with one +1/+1 counter gets a -1/-1 counter and dies; modular counts the
/// +1/+1 counters it had before leaving (1), and Zabaz makes that 2.
#[test]
fn zabaz_boosts_modular_count_after_minus_one_counter_death() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let worker = arcbound_worker(&mut scenario, P0, 1);
    let scar = scar(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    let mut cast = runner.cast(scar).target_object(worker).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Scar");
    pass_until_prompt(&mut runner);
    assert_eq!(runner.state().objects[&worker].zone, Zone::Graveyard);
    target_modular_trigger(&mut runner, P0, a, &[zabaz]);
    let events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());

    assert_eq!(
        p1p1(runner.state(), a),
        2,
        "LKI modular count 1, plus one from Zabaz"
    );
    assert_eq!(zabaz_applications(&events, zabaz), 1);
}

/// Z-4 — CR 707.10 + CR 707.10c: Strionic Resonator's copy of a
/// Modular trigger is still a modular triggered ability; the copy and the
/// original are each boosted, on distinct recipients.
#[test]
fn zabaz_boosts_a_copied_modular_trigger() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let resonator = scenario
        .add_artifact_from_oracle(P0, "Strionic Resonator", STRIONIC_RESONATOR)
        .with_mana_cost(ManaCost::generic(2))
        .id();
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    bolt_modular_creature(&mut runner, bolt, hybrid, P0, a, &[b]);
    let trigger = runner.state().stack.back().expect("Modular trigger").id;
    runner
        .activate(resonator, 0)
        .target_object(trigger)
        .accept_optional()
        .resolve();

    let WaitingFor::CopyRetarget {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the copy offers new targets, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Object(b)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b)),
        })
        .expect("retarget the copy to B");
    assert_eq!(runner.state().stack.len(), 2, "copy above the original");

    // The copy resolves first.
    let copy_events = decide_modular(&mut runner, P0, true);
    assert_eq!(p1p1(runner.state(), b), 3, "copied Modular 2: 2 + 1");
    assert_eq!(p1p1(runner.state(), a), 0, "the original has not resolved");
    assert_eq!(zabaz_applications(&copy_events, zabaz), 1);

    let original_events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(p1p1(runner.state(), a), 3, "original Modular 2: 2 + 1");
    assert_eq!(zabaz_applications(&original_events, zabaz), 1);
}

/// Z-5 — CR 603.5: declining the trigger's "you may" proposes no placement, so
/// there is nothing for Zabaz to replace.
#[test]
fn declined_modular_transfer_places_nothing_under_zabaz() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    bolt_modular_creature(&mut runner, bolt, hybrid, P0, a, &[b]);
    let events = decide_modular(&mut runner, P0, false);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());

    assert_eq!(p1p1(runner.state(), a), 0);
    assert_eq!(zabaz_applications(&events, zabaz), 0);
}

/// Z-6 — CR 109.5 + CR 614.1a: "a creature you control" is relative to
/// Zabaz's controller, while "a modular triggered ability" is anyone's.
/// (a) P0's modular onto P1's creature is unmodified; (b) P1's modular onto
/// P0's creature is boosted.
#[test]
fn zabaz_scopes_recipient_to_its_controller_and_origin_to_any_controller() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let p0_hybrid = arcbound_hybrid(&mut scenario, P0);
    let c = ornithopter(&mut scenario, P1);
    let p1_hybrid = arcbound_hybrid(&mut scenario, P1);
    let first_bolt = bolt(&mut scenario, P0);
    let second_bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    // (a) P0's trigger onto P1's Ornithopter.
    bolt_modular_creature(&mut runner, first_bolt, p0_hybrid, P0, c, &[a, zabaz]);
    let events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(
        p1p1(runner.state(), c),
        2,
        "the recipient is not controlled by Zabaz's controller"
    );
    assert_eq!(zabaz_applications(&events, zabaz), 0);

    // (b) P1's trigger onto P0's Ornithopter.
    bolt_modular_creature(&mut runner, second_bolt, p1_hybrid, P1, a, &[c, zabaz]);
    let events = decide_modular(&mut runner, P1, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(
        p1p1(runner.state(), a),
        3,
        "an opponent's modular trigger onto your creature is boosted"
    );
    assert_eq!(zabaz_applications(&events, zabaz), 1);
}

/// Z-7 — CR 704.3 + CR 704.5f + Modular ruling (count = +1/+1 counters "before
/// it left the battlefield"): a Modular creature with no
/// +1/+1 counters dies; its transfer proposes no placement, so "that many plus
/// one" never manufactures counters.
#[test]
fn zabaz_does_not_manufacture_counters_from_a_zero_count_transfer() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let worker = arcbound_worker(&mut scenario, P0, 0);
    let mut runner = scenario.build();
    assert_parsed_line2(runner.state(), zabaz);

    // CR 704.3: SBAs are checked before the next player receives priority.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_eq!(runner.state().objects[&worker].zone, Zone::Graveyard);
    target_modular_trigger(&mut runner, P0, a, &[zabaz]);
    let events = decide_modular(&mut runner, P0, true);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());

    assert_eq!(p1p1(runner.state(), a), 0);
    assert_eq!(zabaz_applications(&events, zabaz), 0);
}

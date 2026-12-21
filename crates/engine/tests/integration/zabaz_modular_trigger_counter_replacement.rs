//! CR 702.43a + CR 614.1a + CR 603.5 + CR 707.10 + CR 109.5: Zabaz, the Glimmerwasp's parsed modular-gated counter replacement, end to end through production entry points; every card from verbatim Oracle text; no hand-attached definitions.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{PersistedRestoreError, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::{PlayerId, TargetRef};
use serde_json::{json, Value};

use crate::support::{
    arcbound_hybrid, arcbound_worker, assert_complete, assert_parsed_zabaz_line2, bolt,
    ornithopter, p1p1, pass_until_prompt, restore, save, zabaz, zabaz_applications,
};

const SCAR: &str = "Put a -1/-1 counter on target creature.";
const QUASIDUPLICATE: &str = "Create a token that's a copy of target creature you control.\nJump-start (You may cast this card from your graveyard by discarding a card in addition to paying its other costs. Then exile this card.)";
const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const STRIONIC_RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";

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

fn scar(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Scar", true, SCAR)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::BlackRed],
            generic: 0,
        })
        .id()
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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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
    assert_parsed_zabaz_line2(runner.state(), zabaz);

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

/// `save` as v0.147.1 wrote it: `AbilityTag::Modular` did not exist then, so
/// no released writer could emit it anywhere. Every `"ability_tag"` key whose
/// value is `{"type":"Modular"}` is removed from every JSON object — the
/// `SpellContext` of every resolved ability (journal copies included), the
/// trigger definitions on objects and copy payloads, and any counter-placement
/// payload. Zabaz's origin-gated replacement stays. The persisted decode
/// restores the origin of every saved Modular trigger *definition*
/// (`migrate_legacy_modular_trigger_origins`), so after `restore` only
/// abilities that had already triggered stay untagged, and those are refused.
/// Returns the stripped copy and how many keys it removed.
fn legacy(save: &Value) -> (Value, usize) {
    fn strip(value: &mut Value) -> usize {
        match value {
            Value::Object(object) => {
                let removed = if object.get("ability_tag") == Some(&json!({ "type": "Modular" })) {
                    object.remove("ability_tag");
                    1
                } else {
                    0
                };
                removed + object.values_mut().map(strip).sum::<usize>()
            }
            Value::Array(items) => items.iter_mut().map(strip).sum(),
            _ => 0,
        }
    }
    let mut legacy = save.clone();
    let removed = strip(&mut legacy);
    (legacy, removed)
}

/// The saved `ability_tag` of `entry`'s resolved ability (`Value::Null` when
/// absent).
fn entry_ability_tag(entry: &Value) -> &Value {
    &entry["kind"]["data"]["ability"]["context"]["ability_tag"]
}

/// The saved stack entry of `source`'s triggered ability.
fn stacked_trigger(save: &Value, source: ObjectId) -> &Value {
    let source = serde_json::to_value(source).unwrap();
    save["state"]["stack"]
        .as_array()
        .expect("the saved stack")
        .iter()
        .find(|entry| entry["source_id"] == source && entry["kind"]["type"] == "TriggeredAbility")
        .expect("the Modular dies trigger is on the saved stack")
}

/// Assert `legacy` refuses with the modular-trigger error naming `hybrid`.
fn assert_refused(legacy: &Value, hybrid: ObjectId) {
    let error = restore(legacy).expect_err("a v0.147.1 save with an untagged modular trigger");
    assert_eq!(
        error,
        PersistedRestoreError::LegacyModularTriggerNotRestorable { object_id: hybrid }
    );
    assert!(
        error
            .to_string()
            .contains("RESTORE_INCOMPATIBLE_MODULAR_TRIGGER"),
        "{error}"
    );
}

/// F1 — CR 702.43a + CR 614.1a: a v0.147.1-shaped save holding Arcbound
/// Hybrid's Modular dies trigger on the stack, targeting Ornithopter, with
/// Zabaz on the battlefield, records no keyword origin on the trigger. Zabaz's
/// "a modular triggered ability" replacement could not see it, so the save is
/// refused before play resumes. The same save as the current writer leaves it
/// restores and plays out to 2 + 1 counters.
#[test]
fn legacy_save_with_untagged_modular_trigger_on_the_stack_is_refused() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    bolt_modular_creature(&mut runner, bolt, hybrid, P0, a, &[b]);
    let save = save(&runner);
    assert_eq!(
        entry_ability_tag(stacked_trigger(&save, hybrid)),
        &json!({ "type": "Modular" }),
        "reach: the current writer records the trigger's keyword origin"
    );
    let (legacy, removed) = legacy(&save);
    assert!(removed > 0, "reach: the save carries a modular origin");
    assert_eq!(
        entry_ability_tag(stacked_trigger(&legacy, hybrid)),
        &Value::Null,
        "reach: the v0.147.1-shaped trigger has no keyword origin"
    );

    // Positive control: the current save restores and Zabaz applies.
    let mut current = GameRunner::from_state(restore(&save).expect("a current save restores"));
    let events = decide_modular(&mut current, P0, true);
    pass_until_prompt(&mut current);
    assert_complete(current.state());
    assert_eq!(p1p1(current.state(), a), 3, "Modular 2 under Zabaz: 2 + 1");
    assert_eq!(zabaz_applications(&events, zabaz), 1);

    assert_refused(&legacy, hybrid);
}

/// F1 — CR 702.43a + CR 614.1a + CR 603.5: the same v0.147.1-shaped save taken
/// at the trigger's "you may" offer, with the trigger resolving, is refused
/// too. The current save at that prompt restores and the accepted transfer
/// places 2 + 1 counters.
#[test]
fn legacy_save_at_the_modular_you_may_prompt_is_refused() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let a = ornithopter(&mut scenario, P0);
    let b = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    bolt_modular_creature(&mut runner, bolt, hybrid, P0, a, &[b]);
    pass_until_prompt(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ),
        "reach: paused at Modular's \"you may\", got {:?}",
        runner.state().waiting_for
    );
    let save = save(&runner);
    let resolving = &save["state"]["resolving_stack_entry"];
    assert_eq!(
        entry_ability_tag(resolving),
        &json!({ "type": "Modular" }),
        "reach: the resolving trigger records its keyword origin"
    );
    let (legacy, removed) = legacy(&save);
    assert!(removed > 0, "reach: the save carries a modular origin");
    assert_eq!(
        entry_ability_tag(&legacy["state"]["resolving_stack_entry"]),
        &Value::Null,
        "reach: the v0.147.1-shaped resolving trigger has no keyword origin"
    );

    // Positive control: the current save restores at the prompt.
    let mut current = GameRunner::from_state(restore(&save).expect("a current save restores"));
    let events = decide_modular(&mut current, P0, true);
    pass_until_prompt(&mut current);
    assert_complete(current.state());
    assert_eq!(p1p1(current.state(), a), 3, "Modular 2 under Zabaz: 2 + 1");
    assert_eq!(zabaz_applications(&events, zabaz), 1);

    assert_refused(&legacy, hybrid);
}

/// Blue mana for the copy spells; the scenario pool is red.
fn with_blue(scenario: &mut GameScenario, count: usize) {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); count],
    );
}

/// The battlefield copy of Arcbound Hybrid other than `original`.
fn hybrid_copy(runner: &GameRunner, original: ObjectId) -> ObjectId {
    let copies: Vec<ObjectId> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| *id != original && runner.state().objects[id].name == "Arcbound Hybrid")
        .collect();
    assert_eq!(copies.len(), 1, "exactly one copy of Arcbound Hybrid");
    copies[0]
}

/// CR 702.43a + CR 614.1a: from `save`, Bolt `copy`; its Modular dies trigger
/// targets `hybrid` and the transfer is answered with `accept`. Returns how
/// many counters `hybrid` gained and how often Zabaz applied.
fn kill_copy_from(
    save: &serde_json::Value,
    accept: bool,
    (zabaz, thopter, hybrid, copy, bolt): (ObjectId, ObjectId, ObjectId, ObjectId, ObjectId),
) -> (u32, usize) {
    let mut runner = GameRunner::from_state(restore(save).expect("the save restores"));
    let before = p1p1(runner.state(), hybrid);
    let mut cast = runner.cast(bolt).target_object(copy).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Bolt");
    pass_until_prompt(&mut runner);
    // CR 704.5g + CR 704.5d: the copy died (a token copy then ceases to exist).
    assert!(!runner.state().battlefield.contains(&copy), "the copy died");
    target_modular_trigger(&mut runner, P0, hybrid, &[thopter, zabaz]);
    let events = decide_modular(&mut runner, P0, accept);
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    (
        p1p1(runner.state(), hybrid) - before,
        zabaz_applications(&events, zabaz),
    )
}

/// The number of Modular origins the current writer records for the game
/// `save` restores to.
fn modular_origins_after_restore(save: &Value) -> usize {
    let runner = GameRunner::from_state(restore(save).expect("the save restores"));
    legacy(&crate::support::save(&runner)).1
}

/// Shared F1 body: `copy` is a copy of `hybrid` made before the save, so its
/// Modular dies-transfer definition is its own (a token's base, or a Clone's
/// copy payload). A v0.147.1-shaped save restores with the copy's definition
/// carrying its keyword origin again, so Zabaz sees the copy's dies trigger
/// exactly as in the current save.
fn assert_legacy_copy_keeps_modular_origin(
    runner: &GameRunner,
    ids: (ObjectId, ObjectId, ObjectId, ObjectId, ObjectId),
) {
    let save = save(runner);
    let (legacy, removed) = legacy(&save);
    assert!(removed > 0, "reach: the save carries a modular origin");

    // Positive control: the current save.
    assert_eq!(
        kill_copy_from(&save, true, ids),
        (3, 1),
        "current save: the copy's Modular 2 under Zabaz places 2 + 1"
    );
    // The v0.147.1-shaped save restores and plays the same way.
    assert_eq!(
        kill_copy_from(&legacy, true, ids),
        (3, 1),
        "older save: the copy's Modular 2 is still a modular triggered ability"
    );
    // CR 603.5: declining places nothing.
    assert_eq!(kill_copy_from(&legacy, false, ids), (0, 0));
    // Every carrier the current writer tags is tagged after the legacy load.
    assert_eq!(
        modular_origins_after_restore(&legacy),
        modular_origins_after_restore(&save),
        "the legacy load restores every saved Modular origin"
    );
}

/// F1 — CR 702.43a + CR 707.2 + CR 111.1 + CR 614.1a: Quasiduplicate makes a
/// token copy of Arcbound Hybrid (it enters with its own two Modular
/// counters). A save from before `AbilityTag::Modular` existed holds the
/// token's dies-transfer definition untagged, and card-data rehydration never
/// refreshes a token. Loading it still gives Hybrid 2 + 1 counters when the
/// token dies.
#[test]
fn legacy_token_copy_of_a_modular_creature_restores_with_its_modular_origin() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let thopter = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let quasiduplicate = scenario
        .add_spell_to_hand_from_oracle(P0, "Quasiduplicate", false, QUASIDUPLICATE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}{U}"))
        .id();
    with_blue(&mut scenario, 3);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    runner.cast(quasiduplicate).target_object(hybrid).resolve();
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    let token = hybrid_copy(&runner, hybrid);
    assert!(
        runner.state().objects[&token].is_token,
        "reach: a token copy"
    );
    assert_eq!(
        p1p1(runner.state(), token),
        2,
        "reach: the token copy enters with its Modular 2 counters"
    );

    assert_legacy_copy_keeps_modular_origin(&runner, (zabaz, thopter, hybrid, token, bolt));
}

/// F1 — CR 702.43a + CR 707.2 + CR 614.12 + CR 614.1a: Clone enters as a copy
/// of Arcbound Hybrid (with its own two Modular counters). Its dies-transfer
/// definition lives in the copy effect's copiable values, which card-data
/// rehydration never refreshes. A save from before `AbilityTag::Modular`
/// existed still gives Hybrid 2 + 1 counters when Clone dies.
#[test]
fn legacy_clone_copy_of_a_modular_creature_restores_with_its_modular_origin() {
    let mut scenario = scenario();
    let zabaz = zabaz(&mut scenario, P0);
    let thopter = ornithopter(&mut scenario, P0);
    let hybrid = arcbound_hybrid(&mut scenario, P0);
    let bolt = bolt(&mut scenario, P0);
    let clone = scenario
        .add_creature_to_hand_from_oracle(P0, "Clone", 0, 0, CLONE)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
        .id();
    with_blue(&mut scenario, 1);
    let mut runner = scenario.build();
    assert_parsed_zabaz_line2(runner.state(), zabaz);

    let mut cast = runner.cast(clone).commit();
    cast.act(GameAction::PassPriority)
        .expect("P0 passes on Clone");
    pass_until_prompt(&mut runner);
    // CR 614.1c + CR 707.2: accept "you may have this creature enter as a
    // copy" and copy Arcbound Hybrid.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "Clone offers its copy entry, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept the copy entry");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyTargetChoice { .. }
        ),
        "Clone asks what to copy, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(hybrid)),
        })
        .expect("copy Arcbound Hybrid");
    pass_until_prompt(&mut runner);
    assert_complete(runner.state());
    assert_eq!(hybrid_copy(&runner, hybrid), clone);
    assert!(
        !runner.state().objects[&clone].is_token,
        "reach: a card copy"
    );
    assert_eq!(
        p1p1(runner.state(), clone),
        2,
        "reach: Clone enters with the copied Modular 2 counters"
    );

    assert_legacy_copy_keeps_modular_origin(&runner, (zabaz, thopter, hybrid, clone, bolt));
}

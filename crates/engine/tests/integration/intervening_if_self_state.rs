//! Whole-card runtime witnesses for the parser's intervening-if support on
//! "self state" conditions. Each card's moment-of-trigger behaviour is driven
//! end to end through the production pipeline (`add_real_card` printed cards +
//! `GameRunner` real player actions): a single-state gate fires only when the
//! printed condition holds, and a compound attachment-state gate stays
//! unparsed, so its unsupported effect creates no token.
//!
//! Cards (verbatim Oracle text, from client/public/card-data.json):
//!   - Krond the Dawn-Clad: "Whenever Krond attacks, if it's enchanted, exile
//!     target permanent."
//!   - Warchanter Skald: "Whenever this creature becomes tapped, if it's
//!     enchanted or equipped, create a 2/1 red Dwarf Berserker creature token."
//!     Its compound gate is deliberately not parsed (CR 603.4), so the trigger's
//!     unsupported effect creates no token.
//!
//! Krond the Dawn-Clad is also fenced by a confirmed-misparse row; these tests
//! only prove its parse and runtime behaviour in the covered scenarios, not the
//! broader support the row withholds.
//!
//! CR references (all verified against docs/MagicCompRules.txt):
//!   - CR 603.4: an intervening "if" clause after a trigger condition is
//!     checked when the trigger event occurs — the ability triggers only if
//!     the condition is true then (and again on resolution).
//!   - CR 303.4b: the object an Aura is attached to is called enchanted.
//!   - CR 301.5a: the creature an Equipment is attached to is the "equipped
//!     creature" — being equipped is not being enchanted.
//!   - CR 508.1a + CR 508.1f: declaring attackers is a turn-based action and
//!     attacking causes the attacking creatures to become tapped.
//!   - CR 508.2: after attackers are declared, the active player gets priority.
//!   - CR 508.3a: "Whenever [a creature] attacks" triggers when that creature
//!     is declared as an attacker.
//!   - CR 513.1: the end step has no turn-based actions; once it begins, the
//!     active player gets priority.
//!   - CR 702.26b + CR 702.26d: a permanent that phases out is "phased out"
//!     and treated as though it does not exist, without changing zones.

use engine::database::card_db::CardDatabase;
use engine::game::combat::{get_valid_attacker_ids, validate_attackers, AttackTarget};
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityTag, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{ActionResult, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::log::{GameLogEntry, LogCategory, LogImportance, LogSegment, LogVisibility};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The integration fixture must load — a skipped test proves nothing
/// (regenerate with `python3 scripts/gen-test-fixture.py`).
fn load_db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn one_mana(kind: ManaType) -> ManaUnit {
    ManaUnit::new(kind, ObjectId(0), false, vec![])
}

fn receipts(
    result: &ActionResult,
    id: ObjectId,
) -> impl Iterator<Item = StackResolutionOutcome> + '_ {
    result.events.iter().filter_map(move |event| match event {
        GameEvent::StackResolved { object_id, outcome } if *object_id == id => Some(*outcome),
        _ => None,
    })
}

fn pass_until_receipt(runner: &mut GameRunner, id: ObjectId) -> ActionResult {
    for _ in 0..8 {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let result = runner.act(GameAction::PassPriority).expect("priority pass");
        if receipts(&result, id).next().is_some() {
            return result;
        }
    }
    panic!("no terminal receipt for {id:?}");
}

fn stack_rows(result: &ActionResult) -> impl Iterator<Item = &GameLogEntry> {
    result
        .log_entries
        .iter()
        .filter(|entry| entry.category == LogCategory::Stack)
}

fn public_failure_row(result: &ActionResult) -> &GameLogEntry {
    let rows: Vec<_> = stack_rows(result)
        .filter(|entry| {
            entry.segments.iter().any(|segment| {
            matches!(segment, LogSegment::Text(text) if text.contains("doesn't resolve:"))
        })
        })
        .collect();
    let [row] = rows.as_slice() else {
        panic!("expected exactly one terminal failure row, got {rows:?}");
    };
    assert_eq!(row.presentation.importance, LogImportance::Context);
    assert_eq!(row.presentation.visibility, LogVisibility::Public);
    row
}

/// Assert the CR 508.2 priority window after declaring attackers: the stack
/// is empty and the active player holds priority. This is the settled state
/// every attack witness below ends in.
fn settle_at_declare_attackers_priority(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty at the CR 508.2 window, got {:?}",
        runner.stack_names()
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "expected P0's post-declaration priority (CR 508.2), got {:?}",
        runner.state().waiting_for
    );
}

/// Battlefield ids of any Dwarf Berserker tokens — the name the Warchanter
/// Skald token would carry. The Skald's trigger is deliberately unparsed, so
/// the witness asserts this stays empty.
fn dwarf_berserker_ids(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Battlefield && object.name == "Dwarf Berserker")
        .map(|object| object.id)
        .collect()
}

/// Position of the printed equip ability in an Equipment's ability list.
fn equip_ability_index(runner: &GameRunner, equipment: ObjectId) -> usize {
    runner
        .state()
        .objects
        .get(&equipment)
        .expect("equipment object exists")
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Equip))
        .expect("the printed Equipment must carry an equip activated ability")
}

// ---------------------------------------------------------------------------
// Krond the Dawn-Clad
// ---------------------------------------------------------------------------

/// "Whenever Krond attacks, if it's enchanted, exile target permanent."
/// CR 603.4 + CR 508.3a + CR 303.4b: Krond (6/6 flying vigilance) is enchanted
/// by a printed Aura (Rancor, cast through the real cast pipeline and attached
/// by resolution), declared as an attacker, and the trigger fires: the exile
/// target prompt offers permanents of BOTH players (CR 603.4: the ability only
/// reached the stack because the "enchanted" condition was true), the chosen
/// opponent permanent is exiled, and the game settles in the CR 508.2 window.
#[test]
fn krond_attacks_while_enchanted_exiles_target_permanent() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krond = scenario.add_real_card(P0, "Krond the Dawn-Clad", Zone::Battlefield, db);
    let rancor = scenario.add_real_card(P0, "Rancor", Zone::Hand, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Green)]);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Enchant Krond through the real cast: Rancor resolves and attaches.
    let outcome = runner.cast(rancor).target_object(krond).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Rancor must finish resolving, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(outcome.zone_of(rancor), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&rancor]
            .attached_to
            .and_then(|target| target.as_object()),
        Some(krond),
        "reach: Rancor must be attached to Krond, so Krond is enchanted (CR 303.4b)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(krond, AttackTarget::Player(P1))])
        .expect("Krond must be declarable as an attacker");

    // CR 603.4: the trigger fired, so it asks for its single exile target now.
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Krond's exile target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Krond's controller chooses the exile target");
    assert_eq!(target_slots.len(), 1, "exactly one 'target permanent' slot");
    let legal_targets = &target_slots[selection.current_slot].legal_targets;
    // "target permanent": exactly the three permanents on the battlefield (Krond,
    // the Rancor enchanting it, and the opponent's bear), no stack or graveyard object.
    assert_eq!(
        legal_targets.len(),
        3,
        "exactly three legal permanents, got {legal_targets:?}"
    );
    for permanent in [krond, rancor, bear] {
        assert!(
            legal_targets.contains(&TargetRef::Object(permanent)),
            "{permanent:?} must be a legal target, got {legal_targets:?}"
        );
    }

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choosing the opponent's permanent must be accepted");
    let entry = runner.state().stack.back().expect("Krond trigger").id;
    runner.act(GameAction::PassPriority).unwrap();
    let done = runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(done.events.iter().filter(|event| matches!(event,
        GameEvent::StackResolved { object_id, outcome: StackResolutionOutcome::Resolved } if *object_id == entry)).count(), 1);

    // The chosen permanent is exiled — exactly it, and nothing else.
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Exile,
        "the chosen opponent permanent must be exiled"
    );
    let exiled: Vec<ObjectId> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Exile)
        .map(|object| object.id)
        .collect();
    assert_eq!(exiled, vec![bear], "the exile zone holds exactly the bear");
    settle_at_declare_attackers_priority(&runner);
}

/// Negative sibling: the same attack WITHOUT any attachment. CR 603.4 — the
/// "if it's enchanted" condition is false at the trigger event, so nothing
/// goes on the stack and nothing is exiled. Reach-guard: the attack really was
/// declared (CR 508.1a — Krond is recorded as an attacker of P1) and the game
/// sits in the CR 508.2 declare-attackers priority window with an empty stack.
#[test]
fn krond_attacks_without_attachment_exiles_nothing() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krond = scenario.add_real_card(P0, "Krond the Dawn-Clad", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(krond, AttackTarget::Player(P1))])
        .expect("Krond must be declarable as an attacker");

    // Reach-guard: the attack was declared and combat proceeded past it.
    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat state must exist after the declaration");
    assert!(
        combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == krond),
        "reach: Krond must be recorded as an attacker (CR 508.1a)"
    );

    settle_at_declare_attackers_priority(&runner);
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "no permanent may be exiled by the unmet trigger"
    );
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.zone != Zone::Exile),
        "the exile zone must be empty"
    );
}

/// Control: an Equipment attached (CR 301.5a) does NOT make Krond enchanted
/// (CR 303.4b) — "enchanted" requires an Aura. Shuko is attached through its
/// printed equip {0} activation, then the same attack fires nothing. Reach
/// guards: Shuko really is attached, and the attack is declared.
#[test]
fn krond_equipped_attacker_is_not_enchanted_and_exiles_nothing() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krond = scenario.add_real_card(P0, "Krond the Dawn-Clad", Zone::Battlefield, db);
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Attach through the printed equip ability, not by hand (CR 702.6a).
    let equip_index = equip_ability_index(&runner, shuko);
    runner
        .activate(shuko, equip_index)
        .target_object(krond)
        .resolve();
    assert_eq!(
        runner.state().objects[&shuko].attached_to,
        Some(AttachTarget::Object(krond)),
        "reach: Shuko must be attached to Krond, so Krond is equipped (CR 301.5a)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(krond, AttackTarget::Player(P1))])
        .expect("the equipped Krond must be declarable as an attacker");

    let combat = runner
        .state()
        .combat
        .as_ref()
        .expect("combat state must exist after the declaration");
    assert!(
        combat
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == krond),
        "reach: Krond must be recorded as an attacker (CR 508.1a)"
    );

    settle_at_declare_attackers_priority(&runner);
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "being equipped must not satisfy 'if it's enchanted' (CR 303.4b)"
    );
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.zone != Zone::Exile),
        "the exile zone must be empty"
    );
}

/// Response sibling: the intervening "if" is rechecked at resolution time
/// (CR 603.4), not only at the trigger event. Krond attacks enchanted by
/// Rancor and the trigger asks for its exile target (the opponent's bear);
/// while that trigger waits on the stack P0 casts Disenchant on Rancor. At
/// resolution Krond is no longer enchanted (CR 303.4b), so the recheck fails
/// and the bear is not exiled. Reach: the trigger is still on the stack when
/// Disenchant is cast, and Disenchant really destroyed Rancor — which then
/// returns to its owner's hand from its own printed graveyard trigger.
#[test]
fn krond_loses_its_aura_in_response_and_exiles_nothing() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let krond = scenario.add_real_card(P0, "Krond the Dawn-Clad", Zone::Battlefield, db);
    let rancor = scenario.add_real_card(P0, "Rancor", Zone::Hand, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    // Rancor is {G}; Disenchant is {1}{W}. Only Rancor's mana is seeded: the
    // pool empties when the precombat main phase ends (CR 106.4), long before
    // Disenchant is cast in combat, so its cost is paid there by auto-tapping
    // two untapped Plains (CR 106.4 / CR 601.2g).
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Green)]);
    let plains = [
        scenario.add_basic_land(P0, ManaColor::White),
        scenario.add_basic_land(P0, ManaColor::White),
    ];
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(rancor).target_object(krond).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Rancor must finish resolving, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&rancor]
            .attached_to
            .and_then(|target| target.as_object()),
        Some(krond),
        "reach: Rancor must be attached to Krond, so Krond is enchanted (CR 303.4b)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(krond, AttackTarget::Player(P1))])
        .expect("Krond must be declarable as an attacker");

    // CR 603.4: the condition held at the trigger event, so the trigger asks
    // for its exile target. Choose the opponent's bear.
    let WaitingFor::TriggerTargetSelection { player, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected Krond's exile target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P0, "Krond's controller chooses the exile target");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .expect("choosing the opponent's permanent must be accepted");

    assert_eq!(
        runner.state().stack.len(),
        1,
        "reach: the trigger must be on the stack once its target is chosen, got {:?}",
        runner.stack_names()
    );

    // Cast Disenchant on Rancor while the trigger waits (CR 603.4 window).
    let committed = runner.cast(disenchant).target_object(rancor).commit();
    // Reach: the phase change already emptied the pool (CR 106.4), so the only
    // way {1}{W} could be paid is the auto-tap of both Plains (CR 601.2g).
    assert!(
        plains
            .iter()
            .all(|land| committed.state().objects[land].tapped),
        "reach: paying Disenchant must have auto-tapped both Plains"
    );
    assert_eq!(
        committed.state().stack.len(),
        2,
        "reach: Krond's trigger must still be on the stack when Disenchant is cast, got {:?}",
        committed
            .state()
            .stack
            .iter()
            .map(|entry| entry.source_id)
            .collect::<Vec<_>>()
    );
    assert!(
        committed
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == krond),
        "reach: the waiting trigger is Krond's"
    );
    let entry = committed
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == krond)
        .unwrap()
        .id;
    drop(committed);
    let done = pass_until_receipt(&mut runner, entry);
    assert_eq!(
        receipts(&done, entry).collect::<Vec<_>>(),
        [StackResolutionOutcome::InterveningIfFalse]
    );
    assert_eq!(
        public_failure_row(&done).segments,
        [
            LogSegment::CardName {
                object_id: krond,
                name: "Krond the Dawn-Clad".into()
            },
            LogSegment::Text(
                "'s ability doesn't resolve: its trigger condition is no longer true".into()
            ),
        ]
    );

    // Rancor's own printed ability returns it to hand when it is put into a
    // graveyard from the battlefield, so the reach evidence that Disenchant
    // destroyed it is that it left the battlefield for its owner's hand.
    assert_eq!(
        runner.state().objects[&rancor].zone,
        Zone::Hand,
        "reach: Disenchant must have destroyed Rancor, whose graveyard trigger \
         returned it to hand"
    );
    assert_eq!(
        runner.state().objects[&rancor].attached_to,
        None,
        "reach: the destroyed Aura is no longer attached to Krond"
    );
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Battlefield,
        "CR 603.4: the resolution-time recheck must fail once Krond is no longer enchanted"
    );
    assert!(
        runner
            .state()
            .objects
            .values()
            .all(|object| object.zone != Zone::Exile),
        "the exile zone must be empty"
    );
    settle_at_declare_attackers_priority(&runner);
}

/// CR 608.2b: Forked Bolt still deals damage to its remaining legal target.
/// Bouncing both targets instead should produce one failure, not two.
#[test]
fn partial_target_failure_keeps_success_out_of_the_stack_log() {
    let db = load_db();
    for bounce_count in 1..=2 {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let first = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let second = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let forked = scenario.add_real_card(P0, "Forked Bolt", Zone::Hand, db);
        let bounces: Vec<_> = (0..bounce_count)
            .map(|_| scenario.add_real_card(P1, "Unsummon", Zone::Hand, db))
            .collect();
        scenario.with_mana_pool(P0, vec![one_mana(ManaType::Red)]);
        scenario.with_mana_pool(P1, vec![one_mana(ManaType::Blue); bounce_count]);
        let mut runner = scenario.build();
        let _ = runner
            .cast(forked)
            .target_objects(&[first, second])
            .distribute_among(&[
                (TargetRef::Object(first), 1),
                (TargetRef::Object(second), 1),
            ])
            .commit();
        for (bounce, target) in bounces.into_iter().zip([first, second]) {
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            );
            runner.act(GameAction::PassPriority).unwrap();
            let _ = runner.cast(bounce).target_object(target).commit();
            let _ = pass_until_receipt(&mut runner, bounce);
            assert_eq!(runner.state().objects[&target].zone, Zone::Hand);
            assert_eq!(
                runner.state().stack.back().map(|entry| entry.id),
                Some(forked)
            );
        }

        let done = pass_until_receipt(&mut runner, forked);
        let report = receipts(&done, forked).collect::<Vec<_>>();
        if bounce_count == 1 {
            assert_eq!(report, [StackResolutionOutcome::Resolved]);
            assert_eq!(
                runner.state().objects[&second].damage_marked(Reader::Outside),
                1
            );
            assert!(stack_rows(&done).next().is_none(), "{:?}", done.log_entries);
        } else {
            assert_eq!(report, [StackResolutionOutcome::AllTargetsIllegal]);
            assert_eq!(
                public_failure_row(&done).segments,
                [
                    LogSegment::CardName {
                        object_id: forked,
                        name: "Forked Bolt".into()
                    },
                    LogSegment::Text(" doesn't resolve: all its targets are illegal".into()),
                ]
            );
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(done.waiting_for, WaitingFor::Priority { .. }));
    }
}

/// CR 608.2n: Lightning Bolt reaches the graveyard after dealing its damage.
#[test]
fn ordinary_success_has_no_generic_stack_resolution_row() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, load_db());
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Red)]);
    let mut runner = scenario.build();
    let _ = runner.cast(bolt).target_player(P1).commit();
    let done = pass_until_receipt(&mut runner, bolt);

    assert_eq!(
        receipts(&done, bolt).collect::<Vec<_>>(),
        [StackResolutionOutcome::Resolved]
    );
    assert_eq!(runner.state().players[1].life, 17);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert!(stack_rows(&done).next().is_none(), "{:?}", done.log_entries);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(done.waiting_for, WaitingFor::Priority { .. }));
}

/// CR 701.6a: Counterspell removes Lightning Bolt without its effects occurring.
#[test]
fn countering_retains_only_the_counter_row() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let counter = scenario.add_real_card(P1, "Counterspell", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Red)]);
    scenario.with_mana_pool(P1, vec![one_mana(ManaType::Blue); 2]);
    let mut runner = scenario.build();
    let _ = runner.cast(bolt).target_player(P1).commit();
    runner.act(GameAction::PassPriority).unwrap();
    let _ = runner.cast(counter).target_object(bolt).commit();
    let done = pass_until_receipt(&mut runner, counter);

    assert_eq!(
        receipts(&done, bolt).collect::<Vec<_>>(),
        [StackResolutionOutcome::Countered]
    );
    assert_eq!(
        receipts(&done, counter).collect::<Vec<_>>(),
        [StackResolutionOutcome::Resolved]
    );
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    let rows: Vec<_> = stack_rows(&done).collect();
    let [row] = rows.as_slice() else {
        panic!("expected only the counter row, got {rows:?}");
    };
    assert_eq!(row.presentation.importance, LogImportance::Context);
    assert_eq!(row.presentation.visibility, LogVisibility::Public);
    assert_eq!(
        row.segments,
        [
            LogSegment::CardName {
                object_id: counter,
                name: "Counterspell".into()
            },
            LogSegment::Text(" counters ".into()),
            LogSegment::CardName {
                object_id: bolt,
                name: "Lightning Bolt".into()
            },
        ]
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(done.waiting_for, WaitingFor::Priority { .. }));
}

/// CR 708.5 + CR 613.1f: a face-down creature can gain the Longbow's ability
/// without revealing its printed identity. CR 608.2b: the ability still fails
/// when its only target leaves the battlefield.
#[test]
fn terminal_failure_from_face_down_source_is_generic() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Culvert Ambusher", Zone::Library, db);
    let longbow = scenario.add_real_card(P0, "Viridian Longbow", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let bounce = scenario.add_real_card(P1, "Unsummon", Zone::Hand, db);
    scenario.with_mana_pool(P1, vec![one_mana(ManaType::Blue)]);
    let mut runner = scenario.build();
    engine::game::morph::manifest(runner.state_mut(), P0, &mut Vec::new()).unwrap();
    // Stage the already-manifested creature as having been under this player's
    // control since the turn began, so it may pay Longbow's tap cost.
    runner
        .state_mut()
        .objects
        .get_mut(&source)
        .unwrap()
        .summoning_sick = false;
    assert_eq!(
        engine::game::visibility::filter_state_for_viewer(runner.state(), P0).objects[&source].name,
        "Culvert Ambusher"
    );
    let _ = engine::game::effects::attach::attach_to(runner.state_mut(), longbow, source);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&longbow].attached_to,
        Some(AttachTarget::Object(source))
    );
    let ping = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::DealDamage { .. }))
        .expect("Longbow grants its damage ability to the concealed creature");
    let activation = runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: ping,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the granted ability");
    assert!(matches!(
        activation.waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bear)),
        })
        .unwrap();
    let entry = runner
        .state()
        .stack
        .back()
        .expect("granted ability on the stack");
    assert_eq!(entry.source_id, source);
    let id = entry.id;

    runner.act(GameAction::PassPriority).unwrap();
    let _ = runner.cast(bounce).target_object(bear).commit();
    let _ = pass_until_receipt(&mut runner, bounce);
    assert_eq!(runner.state().objects[&bear].zone, Zone::Hand);
    assert_eq!(runner.state().stack.back().map(|entry| entry.id), Some(id));
    assert!(runner.state().objects[&source].face_down);

    let done = pass_until_receipt(&mut runner, id);
    assert_eq!(
        receipts(&done, id).collect::<Vec<_>>(),
        [StackResolutionOutcome::AllTargetsIllegal]
    );
    let row = public_failure_row(&done);
    let text = row
        .segments
        .iter()
        .map(|segment| match segment {
            LogSegment::Text(text) => text.as_str(),
            _ => panic!("a concealed failure must not carry an object reference: {row:?}"),
        })
        .collect::<String>();
    assert_eq!(
        text,
        "A spell or ability doesn't resolve: all its targets are illegal"
    );
    assert!(done
        .log_entries
        .iter()
        .flat_map(|entry| &entry.segments)
        .all(|segment| match segment {
            LogSegment::CardName { object_id, name } =>
                *object_id != source && name != "Culvert Ambusher",
            LogSegment::Text(text) => !text.contains("Culvert Ambusher"),
            _ => true,
        }));
    assert!(runner.state().stack.is_empty());
    assert!(matches!(done.waiting_for, WaitingFor::Priority { .. }));
}

// ---------------------------------------------------------------------------
// Warchanter Skald (compound attachment-state gate deliberately unparsed)
// ---------------------------------------------------------------------------

/// "Whenever this creature becomes tapped, if it's enchanted or equipped,
/// create a 2/1 red Dwarf Berserker creature token."
///
/// CR 603.4: a compound "enchanted or equipped" gate would be read by the
/// trigger collector at the end of the resolution (an effect such as Croaking
/// Curse taps the creature, then attaches a Role), not at the tap event, so the
/// parser deliberately leaves it unhoisted. The trigger therefore stays an
/// honest `Effect::Unimplemented` gap and creates nothing — exactly as on main.
/// Witness: Rancor is attached before the attack, so the gate would hold at the
/// event, yet the tap creates no Dwarf Berserker token.
#[test]
fn warchanter_skald_compound_gate_stays_unparsed_and_creates_no_token() {
    let db = load_db();
    let face = db
        .get_face_by_name("Warchanter Skald")
        .expect("Warchanter Skald must be in the fixture");
    let trigger = face.triggers.first().expect("the Skald's tap trigger");
    assert_eq!(trigger.mode, TriggerMode::Taps);
    assert!(
        trigger.condition.is_none(),
        "the compound attachment gate must not hoist: {:?}",
        trigger.condition
    );
    assert!(
        matches!(
            trigger
                .execute
                .as_deref()
                .map(|ability| ability.effect.as_ref()),
            Some(Effect::Unimplemented { .. })
        ),
        "the compound gate must stay an honest gap: {:?}",
        trigger.execute
    );

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skald = scenario.add_real_card(P0, "Warchanter Skald", Zone::Battlefield, db);
    let rancor = scenario.add_real_card(P0, "Rancor", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Green)]);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Enchant the Skald through the real cast.
    let outcome = runner.cast(rancor).target_object(skald).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Rancor must finish resolving, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&rancor]
            .attached_to
            .and_then(|target| target.as_object()),
        Some(skald),
        "reach: Rancor must be attached to the Skald, so it is enchanted (CR 303.4b)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(skald, AttackTarget::Player(P1))])
        .expect("the Skald must be declarable as an attacker");
    assert!(
        runner.state().objects[&skald].tapped,
        "reach: attacking must have tapped the Skald (CR 508.1f)"
    );

    runner.advance_until_stack_empty();

    assert_eq!(
        dwarf_berserker_ids(&runner).len(),
        0,
        "the unparsed compound gate must create no Dwarf Berserker token"
    );
    settle_at_declare_attackers_priority(&runner);
}

// ---------------------------------------------------------------------------
// Novice Knight (static, same attachment-state arm)
// ---------------------------------------------------------------------------

/// "Defender\nAs long as this creature is enchanted or equipped, it can attack
/// as though it didn't have defender."
/// CR 702.3b + CR 303.4b: a Novice Knight enchanted by a printed Aura (Rancor,
/// cast through the real cast pipeline) may be declared as an attacker.
#[test]
fn novice_knight_enchanted_can_attack_despite_defender() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let knight = scenario.add_real_card(P0, "Novice Knight", Zone::Battlefield, db);
    let rancor = scenario.add_real_card(P0, "Rancor", Zone::Hand, db);
    scenario.with_mana_pool(P0, vec![one_mana(ManaType::Green)]);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let outcome = runner.cast(rancor).target_object(knight).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().objects[&rancor]
            .attached_to
            .and_then(|target| target.as_object()),
        Some(knight),
        "reach: Rancor must be attached to the Knight (CR 303.4b)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(knight, AttackTarget::Player(P1))])
        .expect("an enchanted Novice Knight can attack as though it didn't have defender");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert_eq!(
        combat
            .attackers
            .iter()
            .map(|attacker| attacker.object_id)
            .collect::<Vec<_>>(),
        vec![knight]
    );
    settle_at_declare_attackers_priority(&runner);
}

/// Equipped branch of the same disjunction, attached through Shuko's printed
/// equip {0} (CR 301.5a + CR 702.6a).
#[test]
fn novice_knight_equipped_can_attack_despite_defender() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let knight = scenario.add_real_card(P0, "Novice Knight", Zone::Battlefield, db);
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let equip_index = equip_ability_index(&runner, shuko);
    runner
        .activate(shuko, equip_index)
        .target_object(knight)
        .resolve();
    assert_eq!(
        runner.state().objects[&shuko].attached_to,
        Some(AttachTarget::Object(knight)),
        "reach: Shuko must be attached to the Knight (CR 301.5a)"
    );

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(knight, AttackTarget::Player(P1))])
        .expect("an equipped Novice Knight can attack as though it didn't have defender");
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat state")
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == knight),
        "the equipped Knight is recorded as an attacker"
    );
    settle_at_declare_attackers_priority(&runner);
}

/// CR 702.26b: when the opponent casts Reality Ripple on the Knight's only
/// Equipment, the Equipment is treated as though it does not exist, so Defender
/// still prevents the Knight from attacking. Counting the retained attachment
/// link would incorrectly offer the Knight as an attacker.
#[test]
fn novice_knight_with_only_a_phased_out_equipment_cannot_attack() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let knight = scenario.add_real_card(P0, "Novice Knight", Zone::Battlefield, db);
    let shuko = scenario.add_real_card(P0, "Shuko", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let ripple = scenario.add_real_card(P1, "Reality Ripple", Zone::Hand, db);
    // CR 601.2g-h: {1}{U} is paid through the normal cast pipeline, which
    // auto-taps these two Islands for P1.
    let islands = [
        scenario.add_basic_land(P1, ManaColor::Blue),
        scenario.add_basic_land(P1, ManaColor::Blue),
    ];
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    let equip_index = equip_ability_index(&runner, shuko);
    runner
        .activate(shuko, equip_index)
        .target_object(knight)
        .resolve();
    assert_eq!(
        runner.state().objects[&shuko].attached_to,
        Some(AttachTarget::Object(knight)),
        "reach: Shuko must be attached to the Knight (CR 301.5a)"
    );
    assert!(runner.state().objects[&knight].attachments.contains(&shuko));

    for _ in 0..4 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { player: P1 } => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected priority before Reality Ripple, got {other:?}"),
        }
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(ripple).target_object(shuko).commit().resolve();

    // Reach: the printed {1}{U} was paid, so the cast ran the normal payment
    // path (both Islands auto-tapped) rather than a synthetic free cast.
    assert!(
        islands
            .iter()
            .all(|&island| runner.state().objects[&island].tapped),
        "reach: both Islands paid Reality Ripple's printed {{1}}{{U}}"
    );

    // CR 702.26d + CR 702.26i: direct phasing preserves the zone and remembers
    // the attachment so it can phase in attached to the same host.
    assert_eq!(runner.state().objects[&shuko].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&shuko].attached_to,
        Some(AttachTarget::Object(knight))
    );
    assert!(runner.state().objects[&knight].attachments.contains(&shuko));
    assert!(
        runner.state().objects[&shuko].is_phased_out(),
        "reach: the opponent's Reality Ripple phased out Shuko"
    );
    assert!(
        runner.state().objects[&knight].is_phased_in(),
        "reach: the Knight stays phased in"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));

    runner.advance_to_combat();
    let WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's DeclareAttackers prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(valid_attacker_ids.contains(&bears), "the Bears can attack");
    assert!(
        !valid_attacker_ids.contains(&knight),
        "the Knight must not be offered as an attacker"
    );
    assert_eq!(valid_attacker_ids, &get_valid_attacker_ids(runner.state()));
    assert!(validate_attackers(runner.state(), &[knight]).is_err());
    assert!(validate_attackers(runner.state(), &[bears]).is_ok());
    assert!(
        runner
            .declare_attackers(&[(knight, AttackTarget::Player(P1))])
            .is_err(),
        "a Knight whose only Equipment is phased out still has Defender"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { player: P0, .. }
    ));
    assert!(runner
        .state()
        .combat
        .as_ref()
        .is_none_or(|combat| combat.attackers.is_empty()));
    assert!(!runner.state().objects[&knight].tapped);

    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("the control creature can attack");
    let combat = runner.state().combat.as_ref().expect("combat state");
    assert!(combat
        .attackers
        .iter()
        .map(|attacker| attacker.object_id)
        .eq([bears]));
    settle_at_declare_attackers_priority(&runner);
}

/// Negative sibling: the bare Novice Knight keeps Defender (CR 702.3b). The
/// declare-attackers step is entered with a vanilla Grizzly Bears beside it, so
/// the prompt exists and the differential is observable: the Bears are valid
/// attackers, the Knight is not, and declaring it is rejected on that ground.
#[test]
fn novice_knight_bare_cannot_attack_because_of_defender() {
    let db = load_db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::DeclareAttackers);
    let knight = scenario.add_real_card(P0, "Novice Knight", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let runner = scenario.build();

    let valid = get_valid_attacker_ids(runner.state());
    assert!(
        valid.contains(&bears),
        "reach: the vanilla creature is a legal attacker, so attackers are being computed: {valid:?}"
    );
    assert!(
        !valid.contains(&knight),
        "CR 702.3b: a bare Novice Knight has defender and is not a valid attacker: {valid:?}"
    );
    assert!(
        validate_attackers(runner.state(), &[knight]).is_err(),
        "declaring the bare Knight must be rejected (CR 702.3b)"
    );
    assert!(
        validate_attackers(runner.state(), &[bears]).is_ok(),
        "control: declaring the vanilla creature is legal"
    );
}

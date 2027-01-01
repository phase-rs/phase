use engine::analysis::repetition_delta::slice_between;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, MemberOrderPurpose, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;

const DISPLAY: &str = "This spell can't be copied.\nCopy any number of target instant and/or sorcery spells. You may choose new targets for the copies.";

struct Board {
    runner: GameRunner,
    display: ObjectId,
    other_display: ObjectId,
    divination: ObjectId,
    bolt: ObjectId,
    shock: ObjectId,
    creature: ObjectId,
    grizzly_bears: ObjectId,
    silver_knight: ObjectId,
    counters: [ObjectId; 2],
    bell: ObjectId,
}

fn spell(
    scenario: &mut GameScenario,
    name: &str,
    instant: bool,
    oracle: &str,
    generic: u32,
    shards: Vec<ManaCostShard>,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .with_mana_cost(ManaCost::Cost { shards, generic })
        .id()
}

fn board(with_staff: bool) -> Board {
    build_board(GameScenario::new(), with_staff)
}

fn build_board(mut scenario: GameScenario, with_staff: bool) -> Board {
    let db = crate::support::shared_card_db().expect("printed copy-board fixtures");
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..8 {
        scenario.add_card_to_library_top(P0, "Island");
    }
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let other_display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let divination = spell(
        &mut scenario,
        "Divination",
        false,
        "Draw two cards.",
        2,
        vec![ManaCostShard::Blue],
    );
    let bolt = spell(
        &mut scenario,
        "Lightning Bolt",
        true,
        "Lightning Bolt deals 3 damage to any target.",
        0,
        vec![ManaCostShard::Red],
    );
    let shock = spell(
        &mut scenario,
        "Shock",
        true,
        "Shock deals 2 damage to any target.",
        0,
        vec![ManaCostShard::Red],
    );
    let counters = std::array::from_fn(|_| {
        spell(
            &mut scenario,
            "Counterspell",
            true,
            "Counter target spell.",
            0,
            vec![ManaCostShard::Blue; 2],
        )
    });
    let creature = scenario.add_real_card(P1, "Ancient Brontodon", Zone::Battlefield, db);
    let grizzly_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let silver_knight = scenario.add_real_card(P1, "Silver Knight", Zone::Battlefield, db);
    let bell = scenario.add_real_card(P0, "Ghoulcaller's Bell", Zone::Battlefield, db);
    if with_staff {
        scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    }
    scenario.with_mana_pool(
        P0,
        [ManaType::Colorless, ManaType::Red, ManaType::Blue]
            .into_iter()
            .flat_map(|mana| (0..6).map(move |_| ManaUnit::new(mana, ObjectId(0), false, vec![])))
            .collect(),
    );
    Board {
        runner: scenario.build(),
        display,
        other_display,
        divination,
        bolt,
        shock,
        creature,
        grizzly_bears,
        silver_knight,
        counters,
        bell,
    }
}

fn cast_originals(board: &mut Board) {
    board.runner.cast(board.divination).commit();
    board
        .runner
        .cast(board.bolt)
        .target_object(board.creature)
        .commit();
    board.runner.cast(board.shock).target_player(P1).commit();
}

fn cast_display(
    runner: &mut GameRunner,
    display: ObjectId,
    eligible: &[ObjectId],
    selected: &[ObjectId],
) {
    begin_display(runner, display, eligible);
    runner
        .act(GameAction::SelectTargets {
            targets: selected.iter().copied().map(TargetRef::Object).collect(),
        })
        .expect("announce Display of Power's targets");
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.id),
        Some(display)
    );
    assert_priority(runner);
}

fn begin_display(runner: &mut GameRunner, display: ObjectId, eligible: &[ObjectId]) {
    let card_id = runner.state().objects[&display].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: display,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("begin casting Display of Power");
    let WaitingFor::TargetSelection {
        player: P0,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected optional stack targets, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), eligible.len());
    for slot in target_slots {
        assert!(slot.optional);
        assert_eq!(slot.legal_targets.len(), eligible.len());
        assert!(eligible
            .iter()
            .all(|id| slot.legal_targets.contains(&TargetRef::Object(*id))));
    }
}

fn resolve_display(runner: &mut GameRunner, display: ObjectId) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..2 {
        assert_priority(runner);
        assert_eq!(
            runner.state().stack.last().map(|entry| entry.id),
            Some(display)
        );
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass to resolve Display of Power")
                .events,
        );
    }
    events
}

fn choose_copy(
    runner: &mut GameRunner,
    sources: &[ObjectId],
    selected: ObjectId,
) -> Vec<GameEvent> {
    let WaitingFor::MemberOrderChoice {
        player: P0,
        choices,
        purpose: MemberOrderPurpose::SpellCopies,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected copy order choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(choices.len(), sources.len());
    assert!(sources.iter().all(|id| choices.contains(id)));
    runner
        .act(GameAction::SelectCards {
            cards: vec![selected],
        })
        .expect("choose next copy")
        .events
}

fn retarget(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, .. }
        ),
        "expected copy retarget choice, got {:?}",
        runner.state().waiting_for
    );
    runner.act(action).expect("choose copy targets").events
}

fn copies(runner: &GameRunner) -> Vec<(&str, Vec<TargetRef>)> {
    runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| {
            let object = &runner.state().objects[&entry.id];
            if object.is_represented_by_a_card() {
                return None;
            }
            Some((
                object.name.as_str(),
                entry.ability().expect("spell ability").targets.clone(),
            ))
        })
        .collect()
}

fn assert_priority(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
}

fn finish(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_priority(runner);
}

#[test]
fn copies_only_selected_spells_in_chosen_order_with_independent_retargets() {
    let mut b = board(false);
    cast_originals(&mut b);
    cast_display(
        &mut b.runner,
        b.display,
        &[b.divination, b.bolt, b.shock],
        &[b.bolt, b.shock],
    );
    let s0 = b.runner.state().clone();
    resolve_display(&mut b.runner, b.display);
    choose_copy(&mut b.runner, &[b.bolt, b.shock], b.shock);
    retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
    retarget(
        &mut b.runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        },
    );
    assert_priority(&b.runner);
    assert_eq!(
        copies(&b.runner),
        [
            ("Shock", vec![TargetRef::Player(P1)]),
            ("Lightning Bolt", vec![TargetRef::Player(P0)])
        ],
    );
    assert_eq!(b.runner.state().stack.len(), 5);
    assert_copy_births_replay(&s0, b.runner.state());
    finish(&mut b.runner);
}

/// CR 707.10: each copy's birth is journaled once, and replaying the journal
/// slice from `s0` rebuilds every copy body and the object-id high-water.
fn assert_copy_births_replay(s0: &GameState, s1: &GameState) {
    let copy_ids: Vec<ObjectId> = s1
        .stack
        .iter()
        .map(|entry| entry.id)
        .filter(|id| !s0.objects.contains_key(id))
        .collect();
    assert_eq!(copy_ids.len(), 2);
    let slice = slice_between(s0, s1).expect("s1's journal extends s0's");
    let mut births: Vec<ObjectId> = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::CopyCreation(command)) => Some(command.body.id),
            _ => None,
        })
        .collect();
    births.sort();
    let mut expected = copy_ids.clone();
    expected.sort();
    assert_eq!(births, expected);

    let mut replayed = s0.clone();
    for command in slice
        .entries
        .iter()
        .filter_map(|entry| entry.command.as_ref())
    {
        crate::support::try_apply_resolved_command(&mut replayed, command)
            .unwrap_or_else(|error| panic!("replay refused {command:?}: {error}"));
    }
    for id in &copy_ids {
        assert_eq!(replayed.objects.get(id), s1.objects.get(id), "copy {id:?}");
    }
    assert_eq!(replayed.next_object_id, s1.next_object_id);
}

#[test]
fn zero_targets_creates_no_copies_or_resolution_choices() {
    let mut b = board(false);
    cast_originals(&mut b);
    cast_display(
        &mut b.runner,
        b.display,
        &[b.divination, b.bolt, b.shock],
        &[],
    );
    resolve_display(&mut b.runner, b.display);
    assert_priority(&b.runner);
    assert_eq!(b.runner.state().stack.len(), 3);
    assert!(copies(&b.runner).is_empty());
    finish(&mut b.runner);
}

#[test]
fn countered_targets_are_excluded_from_the_copy_batch() {
    for counter_both in [false, true] {
        let mut b = board(false);
        cast_originals(&mut b);
        cast_display(
            &mut b.runner,
            b.display,
            &[b.divination, b.bolt, b.shock],
            &[b.bolt, b.divination],
        );
        for (counter, target) in b
            .counters
            .into_iter()
            .zip([b.bolt, b.divination])
            .take(if counter_both { 2 } else { 1 })
        {
            b.runner.cast(counter).target_object(target).commit();
            b.runner.resolve_top();
            assert_priority(&b.runner);
            assert!(!b
                .runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.id == target));
        }
        resolve_display(&mut b.runner, b.display);
        assert_priority(&b.runner);
        if counter_both {
            assert!(copies(&b.runner).is_empty());
            assert_eq!(b.runner.state().stack.len(), 1);
        } else {
            assert_eq!(copies(&b.runner), [("Divination", vec![])]);
        }
        finish(&mut b.runner);
    }
}

#[test]
fn an_uncopyable_spell_can_be_targeted_but_is_excluded_from_the_copy_order() {
    let mut b = board(false);
    b.runner.cast(b.divination).commit();
    cast_display(&mut b.runner, b.other_display, &[b.divination], &[]);
    cast_display(
        &mut b.runner,
        b.display,
        &[b.divination, b.other_display],
        &[b.other_display, b.divination],
    );
    resolve_display(&mut b.runner, b.display);
    assert_priority(&b.runner);
    assert_eq!(copies(&b.runner), [("Divination", vec![])]);
    finish(&mut b.runner);
}

#[test]
fn twinning_staff_adds_one_copy_per_selected_source() {
    let mut b = board(true);
    cast_originals(&mut b);
    cast_display(
        &mut b.runner,
        b.display,
        &[b.divination, b.bolt, b.shock],
        &[b.shock, b.divination],
    );
    resolve_display(&mut b.runner, b.display);
    for _ in 0..2 {
        choose_copy(&mut b.runner, &[b.shock, b.divination], b.divination);
    }
    for _ in 0..2 {
        retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
    }
    assert_priority(&b.runner);
    assert_eq!(
        copies(&b.runner),
        [
            ("Divination", vec![]),
            ("Divination", vec![]),
            ("Shock", vec![TargetRef::Player(P1)]),
            ("Shock", vec![TargetRef::Player(P1)]),
        ],
    );
    finish(&mut b.runner);
}

#[test]
fn announcement_rejects_duplicate_spells_and_activated_abilities() {
    let mut b = board(false);
    b.runner.cast(b.divination).commit();
    b.runner.cast(b.bolt).target_player(P1).commit();
    b.runner
        .act(GameAction::ActivateAbility {
            source_id: b.bell,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Ghoulcaller's Bell");
    let entry = b
        .runner
        .state()
        .stack
        .back()
        .expect("Bell ability on stack");
    assert!(matches!(
        entry.kind,
        engine::types::game_state::StackEntryKind::ActivatedAbility { .. }
    ));
    let bell_ability = entry.id;

    begin_display(&mut b.runner, b.display, &[b.divination, b.bolt]);
    // CR 115.3 + CR 601.2c: one spell per target, and only spells qualify.
    for invalid in [[b.bolt, b.bolt], [b.bolt, bell_ability]] {
        assert!(b
            .runner
            .act(GameAction::SelectTargets {
                targets: invalid.into_iter().map(TargetRef::Object).collect(),
            })
            .is_err());
        assert!(matches!(
            b.runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
    }
    b.runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(b.bolt), TargetRef::Object(b.divination)],
        })
        .expect("two distinct instant or sorcery spells are legal targets");
    assert_priority(&b.runner);
    assert_eq!(
        b.runner.state().stack.back().map(|entry| entry.id),
        Some(b.display)
    );
}

fn staged_counterspell_copy() -> (Board, ObjectId) {
    let mut b = board(false);
    cast_originals(&mut b);
    stage_counterspell_copy(b)
}

fn stage_counterspell_copy(mut b: Board) -> (Board, ObjectId) {
    let counter = b.counters[0];
    b.runner.cast(counter).target_object(b.divination).commit();
    cast_display(
        &mut b.runner,
        b.display,
        &[b.divination, b.bolt, b.shock, counter],
        &[counter, b.bolt],
    );
    resolve_display(&mut b.runner, b.display);
    choose_copy(&mut b.runner, &[b.bolt, counter], b.bolt);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: bolt_copy,
        ref target_slots,
        ..
    } = b.runner.state().waiting_for
    else {
        panic!("expected Lightning Bolt copy retarget");
    };
    // CR 702.16b: the copy's red color still excludes Silver Knight.
    assert!(b.runner.state().objects[&b.silver_knight]
        .keywords
        .contains(&Keyword::Protection(ProtectionTarget::Color(
            ManaColor::Red
        ),),));
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Player(P0)));
    assert!(target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Object(b.grizzly_bears)));
    assert!(!target_slots[0]
        .legal_alternatives
        .contains(&TargetRef::Object(b.silver_knight)));
    assert!(b
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(b.silver_knight)),
        })
        .is_err());
    retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
    (b, bolt_copy)
}

fn save(state: &GameState) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("serialize the paused batch")
}

fn try_restore(value: serde_json::Value) -> Result<GameState, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(value)
        .expect("decode the paused batch")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|_| Ok(()))
}

// CR 707.10c + CR 603.3: Both walks finish before either Bear trigger is placed.
fn display_bear_batch(restore: bool) {
    let mut s = GameScenario::new();
    let [a, b] = [(); 2].map(|_| {
        s.add_real_card(
            P0,
            "Phantasmal Bear",
            Zone::Battlefield,
            crate::support::shared_card_db().unwrap(),
        )
    });
    let Board {
        mut runner,
        bolt,
        shock,
        display,
        ..
    } = build_board(s, false);
    let spells = [bolt, shock];
    for spell in spells {
        runner.cast(spell).target_player(P1).commit();
    }
    cast_display(&mut runner, display, &spells, &spells);
    let mut events = resolve_display(&mut runner, display);
    events.extend(choose_copy(&mut runner, &spells, bolt));
    let WaitingFor::CopyRetarget { copy_id: first, .. } = runner.state().waiting_for else {
        panic!("expected Bolt copy")
    };
    let choose = |id| GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    };
    events.extend(retarget(&mut runner, choose(a)));
    let WaitingFor::CopyRetarget {
        copy_id: second, ..
    } = runner.state().waiting_for
    else {
        panic!("expected Shock copy")
    };
    assert_ne!(first, second);
    assert!(copies(&runner).is_empty());
    assert!(!events.iter().any(
        |e| matches!(e, GameEvent::BecomesTarget { source_id, .. } if [first, second].contains(source_id))
    ));
    if restore {
        runner = GameRunner::from_state(try_restore(save(runner.state())).unwrap());
    }
    events.extend(retarget(&mut runner, choose(b)));
    if let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &runner.state().waiting_for
    {
        assert_eq!(triggers.len(), 2);
        events.extend(
            runner
                .act(GameAction::OrderTriggers { order: vec![0, 1] })
                .unwrap()
                .events,
        );
    }
    assert_priority(&runner);
    let stack = &runner.state().stack;
    // CR 707.10c: Publish the entire batch before announcing either copy's targets.
    let first_target = events.iter().position(
        |e| matches!(e, GameEvent::BecomesTarget { source_id, .. } if [first, second].contains(source_id))
    ).expect("a copy must announce its target");
    for (copy, bear) in [(first, a), (second, b)] {
        assert!(
            events[..first_target]
                .iter()
                .any(|e| matches!(e, GameEvent::StackPushed { object_id } if *object_id == copy)),
            "both copies must be pushed before the first targeting event, missing {copy:?}"
        );
        let targets: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::BecomesTarget {
                    source_id, target, ..
                } if *source_id == copy => Some(target.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(targets, [TargetRef::Object(bear)]);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == copy)));
        assert_eq!(stack.len(), 6);
        let entry = stack.iter().skip(2).take(2).find(|e| e.id == copy).unwrap();
        assert_eq!(
            declared_targets_in_chain(entry.ability().unwrap()),
            [TargetRef::Object(bear)]
        );
        let trigger = stack.iter().skip(4).find(|e| e.source_id == bear).unwrap();
        assert!(matches!(
            &trigger.kind,
            StackEntryKind::TriggeredAbility {
                trigger_event: Some(GameEvent::BecomesTarget { source_id, .. }),
                ..
            } if *source_id == copy
        ));
    }
}

#[test]
fn display_copy_targets_bears_at_publication() {
    display_bear_batch(false);
}

#[test]
fn display_copy_targets_bears_after_restore() {
    display_bear_batch(true);
}

fn check_staged_copy_retarget(restore: bool) {
    let (mut b, bolt_copy) = staged_counterspell_copy();
    let counter = b.counters[0];
    let WaitingFor::CopyRetarget {
        ref target_slots, ..
    } = b.runner.state().waiting_for
    else {
        panic!("expected Counterspell copy retarget before restore");
    };
    let original_alternatives = target_slots[0].legal_alternatives.clone();
    if restore {
        b.runner = GameRunner::from_state(
            try_restore(save(b.runner.state()))
                .expect("restore the pending Counterspell copy prompt"),
        );
    }
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: counter_copy,
        ref target_slots,
        can_keep_rest,
        ..
    } = b.runner.state().waiting_for
    else {
        panic!("expected Counterspell copy retarget");
    };
    let [slot] = target_slots.as_slice() else {
        panic!("Counterspell has one target");
    };
    assert_eq!(slot.current, Some(TargetRef::Object(b.divination)));
    assert_eq!(slot.legal_alternatives.len(), original_alternatives.len());
    assert!(original_alternatives
        .iter()
        .all(|target| slot.legal_alternatives.contains(target)));
    assert!(can_keep_rest);
    assert!(slot
        .legal_alternatives
        .contains(&TargetRef::Object(b.shock)));
    // CR 608.2f + CR 707.10c: neither copy is on the stack while targets are chosen.
    assert!(copies(&b.runner).is_empty());
    assert!(!slot
        .legal_alternatives
        .contains(&TargetRef::Object(bolt_copy)));
    assert!(b
        .runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bolt_copy)),
        })
        .is_err());

    let target = if restore {
        retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
        b.divination
    } else {
        retarget(
            &mut b.runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(b.shock)),
            },
        );
        b.shock
    };
    // CR 405.3: publish the complete batch in the selected bottom-to-top order.
    assert_priority(&b.runner);
    assert_eq!(
        b.runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [
            b.divination,
            b.bolt,
            b.shock,
            counter,
            bolt_copy,
            counter_copy
        ],
    );
    assert_eq!(
        copies(&b.runner),
        [
            ("Lightning Bolt", vec![TargetRef::Object(b.creature)]),
            ("Counterspell", vec![TargetRef::Object(target)]),
        ],
    );
    finish(&mut b.runner);
}

#[test]
fn counterspell_copy_cannot_target_a_sibling_bolt_copy() {
    check_staged_copy_retarget(false);
}

#[test]
fn staged_copies_survive_restoring_a_retarget_prompt() {
    check_staged_copy_retarget(true);
}

#[test]
fn magecraft_observes_the_completed_copy_batch() {
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    let archmage = scenario.add_real_card(P0, "Archmage Emeritus", Zone::Battlefield, db);
    let mut b = build_board(scenario, false);
    let is_magecraft = |entry: &engine::types::game_state::StackEntry| matches!(entry.kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == archmage);
    let library_count = |runner: &GameRunner| runner.state().players[0].library.len();

    b.runner.cast(b.bolt).target_object(b.creature).commit();
    b.runner.resolve_top();
    b.runner.cast(b.shock).target_player(P1).commit();
    b.runner.resolve_top();
    let before_display = library_count(&b.runner);
    assert_eq!(b.runner.state().stack.len(), 2);
    // Casting Display of Power is itself a Magecraft event, so its trigger
    // goes above the spell.
    begin_display(&mut b.runner, b.display, &[b.bolt, b.shock]);
    b.runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(b.bolt), TargetRef::Object(b.shock)],
        })
        .expect("announce Display of Power's targets");
    assert_priority(&b.runner);
    assert!(is_magecraft(b.runner.state().stack.last().unwrap()));
    b.runner.resolve_top();
    assert_eq!(library_count(&b.runner), before_display - 1);

    let mut staged_events = resolve_display(&mut b.runner, b.display);
    staged_events.extend(choose_copy(&mut b.runner, &[b.bolt, b.shock], b.shock));
    let pending = |runner: &GameRunner, target| {
        let WaitingFor::CopyRetarget {
            player: P0,
            copy_id,
            target_slots,
            can_keep_rest: true,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("{:?}", runner.state().waiting_for)
        };
        assert_eq!(target_slots.len(), 1);
        assert_eq!(target_slots[0].current, Some(target));
        *copy_id
    };
    let shock = pending(&b.runner, TargetRef::Player(P1));
    staged_events.extend(retarget(&mut b.runner, GameAction::KeepAllCopyTargets));
    let bolt = pending(&b.runner, TargetRef::Object(b.creature));
    // CR 707.10c + CR 603.2c: staged copies have yet to produce a copy occurrence.
    assert!(!staged_events
        .iter()
        .any(|event| matches!(event, GameEvent::SpellCopied { .. })));
    assert!(b.runner.state().deferred_triggers.is_empty());
    assert!(b.runner.state().pending_trigger.is_none());
    assert!(b.runner.state().pending_trigger_order.is_none());
    assert_eq!(b.runner.state().stack.len(), 2);
    assert!(!b.runner.state().stack.iter().any(is_magecraft));

    let publication = retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
    let copied: Vec<_> = publication
        .iter()
        .filter_map(|event| {
            let GameEvent::SpellCopied {
                object_id,
                original_id,
                ..
            } = event
            else {
                return None;
            };
            Some((*object_id, *original_id))
        })
        .collect();
    let [(shock_copy, original_shock), (bolt_copy, original_bolt)] = copied.as_slice() else {
        panic!("expected two SpellCopied events, got {copied:?}");
    };
    assert_eq!((*original_bolt, *original_shock), (b.bolt, b.shock));
    assert_eq!((*shock_copy, *bolt_copy), (shock, bolt));
    for (id, target) in [
        (shock, TargetRef::Player(P1)),
        (bolt, TargetRef::Object(b.creature)),
    ] {
        let entry = b.runner.state().stack.iter().find(|e| e.id == id).unwrap();
        assert_eq!(entry.controller, P0);
        assert_eq!(
            declared_targets_in_chain(entry.ability().unwrap()),
            [target]
        );
    }
    let first_copied = publication
        .iter()
        .position(|event| matches!(event, GameEvent::SpellCopied { .. }))
        .expect("the batch emits SpellCopied");
    for copy in [bolt_copy, shock_copy] {
        assert!(publication[..first_copied].iter().any(
            |event| matches!(event, GameEvent::StackPushed { object_id } if object_id == copy)
        ));
    }
    if let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &b.runner.state().waiting_for
    {
        assert_eq!(triggers.len(), 2);
        assert!(triggers.iter().all(|trigger| trigger.source_id == archmage));
        b.runner
            .act(GameAction::OrderTriggers { order: vec![1, 0] })
            .expect("order the two Magecraft triggers");
    }
    assert_priority(&b.runner);
    // CR 405.3 + CR 603.3: the whole copy batch is below both Magecraft triggers.
    let stack = &b.runner.state().stack;
    assert_eq!(stack.len(), 6);
    assert_eq!(
        stack
            .iter()
            .take(4)
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [b.bolt, b.shock, *shock_copy, *bolt_copy]
    );
    assert!(stack.iter().skip(4).all(is_magecraft));

    finish(&mut b.runner);
    assert_eq!(library_count(&b.runner), before_display - 3);
}

#[test]
fn conceding_during_retarget_discards_the_staged_copy_batch() {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    let archmage = scenario.add_real_card(P0, "Archmage Emeritus", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 2],
    );
    let mut b = build_board(scenario, false);
    let is_magecraft = |entry: &engine::types::game_state::StackEntry| matches!(entry.kind, StackEntryKind::TriggeredAbility { source_id, .. } if source_id == archmage);

    b.runner.act(GameAction::PassPriority).expect("pass to P1");
    b.runner.cast(bolt).target_player(P2).commit();
    b.runner.cast(shock).target_player(P2).commit();
    for _ in 0..2 {
        b.runner.act(GameAction::PassPriority).expect("pass to P0");
    }
    begin_display(&mut b.runner, b.display, &[bolt, shock]);
    b.runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(bolt), TargetRef::Object(shock)],
        })
        .expect("announce Display of Power's targets");
    assert!(is_magecraft(b.runner.state().stack.last().unwrap()));
    b.runner.resolve_top();
    assert_eq!(b.runner.state().stack.last().unwrap().id, b.display);
    b.runner.resolve_top();
    choose_copy(&mut b.runner, &[bolt, shock], bolt);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: bolt_copy,
        ..
    } = b.runner.state().waiting_for
    else {
        panic!("expected the Bolt copy's retarget prompt");
    };
    retarget(&mut b.runner, GameAction::KeepAllCopyTargets);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: shock_copy,
        ..
    } = b.runner.state().waiting_for
    else {
        panic!("expected the Shock copy's retarget prompt");
    };
    assert_ne!(bolt_copy, shock_copy);
    assert_eq!(
        b.runner
            .state()
            .active_repeat_for()
            .and_then(|frame| frame.staged_copies.as_ref())
            .map(Vec::len),
        Some(2)
    );

    // CR 800.4d + CR 707.10: neither copy can be created once P0 has left.
    let concession = b
        .runner
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes during the second retarget");
    assert!(!concession.events.iter().any(|event| match event {
        GameEvent::SpellCopied { controller: P0, .. } => true,
        GameEvent::StackPushed { object_id } => [bolt_copy, shock_copy].contains(object_id),
        GameEvent::AbilityTriggered { source_id, .. } => *source_id == archmage,
        _ => false,
    }));
    let state = b.runner.state();
    assert_eq!(
        state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [bolt, shock]
    );
    assert!(state.deferred_triggers.is_empty());
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_trigger_order.is_none());
    assert!(state.resolution_stack.is_empty());
    assert!([bolt_copy, shock_copy]
        .iter()
        .all(|id| !state.objects.contains_key(id)));
    // CR 800.4j: P1 is next in turn order after the departed active player.
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
}

fn commandeered_display(
    staff_controller: Option<PlayerId>,
    player_count: u8,
    include_shock: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(player_count, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let display = scenario.add_real_card(P0, "Display of Power", Zone::Hand, db);
    let commandeer = scenario.add_real_card(P1, "Commandeer", Zone::Hand, db);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    let shock = scenario.add_real_card(P2, "Shock", Zone::Hand, db);
    if let Some(controller) = staff_controller {
        scenario.add_real_card(controller, "Twinning Staff", Zone::Battlefield, db);
    }
    for (player, color, count) in [
        (P0, ManaType::Red, 3),
        (P1, ManaType::Blue, 7),
        (P2, ManaType::Red, 2),
    ] {
        scenario.with_mana_pool(
            player,
            vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count],
        );
    }
    let mut runner = scenario.build();

    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass to P2");
    }
    runner.cast(bolt).target_player(P0).commit();
    let mut sources = vec![bolt];
    if include_shock {
        runner.cast(shock).target_player(P0).commit();
        sources.push(shock);
    }
    for _ in 2..player_count {
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward P0");
    }
    cast_display(&mut runner, display, &sources, &sources);
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.cast(commandeer).target_object(display).commit();
    for _ in 0..(2 * player_count + 2) {
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass to resolve");
            }
            WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("P1 keeps Display of Power's targets");
            }
            _ => break,
        }
    }
    assert_eq!(runner.state().objects[&display].controller, P1);
    if include_shock {
        let WaitingFor::MemberOrderChoice {
            player: P1,
            choices,
            purpose: MemberOrderPurpose::SpellCopies,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected P1 to order the stolen spell's copies");
        };
        assert_eq!(choices.len(), 2);
        assert!(choices.contains(&bolt) && choices.contains(&shock));
    }
    (runner, display, bolt, shock)
}

#[test]
fn commandeered_display_resumes_its_copy_batch_under_the_restored_controller() {
    const P2: PlayerId = PlayerId(2);
    let (mut runner, display, bolt, _) = commandeered_display(None, 3, false);
    let WaitingFor::CopyRetarget {
        player: P1,
        copy_id: abandoned_copy,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected P1 to retarget the first Bolt copy");
    };

    let mut events = runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes during the first retarget")
        .events;
    // CR 800.4a + CR 608.2c: Display reverts to P0, who follows its remaining instruction.
    assert_eq!(runner.state().objects[&display].controller, P0);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: bolt_copy,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected P0 to retarget a fresh Bolt copy, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ne!(bolt_copy, abandoned_copy);
    events.extend(retarget(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        },
    ));

    // CR 800.4d + CR 707.10: the restored controller's completed copy publishes.
    assert_eq!(published_spell_copies(&events), [(P0, bolt_copy, bolt)]);
    assert!(!events.iter().any(|event| matches!(
        event, GameEvent::StackPushed { object_id } if *object_id == abandoned_copy
    )));
    let state = runner.state();
    assert!(!state.objects.contains_key(&abandoned_copy));
    assert_eq!(state.objects[&bolt_copy].owner, P0);
    assert_eq!(state.objects[&display].zone, Zone::Graveyard);
    assert_eq!(
        state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [bolt, bolt_copy]
    );
    assert_eq!(
        copies(&runner),
        [("Lightning Bolt", vec![TargetRef::Player(P2)])]
    );
    assert!(state.resolution_stack.is_empty());
    // CR 117.3b: the active player receives priority after Display resolves.
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn commandeered_display_copies_departed_bolt_after_the_temporary_copier_concedes() {
    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    let (mut runner, display, bolt, _) = commandeered_display(None, 4, false);
    let WaitingFor::CopyRetarget {
        player: P1,
        copy_id: abandoned_copy,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected P1 to retarget the Bolt copy");
    };

    let mut events = runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("Bolt's owner concedes")
        .events;
    assert!(!runner.state().stack.iter().any(|entry| entry.id == bolt));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P1, copy_id, .. } if copy_id == abandoned_copy
    ));

    let saved = save(runner.state());
    let mut malformed = saved.clone();
    let sources = malformed["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .expect("serialized resolution frames")
        .iter_mut()
        .find_map(|frame| frame["data"]["spell_copy_sources"].as_array_mut())
        .expect("serialized spell-copy source snapshots");
    let snapshot = sources
        .iter_mut()
        .find(|snapshot| snapshot["entry"]["id"] == serde_json::json!(bolt))
        .expect("Bolt snapshot");
    snapshot["object"]["id"] = serde_json::json!(display);
    let Err(error) = serde_json::from_value::<PersistedGameState>(malformed) else {
        panic!("reject the mismatched Bolt snapshot while decoding the save");
    };
    assert!(
        error
            .to_string()
            .contains("invalid staged spell-copy source snapshot"),
        "{error}"
    );

    let mut runner = GameRunner::from_state(try_restore(saved).expect("restore P1's retarget"));
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("Display's temporary controller concedes at the same prompt")
            .events,
    );
    assert_eq!(runner.state().objects[&display].controller, P0);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: bolt_copy,
        ..
    } = runner.state().waiting_for
    else {
        panic!(
            "expected P0 to retarget a fresh copy of the departed Bolt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_ne!(bolt_copy, abandoned_copy);
    events.extend(retarget(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P3)),
        },
    ));

    assert_eq!(published_spell_copies(&events), [(P0, bolt_copy, bolt)]);
    assert!(!events.iter().any(|event| matches!(
        event, GameEvent::StackPushed { object_id } if *object_id == abandoned_copy
    )));
    let state = runner.state();
    assert!(!state.objects.contains_key(&abandoned_copy));
    assert_eq!(state.objects[&bolt_copy].owner, P0);
    assert_eq!(state.objects[&display].zone, Zone::Graveyard);
    assert_eq!(
        state.stack.iter().map(|entry| entry.id).collect::<Vec<_>>(),
        [bolt_copy]
    );
    assert_eq!(
        copies(&runner),
        [("Lightning Bolt", vec![TargetRef::Player(P3)])]
    );
    assert!(state.resolution_stack.is_empty());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn display_finishes_when_both_sources_leave_at_the_copy_order_prompt() {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    let shock = scenario.add_real_card(P2, "Shock", Zone::Hand, db);
    for (player, mana) in [(P0, 3), (P2, 2)] {
        scenario.with_mana_pool(
            player,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); mana],
        );
    }
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.cast(bolt).target_player(P0).commit();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(&mut runner, display, &[bolt, shock], &[bolt, shock]);
    runner.resolve_top();
    let WaitingFor::MemberOrderChoice {
        player: P0,
        choices,
        purpose: MemberOrderPurpose::SpellCopies,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0 to order copies of Bolt and Shock");
    };
    assert_eq!(choices.len(), 2);
    assert!(choices.contains(&bolt) && choices.contains(&shock));

    // CR 800.4a + CR 608.2d: neither departed spell can be offered as a copy source.
    let events = runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes at the copy-order prompt")
        .events;
    assert!(published_spell_copies(&events).is_empty());
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.objects[&display].zone, Zone::Graveyard);
    assert!(state.resolution_stack.is_empty());
    assert_priority(&runner);
}

#[test]
fn display_finishes_both_staff_copies_when_the_source_owner_concedes() {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    // Display is parsed from its printed text because the shared fixture predates
    // the member-driven CopySpell representation.
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    for (player, mana) in [(P0, 3), (P2, 1)] {
        scenario.with_mana_pool(
            player,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); mana],
        );
    }
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.cast(bolt).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(&mut runner, display, &[bolt], &[bolt]);
    runner.resolve_top();
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: first,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the first Bolt retarget prompt");
    };
    assert!(copies(&runner).is_empty());

    let departure = runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes at the first retarget prompt");
    assert!(published_spell_copies(&departure.events).is_empty());
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, copy_id, .. } if copy_id == first
    ));

    let mut runner = GameRunner::from_state(
        try_restore(save(runner.state())).expect("restore the retarget after Bolt leaves"),
    );
    let first_answer = retarget(&mut runner, GameAction::KeepAllCopyTargets);
    assert!(published_spell_copies(&first_answer).is_empty());
    assert!(runner.state().stack.is_empty());
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: second,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the Staff's additional Bolt retarget prompt");
    };
    assert_ne!(first, second);

    let publication = retarget(&mut runner, GameAction::KeepAllCopyTargets);
    assert_eq!(
        published_spell_copies(&publication),
        vec![(P0, first, bolt), (P0, second, bolt)]
    );
    let first_copy_event = publication
        .iter()
        .position(|event| matches!(event, GameEvent::SpellCopied { .. }))
        .expect("the batch emits SpellCopied");
    for copy_id in [first, second] {
        assert!(publication[..first_copy_event].iter().any(
            |event| matches!(event, GameEvent::StackPushed { object_id } if *object_id == copy_id)
        ));
        assert_eq!(runner.state().objects[&copy_id].owner, P0);
    }
    assert_eq!(
        copies(&runner),
        vec![("Lightning Bolt", vec![TargetRef::Player(P0)]); 2]
    );
    assert_eq!(runner.state().objects[&display].zone, Zone::Graveyard);
    assert!(runner.state().resolution_stack.is_empty());
    assert_priority(&runner);
}

fn check_display_copy_counts_after_copier_leaves(
    staff_controller: PlayerId,
    copies_per_spell: usize,
) {
    let (runner, display, bolt, shock) = commandeered_display(Some(staff_controller), 3, true);
    assert_eq!(
        runner
            .state()
            .active_repeat_for()
            .and_then(|frame| frame.staged_copies.as_ref())
            .map(Vec::len),
        Some(0)
    );
    let runner = GameRunner::from_state(
        try_restore(save(runner.state())).expect("restore the initial copy-order prompt"),
    );
    finish_display_copy_counts_after_copier_leaves(runner, display, bolt, shock, copies_per_spell);
}

fn finish_display_copy_counts_after_copier_leaves(
    mut runner: GameRunner,
    display: ObjectId,
    bolt: ObjectId,
    shock: ObjectId,
    copies_per_spell: usize,
) {
    let mut events = runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("P1 chooses Lightning Bolt first")
        .events;
    let WaitingFor::CopyRetarget {
        player: P1,
        copy_id: abandoned,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected P1's staged Bolt copy");
    };
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("P1 concedes during the Bolt retarget")
            .events,
    );
    assert_eq!(runner.state().objects[&display].controller, P0);
    let mut runner = GameRunner::from_state(
        try_restore(save(runner.state())).expect("restore the rebuilt copy-order prompt"),
    );

    for _ in 0..copies_per_spell {
        events.extend(choose_copy(&mut runner, &[bolt, shock], bolt));
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }
    for _ in 0..copies_per_spell {
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }

    let published: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCopied {
                controller,
                original_id,
                ..
            } => Some((*controller, *original_id)),
            _ => None,
        })
        .collect();
    let expected: Vec<_> = [bolt, shock]
        .into_iter()
        .flat_map(|spell| std::iter::repeat_n((P0, spell), copies_per_spell))
        .collect();
    assert_eq!(published, expected);
    assert!(!runner.state().objects.contains_key(&abandoned));
    let expected_copies: Vec<_> = ["Lightning Bolt", "Shock"]
        .into_iter()
        .flat_map(|name| std::iter::repeat_n((name, vec![TargetRef::Player(P0)]), copies_per_spell))
        .collect();
    assert_eq!(copies(&runner), expected_copies);
    assert_eq!(runner.state().objects[&display].zone, Zone::Graveyard);
    assert!(runner.state().resolution_stack.is_empty());
    assert_priority(&runner);
}

#[test]
fn commandeered_display_uses_the_restored_copiers_twinning_staff() {
    check_display_copy_counts_after_copier_leaves(P0, 2);
}

#[test]
fn commandeered_display_drops_the_departed_copiers_twinning_staff_bonus() {
    check_display_copy_counts_after_copier_leaves(P1, 1);
}

#[test]
fn restore_rejects_staged_copy_identity_collisions() {
    let mut b = board(false);
    cast_originals(&mut b);
    b.runner
        .act(GameAction::ActivateAbility {
            source_id: b.bell,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Ghoulcaller's Bell");
    let bell_ability = b
        .runner
        .state()
        .stack
        .back()
        .expect("Bell ability on stack")
        .id;

    let (b, bolt_copy) = stage_counterspell_copy(b);
    let state = b.runner.state();
    assert!(state.stack.iter().any(|entry| {
        entry.id == bell_ability && matches!(entry.kind, StackEntryKind::ActivatedAbility { .. })
    }));
    assert!(!state.objects.contains_key(&bell_ability));
    let WaitingFor::CopyRetarget {
        copy_id: counter_copy,
        ..
    } = state.waiting_for
    else {
        panic!("expected Counterspell copy retarget");
    };
    let saved = save(state);
    let next_id = ObjectId(
        saved["state"]["next_object_id"]
            .as_u64()
            .expect("serialized next object id"),
    );
    for (case, entry_id, object_id) in [
        ("live object", b.creature, b.creature),
        ("staged sibling", counter_copy, counter_copy),
        ("stack-only ability", bell_ability, bell_ability),
        ("allocator boundary", next_id, next_id),
        ("object payload mismatch", bolt_copy, counter_copy),
    ] {
        let mut malformed = saved.clone();
        let copies = malformed["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("serialized resolution frames")
            .iter_mut()
            .find_map(|frame| frame["data"]["staged_copies"].as_array_mut())
            .expect("serialized staged copies");
        assert_eq!(copies.len(), 2);
        assert_eq!(copies[0]["entry"]["id"], serde_json::json!(bolt_copy));
        assert_eq!(copies[1]["entry"]["id"], serde_json::json!(counter_copy));
        copies[0]["entry"]["id"] = serde_json::json!(entry_id);
        copies[0]["object"]["id"] = serde_json::json!(object_id);
        assert!(
            matches!(
                try_restore(malformed),
                Err(PersistedRestoreError::InvalidStagedCopyIdentity { copy_id })
                    if copy_id == entry_id
            ),
            "{case}"
        );
    }
}

#[test]
fn restore_rejects_impossible_staged_spell_copy_base_count() {
    let (runner, display, bolt, shock) = commandeered_display(Some(P1), 3, true);
    let saved = save(runner.state());
    let mut malformed = saved.clone();
    let base_counts = malformed["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .expect("serialized resolution frames")
        .iter_mut()
        .find_map(|frame| frame["data"]["spell_copy_base_counts"].as_array_mut())
        .expect("serialized spell-copy base counts");
    assert_eq!(base_counts.len(), 2);
    assert_eq!(base_counts[0][1], serde_json::json!(1));
    base_counts[0][1] = serde_json::json!(usize::MAX);
    let Err(error) = serde_json::from_value::<PersistedGameState>(malformed) else {
        panic!("reject the impossible copy count while decoding the save");
    };
    assert!(
        error
            .to_string()
            .contains("invalid staged spell-copy base counts"),
        "{error}"
    );

    let mut malformed = saved.clone();
    let repeat = malformed["state"]["resolution_frames"]["frames"]
        .as_array_mut()
        .expect("serialized resolution frames")
        .iter_mut()
        .find(|frame| frame["data"]["spell_copy_base_counts"].is_array())
        .expect("serialized copy-count frame");
    repeat["data"]["next_iteration"] = serde_json::json!(usize::MAX);
    let Err(error) = serde_json::from_value::<PersistedGameState>(malformed) else {
        panic!("reject a started prefix beyond the end of the batch");
    };
    assert!(error
        .to_string()
        .contains("invalid staged spell-copy batch cursor or template"));

    let runner = GameRunner::from_state(try_restore(saved).expect("restore the original save"));
    finish_display_copy_counts_after_copier_leaves(runner, display, bolt, shock, 1);
}

#[test]
fn display_reopens_a_retarget_slot_when_its_chosen_player_concedes() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let electrolyze = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Electrolyze",
            true,
            "Electrolyze deals 2 damage divided as you choose among one or two targets.\nDraw a card.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P1, "Shock", true, "Shock deals 2 damage to any target.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
        scenario.add_basic_land(P1, ManaColor::Red);
    }
    scenario.add_basic_land(P1, ManaColor::Blue);
    let mut runner = scenario.build();

    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .commit();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(
        &mut runner,
        display,
        &[electrolyze, shock],
        &[shock, electrolyze],
    );
    runner.resolve_top();
    choose_copy(&mut runner, &[electrolyze, shock], electrolyze);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget {
            player: P0,
            current_slot: 0,
            ..
        }
    ));
    retarget(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        },
    );
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        current_slot: 1,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected Electrolyze's second retarget slot");
    };

    // CR 104.3a + CR 115.7d + CR 115.7e: P2 can concede mid-choice, and
    // the now-illegal change must be re-asked before checking the final targets.
    runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget {
            player: P0, copy_id: reopened, current_slot: 0, can_keep_rest: true, ..
        } if reopened == copy_id
    ));
    assert!(copies(&runner).is_empty());
    retarget(&mut runner, GameAction::KeepAllCopyTargets);
    let published = retarget(&mut runner, GameAction::KeepAllCopyTargets);
    assert_eq!(
        published
            .iter()
            .filter_map(|event| match event {
                GameEvent::SpellCopied {
                    controller: P0,
                    original_id,
                    ..
                } => Some(*original_id),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [electrolyze, shock]
    );
    assert_eq!(
        copies(&runner),
        [
            (
                "Electrolyze",
                vec![TargetRef::Player(P0), TargetRef::Player(P1)]
            ),
            ("Shock", vec![TargetRef::Player(P0)]),
        ]
    );
    assert!(runner.state().resolution_stack.is_empty());
    assert_priority(&runner);
}

#[test]
fn display_recounts_copies_when_a_concession_returns_twinning_staff() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::End);
    scenario.add_card_to_library_top(P1, "Island");
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let staff = scenario.add_real_card(P0, "Twinning Staff", Zone::Battlefield, db);
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    let bolt = scenario
        .add_spell_to_hand_from_oracle(
            P2,
            "Lightning Bolt",
            true,
            "Lightning Bolt deals 3 damage to any target.",
        )
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P2, "Shock", true, "Shock deals 2 damage to any target.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 0,
        })
        .id();
    let steal = scenario.add_real_card(P1, "Steal Artifact", Zone::Hand, db);
    for (player, color, count) in [
        (P0, ManaColor::Red, 3),
        (P1, ManaColor::Blue, 4),
        (P2, ManaColor::Red, 2),
    ] {
        for _ in 0..count {
            scenario.add_basic_land(player, color);
        }
    }
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(steal).target_object(staff).resolve();
    assert_eq!(runner.state().objects[&staff].controller, P1);
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.cast(bolt).target_player(P0).commit();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(&mut runner, display, &[bolt, shock], &[shock, bolt]);
    runner.resolve_top();
    let WaitingFor::MemberOrderChoice {
        player: P0,
        choices,
        purpose: MemberOrderPurpose::SpellCopies,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0's initial copy order prompt");
    };
    assert_eq!(choices.len(), 2);
    assert!(choices.contains(&bolt) && choices.contains(&shock));
    assert_eq!(
        runner
            .state()
            .active_repeat_for()
            .and_then(|frame| frame.staged_copies.as_ref())
            .map(Vec::len),
        Some(0)
    );

    // CR 800.4a + CR 614.1 + CR 707.10: the returning Staff affects the
    // still-unstarted copies.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert_eq!(runner.state().objects[&staff].controller, P0);
    let mut events = Vec::new();
    for _ in 0..2 {
        events.extend(choose_copy(&mut runner, &[bolt, shock], bolt));
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }
    for _ in 0..2 {
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }
    assert_eq!(
        events
            .iter()
            .filter_map(|event| match event {
                GameEvent::SpellCopied {
                    controller: P0,
                    original_id,
                    ..
                } => Some(*original_id),
                _ => None,
            })
            .collect::<Vec<_>>(),
        [bolt, bolt, shock, shock]
    );
    assert_eq!(
        copies(&runner),
        [
            ("Lightning Bolt", vec![TargetRef::Player(P0)]),
            ("Lightning Bolt", vec![TargetRef::Player(P0)]),
            ("Shock", vec![TargetRef::Player(P0)]),
            ("Shock", vec![TargetRef::Player(P0)]),
        ]
    );
    assert!(runner.state().resolution_stack.is_empty());
    assert_priority(&runner);
}

fn published_spell_copies(events: &[GameEvent]) -> Vec<(PlayerId, ObjectId, ObjectId)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCopied {
                controller,
                object_id,
                original_id,
                ..
            } => Some((*controller, *object_id, *original_id)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_later_concession_preserves_the_restored_copiers_unpublished_batch() {
    const P3: PlayerId = PlayerId(3);
    let (mut runner, display, bolt, shock) = commandeered_display(Some(P0), 4, true);
    let mut events = runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("P1 chooses Lightning Bolt first")
        .events;
    let WaitingFor::CopyRetarget {
        player: P1,
        copy_id: abandoned,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected P1's staged Bolt copy");
    };

    events.extend(
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("P1 concedes after staging the Bolt copy")
            .events,
    );
    assert_eq!(runner.state().objects[&display].controller, P0);
    events.extend(choose_copy(&mut runner, &[bolt, shock], bolt));
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: first_bolt,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected P0 to retarget the first Bolt copy");
    };
    assert_ne!(first_bolt, abandoned);
    assert!(copies(&runner).is_empty());

    let mut runner = GameRunner::from_state(
        try_restore(save(runner.state()))
            .expect("restore P0's parked retarget prompt after handoff"),
    );
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P3 })
            .expect("P3 concedes during the restored controller's Bolt retarget")
            .events,
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, copy_id, .. } if copy_id == first_bolt
    ));

    // CR 614.1 + CR 707.10: P0's Staff supplies one additional copy of each spell.
    events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    events.extend(choose_copy(&mut runner, &[bolt, shock], bolt));
    for _ in 0..3 {
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }
    let published = published_spell_copies(&events);
    assert_eq!(published.first(), Some(&(P0, first_bolt, bolt)));
    assert_eq!(
        published
            .iter()
            .map(|&(player, _, source)| (player, source))
            .collect::<Vec<_>>(),
        [(P0, bolt), (P0, bolt), (P0, shock), (P0, shock)]
    );
    assert!(!runner.state().objects.contains_key(&abandoned));
    assert!(runner.state().resolution_stack.is_empty());
    assert_priority(&runner);
}

fn check_losing_borrowed_staff(bonus_started: bool) {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario.add_real_card(P1, "Twinning Staff", Zone::Battlefield, db);
    let steal = scenario.add_real_card(P0, "Steal Artifact", Zone::Hand, db);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    let shock = scenario.add_real_card(P2, "Shock", Zone::Hand, db);
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    for (player, color, count) in [(P0, ManaType::Blue, 4), (P2, ManaType::Red, 2)] {
        scenario.with_mana_pool(
            player,
            vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count],
        );
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    runner.cast(steal).target_object(staff).resolve();
    assert_eq!(runner.state().objects[&staff].controller, P0);
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.cast(bolt).target_player(P0).commit();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(&mut runner, display, &[bolt, shock], &[bolt, shock]);
    runner.resolve_top();

    let mut events = choose_copy(&mut runner, &[bolt, shock], bolt);
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: first_bolt,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the first Bolt retarget");
    };
    let bonus_bolt = if bonus_started {
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
        events.extend(choose_copy(&mut runner, &[bolt, shock], bolt));
        let WaitingFor::CopyRetarget {
            player: P0,
            copy_id: bonus_bolt,
            ..
        } = runner.state().waiting_for
        else {
            panic!("expected the bonus Bolt retarget before the Staff left");
        };
        assert_ne!(bonus_bolt, first_bolt);
        Some(bonus_bolt)
    } else {
        None
    };

    // CR 800.4a + CR 614.1 + CR 707.10c: losing the Staff before publication
    // removes the bonus copy even while its retarget prompt is open.
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("the Staff's owner concedes")
            .events,
    );
    assert!(!runner.state().battlefield.contains(&staff));
    assert!(copies(&runner).is_empty());

    let saved = save(runner.state());
    let staged = saved["state"]["resolution_frames"]["frames"]
        .as_array()
        .expect("serialized resolution frames")
        .iter()
        .find_map(|frame| frame["data"]["staged_copies"].as_array())
        .expect("staged copy batch after Staff loss");
    if let Some(discarded) = bonus_bolt {
        assert!(!runner.state().objects.contains_key(&discarded));
        assert!(staged
            .iter()
            .all(|copy| copy["entry"]["id"] != serde_json::json!(discarded)));
        assert_eq!(staged.len(), 2);
        let mut malformed = saved.clone();
        let staged = malformed["state"]["resolution_frames"]["frames"]
            .as_array_mut()
            .expect("serialized resolution frames")
            .iter_mut()
            .find_map(|frame| frame["data"]["staged_copies"].as_array_mut())
            .expect("serialized recounted batch");
        staged[1]["original_id"] = serde_json::json!(bolt);
        let Err(error) = serde_json::from_value::<PersistedGameState>(malformed) else {
            panic!("reject more staged Bolt copies than started Bolt iterations");
        };
        assert!(error
            .to_string()
            .contains("staged spell copy has no current started iteration"));
    } else {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, copy_id, .. } if copy_id == first_bolt
        ));
    }
    let mut runner = GameRunner::from_state(try_restore(saved).expect("restore recounted batch"));
    if bonus_bolt.is_none() {
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: shock_copy,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the single Shock retarget after losing the Staff");
    };
    assert_ne!(Some(shock_copy), bonus_bolt);
    events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    assert_eq!(
        published_spell_copies(&events),
        [(P0, first_bolt, bolt), (P0, shock_copy, shock)]
    );
    assert_eq!(copies(&runner).len(), 2);
    assert!(runner.state().resolution_stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn losing_borrowed_staff_removes_an_unstarted_bonus_copy() {
    check_losing_borrowed_staff(false);
}

#[test]
fn losing_borrowed_staff_discards_a_staged_bonus_copy_and_closes_its_prompt() {
    check_losing_borrowed_staff(true);
}

fn check_bolt_and_borrowed_staff_leave_together(bonus_started: bool) {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario.add_real_card(P2, "Twinning Staff", Zone::Battlefield, db);
    let steal = scenario.add_real_card(P0, "Steal Artifact", Zone::Hand, db);
    let bolt = scenario.add_real_card(P2, "Lightning Bolt", Zone::Hand, db);
    let display = spell(
        &mut scenario,
        "Display of Power",
        true,
        DISPLAY,
        1,
        vec![ManaCostShard::Red; 2],
    );
    for (player, color, count) in [(P0, ManaType::Blue, 4), (P2, ManaType::Red, 1)] {
        scenario.with_mana_pool(
            player,
            vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count],
        );
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let mut runner = scenario.build();
    runner.cast(steal).target_object(staff).resolve();
    assert_eq!(runner.state().objects[&staff].controller, P0);
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.act(GameAction::PassPriority).expect("pass to P2");
    runner.cast(bolt).target_player(P0).commit();
    runner.act(GameAction::PassPriority).expect("pass to P0");
    cast_display(&mut runner, display, &[bolt], &[bolt]);
    runner.resolve_top();

    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id: first,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the first Bolt retarget");
    };
    let bonus = if bonus_started {
        let events = retarget(&mut runner, GameAction::KeepAllCopyTargets);
        assert!(published_spell_copies(&events).is_empty());
        let WaitingFor::CopyRetarget {
            player: P0,
            copy_id: bonus,
            ..
        } = runner.state().waiting_for
        else {
            panic!("expected the bonus Bolt retarget");
        };
        assert_ne!(first, bonus);
        Some(bonus)
    } else {
        None
    };

    let mut events = runner
        .act(GameAction::Concede { player_id: P2 })
        .expect("the owner of Bolt and Staff concedes")
        .events;
    assert!(!runner.state().battlefield.contains(&staff));
    assert!(runner.state().stack.iter().all(|entry| entry.id != bolt));
    if let Some(bonus) = bonus {
        assert!(!runner.state().objects.contains_key(&bonus));
    } else {
        assert!(published_spell_copies(&events).is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, copy_id, .. } if copy_id == first
        ));
        events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    }

    assert_eq!(published_spell_copies(&events), [(P0, first, bolt)]);
    assert_eq!(
        copies(&runner),
        [("Lightning Bolt", vec![TargetRef::Player(P0)])]
    );
    assert_eq!(runner.state().objects[&display].zone, Zone::Graveyard);
    assert!(runner.state().resolution_stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

#[test]
fn display_publishes_one_copy_when_bolt_and_staff_leave_at_the_first_retarget() {
    check_bolt_and_borrowed_staff_leave_together(false);
}

#[test]
fn display_publishes_one_copy_when_bolt_and_staff_leave_at_the_bonus_retarget() {
    check_bolt_and_borrowed_staff_leave_together(true);
}

#[test]
fn twincast_reopens_a_retarget_slot_on_the_same_live_copy_after_concession() {
    const P2: PlayerId = PlayerId(2);
    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let electrolyze = scenario.add_real_card(P0, "Electrolyze", Zone::Hand, db);
    let twincast = scenario.add_real_card(P0, "Twincast", Zone::Hand, db);
    // One more than both costs need, so Electrolyze's generic can't strand Twincast's {U}{U}.
    for color in [
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Red,
        ManaColor::Red,
    ] {
        scenario.add_basic_land(P0, color);
    }
    let mut runner = scenario.build();
    runner
        .cast(electrolyze)
        .target_players(&[P0, P1])
        .distribute_among(&[(TargetRef::Player(P0), 1), (TargetRef::Player(P1), 1)])
        .commit();
    runner.cast(twincast).target_object(electrolyze).commit();

    let mut events = Vec::new();
    for _ in 0..3 {
        events.extend(
            runner
                .act(GameAction::PassPriority)
                .expect("pass to resolve Twincast")
                .events,
        );
    }
    let WaitingFor::CopyRetarget {
        player: P0,
        copy_id,
        current_slot: 0,
        ..
    } = runner.state().waiting_for
    else {
        panic!("expected the live Electrolyze copy's first retarget slot");
    };
    assert!(runner.state().stack.iter().any(|entry| entry.id == copy_id));
    events.extend(retarget(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P2)),
        },
    ));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, copy_id: second_slot, current_slot: 1, .. }
            if second_slot == copy_id
    ));

    // CR 104.3a + CR 115.7d + CR 115.7e: replay reopens the invalidated choice.
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P2 })
            .expect("P2 concedes")
            .events,
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CopyRetarget { player: P0, copy_id: reopened, current_slot: 0, can_keep_rest: true, .. }
            if reopened == copy_id
    ));
    events.extend(retarget(&mut runner, GameAction::KeepAllCopyTargets));
    assert_eq!(
        published_spell_copies(&events),
        [(P0, copy_id, electrolyze)]
    );
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        [electrolyze, copy_id]
    );
    assert_eq!(
        copies(&runner),
        [(
            "Electrolyze",
            vec![TargetRef::Player(P0), TargetRef::Player(P1)]
        )]
    );
    assert!(runner.state().resolution_stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

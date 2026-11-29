use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, MemberOrderPurpose, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;

const DISPLAY: &str = "This spell can't be copied.\nCopy any number of target instant and/or sorcery spells. You may choose new targets for the copies.";
const STAFF: &str = "If you would copy a spell one or more times, instead copy it that many times plus an additional time. You may choose new targets for the additional copy.\n{7}, {T}: Copy target instant or sorcery spell you control. You may choose new targets for the copy.";

struct Board {
    runner: GameRunner,
    display: ObjectId,
    other_display: ObjectId,
    divination: ObjectId,
    bolt: ObjectId,
    shock: ObjectId,
    creature: ObjectId,
    counters: [ObjectId; 2],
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
    let mut scenario = GameScenario::new();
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
    let creature = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    if with_staff {
        scenario.add_artifact_from_oracle(P0, "Twinning Staff", STAFF);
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
        counters,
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

fn resolve_display(runner: &mut GameRunner, display: ObjectId) {
    for _ in 0..2 {
        assert_priority(runner);
        assert_eq!(
            runner.state().stack.last().map(|entry| entry.id),
            Some(display)
        );
        runner
            .act(GameAction::PassPriority)
            .expect("pass to resolve Display of Power");
    }
}

fn choose_copy(runner: &mut GameRunner, sources: &[ObjectId], selected: ObjectId) {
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
        .expect("choose next copy");
}

fn retarget(runner: &mut GameRunner, action: GameAction) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CopyRetarget { player: P0, .. }
        ),
        "expected copy retarget choice, got {:?}",
        runner.state().waiting_for
    );
    runner.act(action).expect("choose copy targets");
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
    finish(&mut b.runner);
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

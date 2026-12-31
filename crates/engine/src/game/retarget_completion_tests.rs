//! CR 115.7d + CR 115.7e + CR 115.3 + CR 707.10c: the completion search
//! against THE validator. Every prompt below is built fresh at its prefix by
//! the production walk (`copy_choice::walk_step`) and compared with a brute
//! force over every complete pick vector, each judged by
//! `engine::validate_retarget_submission`.

use crate::game::object_reads::Reader;
use std::collections::BTreeSet;

use super::*;
use crate::game::effects::copy_choice::{walk_of, walk_step, CopyWalk, CopyWalkStep};
use crate::game::scenario::{GameRunner, GameScenario, P0, P1};
use crate::parser::oracle::parse_oracle_text;
use crate::types::ability::{
    AbilityDefinition, AbilityKind, Comparator, Effect, ObjectScope, QuantityRef, SharedQuality,
    SharedQualityRelation,
};
use crate::types::actions::GameAction;
use crate::types::counter::CounterType;
use crate::types::game_state::WaitingFor;
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaCost;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;

const TWINCAST: &str =
    "Copy target instant or sorcery spell. You may choose new targets for the copy.";
const FIERY_ANNIHILATION: &str = "Fiery Annihilation deals 5 damage to target creature. Exile up to one target Equipment attached to that creature. If that creature would die this turn, exile it instead.";

fn free_spell(s: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    s.add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn equipment(s: &mut GameScenario, name: &str) -> ObjectId {
    s.add_artifact_from_oracle(P1, name, "Equipped creature gets +1/+0.")
        .with_subtypes(vec!["Equipment"])
        .id()
}

fn drive_to_copy_walk(r: &mut GameRunner) {
    for _ in 0..24 {
        match r.state().waiting_for {
            WaitingFor::CopyRetarget { .. } => return,
            WaitingFor::OptionalEffectChoice { .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept");
            }
            _ => {
                r.act(GameAction::PassPriority).expect("pass");
            }
        }
    }
    panic!("no copy walk opened");
}

/// Cast `spell` at `targets`, then Twincast it, and open the copy's walk.
fn copy_walk_board(
    mut r: GameRunner,
    spell: ObjectId,
    targets: &[ObjectId],
    twincast: ObjectId,
) -> GameRunner {
    r.cast(spell).target_objects(targets).commit();
    r.cast(twincast).target_object(spell).commit();
    drive_to_copy_walk(&mut r);
    r
}

fn search_of<'s>(state: &'s GameState, walk: &CopyWalk) -> RetargetSearch<'s> {
    let index = state
        .stack
        .iter()
        .position(|entry| entry.id == walk.copy_id)
        .expect("the copy is on the stack");
    RetargetSearch::for_stack_entry(state, index).expect("the copy has addressed positions")
}

/// Brute force: some complete vector extending `prefix` is accepted by the
/// validator. Every remaining position ranges over keep and its whole pool.
fn brute_feasible(search: &RetargetSearch<'_>, prefix: &[RetargetPick]) -> bool {
    fn extend(search: &RetargetSearch<'_>, picks: &mut Vec<RetargetPick>) -> bool {
        if picks.len() == search.len() {
            return search.validate(picks).is_ok();
        }
        let position = picks.len();
        let domain: Vec<RetargetPick> = std::iter::once(None)
            .chain(search.slot_pools()[position].iter().cloned().map(Some))
            .collect();
        for pick in domain {
            picks.push(pick);
            if extend(search, picks) {
                return true;
            }
            picks.pop();
        }
        false
    }
    extend(search, &mut prefix.to_vec())
}

/// Walk every prefix the production prompt offers, rebuilding the prompt and
/// a fresh search at each, and compare its answers with the brute force.
/// Returns the number of prefixes checked.
fn assert_walk_matches_brute_force(state: &mut GameState) -> usize {
    let (walk, _) = walk_of(&state.waiting_for).expect("a normalized copy walk");
    fn explore(state: &mut GameState, walk: &CopyWalk, prefix: Vec<RetargetPick>) -> usize {
        // Borrow-only adaptation for `walk_step(&mut)`: the length guard reads
        // through a temporary (its borrow ends at once), the prompt builds
        // under `&mut`, and the search below reborrows immutably afterwards.
        // No assertion changed.
        if prefix.len() == search_of(state, walk).len() {
            return 0;
        }
        let Some(CopyWalkStep::Prompt(prompt)) =
            walk_step(&mut *state, walk, prefix.clone()).expect("the walk steps")
        else {
            panic!("an undecided prefix prompts");
        };
        let search = search_of(state, walk);
        let WaitingFor::CopyRetarget {
            target_slots,
            current_slot,
            can_keep_rest,
            ..
        } = *prompt
        else {
            panic!("a copy walk prompt");
        };
        let position = prefix.len();
        assert_eq!(current_slot, position, "the cursor is the prefix length");
        let keep_is_distinct =
            retarget_keep_is_distinct(state, search.entry.ability().unwrap(), search.slots())
                [position];
        let with = |pick: RetargetPick| {
            let mut extended = prefix.clone();
            extended.push(pick);
            extended
        };
        let brute_keep = brute_feasible(&search, &with(None));
        let brute_alternatives: BTreeSet<String> = search.slot_pools()[position]
            .iter()
            .filter(|target| keep_is_distinct || search.current_targets()[position] != **target)
            .filter(|target| brute_feasible(&search, &with(Some((*target).clone()))))
            .map(|target| format!("{target:?}"))
            .collect();
        let offered: BTreeSet<String> = target_slots[position]
            .legal_alternatives
            .iter()
            .map(|target| format!("{target:?}"))
            .collect();
        assert_eq!(
            target_slots[position].can_keep, brute_keep,
            "prefix {prefix:?}: keep permission"
        );
        assert_eq!(
            offered, brute_alternatives,
            "prefix {prefix:?}: alternatives"
        );
        let mut rest = prefix.clone();
        rest.resize(search.len(), None);
        assert_eq!(
            can_keep_rest,
            search.validate(&rest).is_ok(),
            "prefix {prefix:?}: keep the rest"
        );
        let mut checked = 1;
        let picks: Vec<RetargetPick> = target_slots[position]
            .can_keep
            .then_some(None)
            .into_iter()
            .chain(
                target_slots[position]
                    .legal_alternatives
                    .iter()
                    .cloned()
                    .map(Some),
            )
            .collect();
        for pick in picks {
            checked += explore(&mut *state, walk, with(pick));
        }
        checked
    }
    explore(state, &walk, Vec::new())
}

const FROST_BREATH: &str = "Tap up to two target creatures. Those creatures don't untap during their controller's next untap step.";

/// A two-creature uniform run (Frost Breath), Twincast: X1, X2 announced, G
/// and H also on the battlefield.
fn tap_two_board() -> (GameRunner, [ObjectId; 4]) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let ids = ["X1", "X2", "G", "H"].map(|name| s.add_creature(P1, name, 2, 2).id());
    let spell = free_spell(&mut s, "Frost Breath", FROST_BREATH);
    let twincast = free_spell(&mut s, "Twincast", TWINCAST);
    let r = copy_walk_board(s.build(), spell, &ids[..2], twincast);
    (r, ids)
}

/// CR 115.3 + CR 115.7d: in a uniform run with all-different announced
/// identities (the matching solver), the walk offers exactly what some
/// validator-accepted completion extends, at every prefix. The legacy Hex
/// counterexample (one object chosen at two positions of one run) is refused:
/// after choosing G at position 0, G is not offered at position 1.
#[test]
fn uniform_run_walk_matches_the_validator_at_every_prefix() {
    let (mut r, [x1, _x2, g, _h]) = tap_two_board();
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    let search = search_of(state, &walk);
    assert_eq!(search.len(), 2, "reach: two addressed positions");
    assert_eq!(
        search.component_census(),
        (1, 1),
        "one run component, solved by matching"
    );
    // Borrow-only adaptation for `walk_step(&mut)`: end the search borrow,
    // run the `&mut` walks, then reborrow for the remaining assertions. No
    // assertion changed.
    drop(search);
    let checked = assert_walk_matches_brute_force(r.state_mut());
    assert!(checked > 4, "reach: the walk explored {checked} prefixes");

    let Some(CopyWalkStep::Prompt(prompt)) =
        walk_step(r.state_mut(), &walk, vec![Some(TargetRef::Object(g))]).unwrap()
    else {
        panic!("position 1 prompts");
    };
    let search = search_of(r.state(), &walk);
    let WaitingFor::CopyRetarget { target_slots, .. } = *prompt else {
        panic!("a copy walk prompt");
    };
    assert!(
        !target_slots[1]
            .legal_alternatives
            .contains(&TargetRef::Object(g)),
        "CR 115.3: G already named at position 0 is not offered at position 1"
    );
    assert!(
        !search.admits(&[Some(TargetRef::Object(g))], &Some(TargetRef::Object(g))),
        "the legacy [G, G] prefix is refused by the gate"
    );
    assert!(
        search.admits(&[Some(TargetRef::Object(g))], &Some(TargetRef::Object(x1))),
        "control: X1 (freed by position 0) is admitted at position 1"
    );
    let calls = search.validator_calls();
    assert!(calls > 0, "measurement: {calls} validator calls");
}

/// CR 400.7 + CR 115.3 (post-blink split): X1 blinks after the announcement.
/// Position 0 may keep the departed X1 (an unchanged illegal target, CR
/// 115.7d) while another position elects the returned X1, a different object.
/// The search agrees with the validator at every prefix.
#[test]
fn post_blink_split_walk_matches_the_validator_at_every_prefix() {
    let (mut r, [x1, ..]) = tap_two_board();
    let mut events = Vec::new();
    crate::game::zones::move_to_zone(
        r.state_mut(),
        x1,
        crate::types::zones::Zone::Exile,
        &mut events,
    );
    crate::game::zones::move_to_zone(
        r.state_mut(),
        x1,
        crate::types::zones::Zone::Battlefield,
        &mut events,
    );
    let (walk, _) = walk_of(&r.state().waiting_for).unwrap();
    // The prompt was built before the blink; rebuild it on the current board.
    let Some(CopyWalkStep::Prompt(prompt)) = walk_step(r.state_mut(), &walk, Vec::new()).unwrap()
    else {
        panic!("the walk prompts");
    };
    r.state_mut().waiting_for = *prompt;
    let state = r.state();
    let search = search_of(state, &walk);
    assert!(
        search.admits(&[None], &Some(TargetRef::Object(x1))),
        "keep the departed X1, elect the returned X1 at position 1"
    );
    drop(search);
    assert_walk_matches_brute_force(r.state_mut());
}

/// Fiery Annihilation on creature A and the Equipment attached to it, Twincast:
/// creature B holds another Equipment, creature C none, and a third Equipment is
/// unattached.
fn attached_equipment_board() -> GameRunner {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let a = s.add_creature(P1, "Creature A", 2, 7).id();
    let b = s.add_creature(P1, "Creature B", 2, 2).id();
    let _c = s.add_creature(P1, "Creature C", 2, 7).id();
    let eq1 = equipment(&mut s, "Equipment 1");
    let eq2 = equipment(&mut s, "Equipment 2");
    let _eq3 = equipment(&mut s, "Equipment 3");
    let fiery = free_spell(&mut s, "Fiery Annihilation", FIERY_ANNIHILATION);
    let twincast = free_spell(&mut s, "Twincast", TWINCAST);
    let mut r = s.build();
    crate::game::effects::attach::attach_to(r.state_mut(), eq1, a);
    crate::game::effects::attach::attach_to(r.state_mut(), eq2, b);
    copy_walk_board(r, fiery, &[a, eq1], twincast)
}

/// CR 115.7e + CR 608.2b: Fiery Annihilation's Equipment position reads the
/// creature position (`AttachedTo { DeclaredTarget }`), so the two positions
/// are one component, solved by validator-checked search; the walk matches
/// the validator at every prefix.
#[test]
fn declared_slot_component_walk_matches_the_validator_at_every_prefix() {
    let mut r = attached_equipment_board();
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    let search = search_of(state, &walk);
    assert_eq!(search.len(), 2, "reach: the creature and the Equipment");
    assert_eq!(search.component_census(), (1, 0), "one searched component");
    drop(search);
    assert_walk_matches_brute_force(r.state_mut());
}

/// CR 122.1 + CR 608.2c: a quantity read of the chain root's counters
/// (`QuantityRef::CountersOn { ChainRootTarget }`) is not modeled exactly, so
/// it routes the whole walk to the combined, validator-searched component.
/// The carrier (`chain_root_targets`) is nonempty, the read is nonzero (A has
/// two +1/+1 counters, so the MV-2 artifact is a legal second target and the
/// MV-3 one is not), and a third counter crosses the threshold: the MV-3
/// artifact becomes offered. At every prefix the walk matches the validator.
#[test]
fn counters_on_chain_root_falls_back_to_the_combined_search() {
    for counters in [2_u32, 3] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let a = s.add_creature(P1, "Creature A", 2, 2).id();
        let _b = s.add_creature(P1, "Creature B", 2, 2).id();
        let mv2 = s
            .add_artifact_from_oracle(P1, "Artifact MV2", "")
            .with_mana_cost(ManaCost::generic(2))
            .id();
        let mv3 = s
            .add_artifact_from_oracle(P1, "Artifact MV3", "")
            .with_mana_cost(ManaCost::generic(3))
            .id();
        // The announcement reads 0 (the chain-root carrier is latched only
        // after targets are chosen, CR 601.2c), so the declared artifact is
        // the MV-0 one; the copy's walk reads the latched carrier.
        let mv0 = s
            .add_artifact_from_oracle(P1, "Artifact MV0", "")
            .with_mana_cost(ManaCost::zero())
            .id();
        let types = vec!["Instant".to_string()];
        let mut root = parse_oracle_text("Tap target creature.", "Counter Probe", &[], &types, &[])
            .abilities
            .remove(0);
        root.sub_ability = Some(Box::new(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::Destroy {
                target: TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact).properties(
                    vec![FilterProp::Cmc {
                        comparator: Comparator::LE,
                        value: QuantityExpr::Ref {
                            qty: QuantityRef::CountersOn {
                                scope: ObjectScope::ChainRootTarget,
                                counter_type: Some(CounterType::Plus1Plus1),
                            },
                        },
                    }],
                )),
                cant_regenerate: false,
            },
        )));
        let spell = s
            .add_spell_to_hand(P0, "Counter Probe", true)
            .with_mana_cost(ManaCost::zero())
            .with_ability_definition(root)
            .id();
        let twincast = free_spell(&mut s, "Twincast", TWINCAST);
        let mut r = s.build();
        r.state_mut()
            .objects
            .get_mut(&a)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, counters);
        let mut r = copy_walk_board(r, spell, &[a, mv0], twincast);
        // Staged carrier: the cast latches `chain_root_targets` on the root
        // only (CR 601.2c) and resolution carries it down the chain, so on the
        // stack the destroy node's own carrier is empty and its read is 0. The
        // fixture stages the carrier through the chain so the counter read is
        // nonzero. Every prompt below is rebuilt fresh on this state.
        let copy_id = walk_of(&r.state().waiting_for).unwrap().0.copy_id;
        r.state_mut()
            .stack
            .iter_mut()
            .find(|entry| entry.id == copy_id)
            .and_then(|entry| entry.ability_mut())
            .expect("the copy on the stack")
            .set_chain_root_targets_recursive(vec![TargetRef::Object(a)]);
        let state = r.state();
        let (walk, _) = walk_of(&state.waiting_for).unwrap();
        let search = search_of(state, &walk);
        assert_eq!(
            search
                .entry
                .ability()
                .unwrap()
                .sub_ability
                .as_ref()
                .expect("the destroy node")
                .context
                .chain_root_targets,
            vec![TargetRef::Object(a)],
            "reach: the destroy node's chain-root carrier names A"
        );
        assert_eq!(search.len(), 2, "reach: the creature and the artifact");
        assert_eq!(
            retarget_dependencies(&TargetFilter::Typed(
                TypedFilter::new(TypeFilter::Artifact).properties(vec![FilterProp::Cmc {
                    comparator: Comparator::LE,
                    value: QuantityExpr::Ref {
                        qty: QuantityRef::CountersOn {
                            scope: ObjectScope::ChainRootTarget,
                            counter_type: Some(CounterType::Plus1Plus1),
                        },
                    },
                }]),
            )),
            RetargetDeps::AllPositions,
            "the counter read is classified AllPositions directly"
        );
        assert_eq!(
            search.component_census(),
            (1, 0),
            "one combined component, solved by validator-checked search"
        );
        assert_eq!(
            search.slot_pools()[1].contains(&TargetRef::Object(mv3)),
            counters >= 3,
            "{counters} counters: the MV-3 artifact crosses the threshold"
        );
        assert!(
            search.slot_pools()[1].contains(&TargetRef::Object(mv2)),
            "nonzero read: the MV-2 artifact is legal with {counters} counters"
        );
        drop(search);
        assert_walk_matches_brute_force(r.state_mut());
    }
}

/// The classifier is exact for run distinctness and `AttachedTo {
/// DeclaredTarget }` only; every other target-dependent read (Daring Thief's
/// `SharesQuality`, target-relative controllers, quantity references) returns
/// `AllPositions`, which dominates every combination.
#[test]
fn classifier_names_declared_slot_reads_and_fails_closed_otherwise() {
    let typed = |props: Vec<FilterProp>| {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact).properties(props))
    };
    let attached = FilterProp::AttachedTo {
        to: AttachmentReferent::DeclaredTarget { slot: 0 },
    };
    let shares = FilterProp::SharesQuality {
        quality: SharedQuality::CardType,
        reference: Some(Box::new(TargetFilter::ParentTarget)),
        relation: SharedQualityRelation::Shares,
    };
    assert_eq!(
        retarget_dependencies(&TargetFilter::Typed(TypedFilter::creature())),
        RetargetDeps::Independent
    );
    assert_eq!(
        retarget_dependencies(&typed(vec![attached.clone()])),
        RetargetDeps::Slots(vec![0])
    );
    assert_eq!(
        retarget_dependencies(&typed(vec![shares.clone()])),
        RetargetDeps::AllPositions,
        "Daring Thief's shared-type read is not claimed as exact"
    );
    assert_eq!(
        retarget_dependencies(&typed(vec![FilterProp::AnyOf {
            props: vec![attached.clone(), shares],
        }])),
        RetargetDeps::AllPositions,
        "AllPositions dominates a combination"
    );
    assert_eq!(
        retarget_dependencies(&TargetFilter::Typed(
            TypedFilter::creature().controller(ControllerRef::ParentTargetController)
        )),
        RetargetDeps::AllPositions,
        "a target-relative controller fails closed"
    );
    assert_eq!(
        retarget_dependencies(&typed(vec![FilterProp::Not {
            prop: Box::new(attached),
        }])),
        RetargetDeps::Slots(vec![0]),
        "a negated declared-slot read still reads that slot"
    );
}

/// CR 115.3 + CR 115.7e (measurement): Hex ("Destroy six target creatures.")
/// copied by Twincast, with G chosen at position 0. Choosing G again at
/// position 1 names one object twice in one run: the fixed pair already
/// violates W2, so it is refused without any validator call, however large
/// the pool. Before the pre-check it took 840 / 1,680 / 3,024 validations for
/// pools of 8 / 9 / 10. The control, H at position 1, is admitted cheaply.
#[test]
fn an_impossible_fixed_pair_is_refused_without_search() {
    for extra in 0..3 {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let ids: Vec<ObjectId> = (0..8 + extra)
            .map(|n| s.add_creature(P1, &format!("Hex Creature {n}"), 2, 9).id())
            .collect();
        let hex = s
            .add_spell_to_hand_from_oracle(P0, "Hex", false, "Destroy six target creatures.")
            .with_mana_cost(ManaCost::zero())
            .id();
        let twincast = free_spell(&mut s, "Twincast", TWINCAST);
        let r = copy_walk_board(s.build(), hex, &ids[..6], twincast);
        let state = r.state();
        let (walk, _) = walk_of(&state.waiting_for).unwrap();
        let (g, h) = (TargetRef::Object(ids[6]), TargetRef::Object(ids[7]));

        let search = search_of(state, &walk);
        assert_eq!(search.len(), 6, "reach: six positions");
        assert_eq!(search.component_census(), (1, 1), "reach: one matched run");
        assert!(
            !search.admits(&[Some(g.clone())], &Some(g.clone())),
            "pool {}: G twice in one run is refused",
            8 + extra
        );
        assert_eq!(
            search.validator_calls(),
            0,
            "pool {}: refused by the fixed-pair check, not by search",
            8 + extra
        );

        let control = search_of(state, &walk);
        assert!(
            control.admits(&[Some(g.clone())], &Some(h)),
            "control: [G, H]"
        );
        assert!(
            control.validator_calls() <= 2,
            "pool {}: the control is cheap, took {}",
            8 + extra,
            control.validator_calls()
        );
    }
}

/// The UNSTAGED companion of `counters_on_chain_root_falls_back_to_the_combined_search`:
/// the counter read sits on the ROOT node, whose chain-root carrier the cast
/// itself latches (CR 601.2c), so nothing is staged. An engine-composed root
/// "exchange control of target creature and target artifact with mana value
/// less than or equal to the number of +1/+1 counters on that creature"
/// announces A (read 0 before the latch: the MV-0 artifact). On the copy the
/// carrier names A and the read is nonzero, the walk is one combined
/// component, a third counter crosses the MV-3 threshold, and every prefix
/// matches the validator.
#[test]
fn counters_on_chain_root_read_at_the_root_needs_no_staging() {
    let artifact_le_counters = || {
        TargetFilter::Typed(TypedFilter::new(TypeFilter::Artifact).properties(vec![
            FilterProp::Cmc {
                comparator: Comparator::LE,
                value: QuantityExpr::Ref {
                    qty: QuantityRef::CountersOn {
                        scope: ObjectScope::ChainRootTarget,
                        counter_type: Some(CounterType::Plus1Plus1),
                    },
                },
            },
        ]))
    };
    for counters in [2_u32, 3] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let a = s.add_creature(P1, "Creature A", 2, 2).id();
        let _b = s.add_creature(P1, "Creature B", 2, 2).id();
        let mv0 = s
            .add_artifact_from_oracle(P1, "Artifact MV0", "")
            .with_mana_cost(ManaCost::zero())
            .id();
        let mv2 = s
            .add_artifact_from_oracle(P1, "Artifact MV2", "")
            .with_mana_cost(ManaCost::generic(2))
            .id();
        let mv3 = s
            .add_artifact_from_oracle(P1, "Artifact MV3", "")
            .with_mana_cost(ManaCost::generic(3))
            .id();
        let spell = s
            .add_spell_to_hand(P0, "Root Counter Probe", true)
            .with_mana_cost(ManaCost::zero())
            .with_ability_definition(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::ExchangeControl {
                    target_a: TargetFilter::Typed(TypedFilter::creature()),
                    target_b: artifact_le_counters(),
                },
            ))
            .id();
        let twincast = free_spell(&mut s, "Twincast", TWINCAST);
        let mut r = s.build();
        r.state_mut()
            .objects
            .get_mut(&a)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, counters);
        let mut r = copy_walk_board(r, spell, &[a, mv0], twincast);
        let state = r.state();
        let (walk, _) = walk_of(&state.waiting_for).unwrap();
        let search = search_of(state, &walk);
        assert_eq!(
            search
                .entry
                .ability()
                .unwrap()
                .context
                .chain_root_targets
                .first(),
            Some(&TargetRef::Object(a)),
            "reach: the cast latched the root carrier; nothing is staged"
        );
        assert_eq!(search.len(), 2, "reach: the creature and the artifact");
        assert_eq!(
            retarget_dependencies(&artifact_le_counters()),
            RetargetDeps::AllPositions
        );
        assert_eq!(search.component_census(), (1, 0), "one combined component");
        assert!(
            search.slot_pools()[1].contains(&TargetRef::Object(mv2)),
            "nonzero read: MV 2 is legal with {counters} counters"
        );
        assert_eq!(
            search.slot_pools()[1].contains(&TargetRef::Object(mv3)),
            counters >= 3,
            "{counters} counters: the MV-3 threshold"
        );
        drop(search);
        assert_walk_matches_brute_force(r.state_mut());
    }
}

const JUDGMENT: &str =
    "For any number of opponents, destroy target nonland permanent that player controls.";

fn nth(player: u8) -> PlayerId {
    PlayerId(player)
}

/// P1 casts Twincast on P0's `spell` and opens the copy's walk.
fn twincast_by_p1(mut r: GameRunner, spell: ObjectId, twincast: ObjectId) -> GameRunner {
    while !matches!(r.state().waiting_for, WaitingFor::Priority { player: P1 }) {
        r.act(GameAction::PassPriority).expect("pass to P1");
    }
    r.cast(twincast).target_object(spell).commit();
    drive_to_copy_walk(&mut r);
    r
}

fn p1_twincast(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand_from_oracle(P1, "Twincast", true, TWINCAST)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// P0's Windgrace's Judgment targets the first bear of each opponent of a table
/// with `bears[i]` bears for player `i`; P1 has cast Twincast on it.
fn judgment_walk(bears: &[usize]) -> (GameRunner, Vec<Vec<ObjectId>>) {
    let mut s = GameScenario::new_n_player(bears.len() as u8, 42);
    s.at_phase(Phase::PreCombatMain);
    let ids: Vec<Vec<ObjectId>> = bears
        .iter()
        .enumerate()
        .map(|(player, &count)| {
            (0..count)
                .map(|_| {
                    s.add_creature(nth(player as u8), "Grizzly Bears", 2, 2)
                        .id()
                })
                .collect()
        })
        .collect();
    let spell = free_spell(&mut s, "Windgrace's Judgment", JUDGMENT);
    let twincast = p1_twincast(&mut s);
    let mut r = s.build();
    let targets: Vec<ObjectId> = ids[1..].iter().map(|own| own[0]).collect();
    r.cast(spell).target_objects(&targets).commit();
    (twincast_by_p1(r, spell, twincast), ids)
}

/// CR 115.7e + CR 102.3: the seats of a per-opponent spell are matched, not
/// searched. With a free opponent every other opponent's permanent is offered;
/// without one the first target can only stay, at two validator calls.
#[test]
fn per_opponent_seats_are_solved_by_matching() {
    let (r, ids) = judgment_walk(&[5; 5]);
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    let search = search_of(state, &walk);
    assert_eq!(search.len(), 4, "reach: one position per opponent");
    assert_eq!(search.component_census(), (1, 1), "reach: one matched run");
    let offered = search.offered(&[]);
    let expected: BTreeSet<ObjectId> = [0, 2, 3, 4]
        .iter()
        .flat_map(|&player: &usize| ids[player].iter().copied())
        .collect();
    assert_eq!(object_set(&offered.alternatives), expected);
    assert_eq!(offered.alternatives.len(), 20);
    assert!(offered.can_keep);
    assert!(
        search.validator_calls() <= 42,
        "{} validator calls",
        search.validator_calls()
    );

    let (r, _) = judgment_walk(&[0, 5, 5, 5, 5]);
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    let search = search_of(state, &walk);
    assert_eq!(
        (search.len(), search.component_census()),
        (4, (1, 1)),
        "reach: the same matched run"
    );
    assert_eq!(search.slot_pools()[0].len(), 15, "reach: the pool is full");
    let offered = search.offered(&[]);
    assert_eq!(offered.alternatives, []);
    assert!(offered.can_keep);
    assert_eq!(search.validator_calls(), 2);
}

fn object_set(targets: &[TargetRef]) -> BTreeSet<ObjectId> {
    targets
        .iter()
        .map(|target| match target {
            TargetRef::Object(id) => *id,
            TargetRef::Player(player) => panic!("{player:?} is not an object target"),
        })
        .collect()
}

/// CR 115.7e + CR 102.3: at every prefix the offered picks are exactly the ones
/// some accepted one-per-opponent target set extends.
#[test]
fn per_opponent_seat_walk_matches_the_validator_at_every_prefix() {
    let (mut r, _) = judgment_walk(&[2, 1, 2]);
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    assert_eq!(search_of(state, &walk).component_census(), (1, 1));
    let checked = assert_walk_matches_brute_force(r.state_mut());
    assert!(checked > 4, "reach: the walk explored {checked} prefixes");
}

/// CR 115.3 + CR 115.7d: a target that changed controller keeps its announced
/// opponent while it is kept, but would sit under its new controller where it is
/// newly chosen. The seats alone can be matched, but the two are still one
/// object, so the validator refuses that one matching and the search tries no
/// other final set.
#[test]
fn a_kept_target_that_changed_controller_is_not_chosen_twice() {
    let mut s = GameScenario::new_n_player(4, 42);
    s.at_phase(Phase::PreCombatMain);
    let [x, y, z, c] =
        [1, 2, 3, 3].map(|player| s.add_creature(nth(player), "Grizzly Bears", 2, 2).id());
    let spell = free_spell(&mut s, "Windgrace's Judgment", JUDGMENT);
    let ray = free_spell(
        &mut s,
        "Ray of Command",
        "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.",
    );
    let unsummon = free_spell(
        &mut s,
        "Unsummon",
        "Return target creature to its owner's hand.",
    );
    let twincast = p1_twincast(&mut s);
    let mut r = s.build();
    r.cast(spell).target_objects(&[x, y, z]).commit();
    for (response, target) in [(ray, x), (unsummon, y)] {
        r.cast(response).target_object(target).commit();
        while r.state().stack.iter().any(|entry| entry.id == response) {
            r.act(GameAction::PassPriority).expect("resolve");
        }
    }
    assert_eq!(r.state().objects[&x].controller, P0, "reach: x was stolen");
    assert!(!r.state().battlefield.contains(&y), "reach: y left");
    let mut r = twincast_by_p1(r, spell, twincast);
    let walk = {
        let state = r.state();
        walk_of(&state.waiting_for).unwrap().0
    };
    assert_walk_matches_brute_force(r.state_mut());

    let state = r.state();
    let search = search_of(state, &walk);
    assert_eq!((search.len(), search.component_census()), (3, (1, 1)));
    assert_eq!(
        object_set(&search.slot_pools()[1]),
        BTreeSet::from([x, z, c]),
        "reach: the pool of position 1"
    );
    assert!(
        !search.admits(&[None], &Some(TargetRef::Object(c))),
        "x would be both kept at position 0 and chosen at position 2"
    );
    assert_eq!(search.validator_calls(), 1);
    let offered = search.offered(&[None]);
    assert_eq!(offered.alternatives, []);
    assert!(offered.can_keep);
}

/// Blatant Thievery's text.
const BLATANT_THIEVERY: &str =
    "For each opponent, gain control of target permanent that player controls.";

/// P0 casts Blatant Thievery on the first creature of each opponent and copies
/// it with Twincast. `creatures[n]` is how many creatures the nth opponent
/// controls. Before the copy's walk is read, each `(from, to)` pair gives the
/// first creature of one opponent to another, as a control effect does.
fn thievery_walk_board(
    creatures: &[usize],
    stolen: &[(usize, usize)],
) -> (GameRunner, Vec<Vec<ObjectId>>) {
    let seat = |opponent: usize| PlayerId(opponent as u8 + 1);
    let mut s = GameScenario::new_n_player(creatures.len() as u8 + 1, 42);
    s.at_phase(Phase::PreCombatMain);
    let ids: Vec<Vec<ObjectId>> = creatures
        .iter()
        .enumerate()
        .map(|(opponent, &count)| {
            (0..count)
                .map(|_| s.add_creature(seat(opponent), "Bear", 2, 2).id())
                .collect()
        })
        .collect();
    let spell = free_spell(&mut s, "Blatant Thievery", BLATANT_THIEVERY);
    let twincast = free_spell(&mut s, "Twincast", TWINCAST);
    let announced: Vec<ObjectId> = ids.iter().map(|own| own[0]).collect();
    let mut r = copy_walk_board(s.build(), spell, &announced, twincast);
    for &(from, to) in stolen {
        let object = r.state_mut().objects.get_mut(&announced[from]);
        object.expect("the announced creature").controller = seat(to);
    }
    (r, ids)
}

/// CR 115.7d + CR 115.7e: a fanout's targets may change to any opponent's
/// creatures as long as the final set holds one for each opponent. The walk
/// offers exactly what some accepted final set extends, at every prefix, also
/// when another opponent now controls an announced creature: it then counts for
/// its announced player while it is kept, and for its new controller when it is
/// chosen. Matching is tried first, and the search answers where the matching
/// names one creature twice.
#[test]
fn fanout_walk_matches_the_validator_at_every_prefix() {
    for (creatures, stolen) in [
        (&[2, 1, 2][..], &[][..]),
        (&[2, 1, 2], &[(0, 1)]),
        // The first opponent has nothing left to choose in the creature's place.
        (&[1, 1, 2], &[(0, 1)]),
        (&[1, 2, 1], &[(2, 0)]),
        // Two opponents hold each other's announced creature and nothing else.
        (&[1, 1, 2], &[(0, 1), (1, 0)]),
    ] {
        let (mut r, _) = thievery_walk_board(creatures, stolen);
        let state = r.state();
        let (walk, _) = walk_of(&state.waiting_for).unwrap();
        let search = search_of(state, &walk);
        assert_eq!(search.len(), 3, "reach: one position for each opponent");
        assert_eq!(
            search.component_census(),
            (1, 1),
            "one run component, solved by matching"
        );
        let checked = assert_walk_matches_brute_force(r.state_mut());
        assert!(checked > 4, "reach: the walk explored {checked} prefixes");
    }
}

/// CR 115.7e: when the seats can be matched only by naming one creature twice,
/// the search that proves it tries one creature for each opponent, however many
/// they control. The last opponent's only creature is the first opponent's now:
/// choosing it for the first opponent leaves the last one without a target,
/// because keeping it there as well names it twice.
#[test]
fn fanout_search_is_bounded_by_the_number_of_opponents() {
    let (r, ids) = thievery_walk_board(&[6, 6, 6, 6, 1], &[(4, 0)]);
    let state = r.state();
    let (walk, _) = walk_of(&state.waiting_for).unwrap();
    let search = search_of(state, &walk);
    let lost = TargetRef::Object(ids[4][0]);
    for position in 0..search.len() {
        assert_eq!(
            search.slot_pools()[position].len(),
            25,
            "reach: every creature is in the pool of position {position}"
        );
        assert_eq!(
            search.completing_candidates(position).len(),
            5,
            "keep, and one creature for each opponent who has another"
        );
    }
    let offered = search.offered(&[]);
    assert!(offered.can_keep);
    assert!(!offered.alternatives.contains(&lost));
    assert_eq!(
        offered.alternatives.len(),
        ids[..4].iter().map(Vec::len).sum::<usize>() - 1,
        "every other creature but the one already targeted here"
    );
    assert!(!search.admits(&[], &Some(lost)));
}

/// Every complete pick vector the validator accepts.
fn accepted_final_sets(search: &RetargetSearch<'_>) -> Vec<Vec<RetargetPick>> {
    let mut complete: Vec<Vec<RetargetPick>> = vec![Vec::new()];
    for pool in search.slot_pools() {
        complete = complete
            .iter()
            .flat_map(|picks| {
                std::iter::once(None)
                    .chain(pool.iter().cloned().map(Some))
                    .map(|pick| [picks.as_slice(), &[pick]].concat())
            })
            .collect();
    }
    complete.retain(|picks| search.validate(picks).is_ok());
    complete
}

const DESCENT_OF_THE_DRAGONS: &str = "Destroy any number of target creatures. For each creature destroyed this way, its controller creates a 4/4 red Dragon creature token with flying.";

/// Descent of the Dragons on `targets` creatures, with `free` more on the
/// battlefield. The targets named by `departed` then leave it, and those named
/// by `returned` leave it and come back as new objects.
fn descent_board(
    targets: usize,
    free: usize,
    departed: &[usize],
    returned: &[usize],
) -> GameRunner {
    use crate::types::zones::Zone;
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears: Vec<ObjectId> = (0..targets + free)
        .map(|_| s.add_creature(P1, "Bear", 2, 2).id())
        .collect();
    let spell = free_spell(&mut s, "Descent of the Dragons", DESCENT_OF_THE_DRAGONS);
    let mut r = s.build();
    r.cast(spell).target_objects(&bears[..targets]).commit();
    let mut events = Vec::new();
    for &target in departed.iter().chain(returned) {
        crate::game::zones::move_to_zone(r.state_mut(), bears[target], Zone::Exile, &mut events);
    }
    for &target in returned {
        crate::game::zones::move_to_zone(
            r.state_mut(),
            bears[target],
            Zone::Battlefield,
            &mut events,
        );
    }
    r
}

/// CR 115.7e: a prompt that asks for every target at once offers at each
/// position exactly what some accepted final set holds there, across a
/// fanout's seats and inside a run of different targets, whether or not a target
/// has left the battlefield or returned to it (CR 400.7) and whether or not one
/// is free.
#[test]
fn completable_pools_match_the_validator() {
    let fanouts = [
        (&[2, 1, 2][..], &[][..]),
        (&[1, 1, 2], &[(0, 1)]),
        (&[1, 1, 2], &[(0, 1), (1, 0)]),
        (&[2, 1], &[(1, 0)]),
    ]
    .map(|(creatures, stolen)| thievery_walk_board(creatures, stolen).0);
    let descents = [
        descent_board(4, 0, &[1], &[]),
        descent_board(4, 1, &[1], &[]),
        descent_board(4, 0, &[1], &[2]),
        descent_board(3, 0, &[0, 2], &[]),
    ];
    let mut withheld = 0;
    for r in fanouts
        .into_iter()
        .chain([tap_two_board().0])
        .chain(descents)
    {
        let index = match walk_of(&r.state().waiting_for) {
            Some((walk, _)) => r
                .state()
                .stack
                .iter()
                .position(|entry| entry.id == walk.copy_id)
                .expect("the copy is on the stack"),
            None => 0,
        };
        let search = RetargetSearch::for_stack_entry(r.state(), index).expect("targets");
        let complete = accepted_final_sets(&search);
        for (position, offered) in search.completable_pools().into_iter().enumerate() {
            let mut expected = search.slot_pools()[position].clone();
            let before = expected.len();
            expected.retain(|target| {
                complete
                    .iter()
                    .any(|picks| picks[position].as_ref() == Some(target))
            });
            withheld += before - expected.len();
            assert_eq!(offered, expected, "position {position}");
        }
    }
    assert!(withheld > 0, "reach: some target completes nowhere");
}

const DWELL_ON_THE_PAST: &str =
    "Target player shuffles up to four target cards from their graveyard into their library.";
const MODIFY_MEMORY: &str = "Exchange control of two target creatures controlled by different players. If you control neither creature, draw three cards.";

/// CR 115.7e: positions whose targets depend on each other keep their whole
/// pool, so no final set is withheld: an Equipment attached to the other
/// target, and two creatures that need different controllers, where either one
/// can change only together with the other.
#[test]
fn dependent_targets_keep_every_accepted_final_set() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = [P0, P0, P1, P1].map(|player| s.add_creature(player, "Bear", 2, 2).id());
    let spell = free_spell(&mut s, "Modify Memory", MODIFY_MEMORY);
    let twincast = free_spell(&mut s, "Twincast", TWINCAST);
    let exchange = copy_walk_board(s.build(), spell, &[bears[0], bears[2]], twincast);
    for r in [attached_equipment_board(), exchange] {
        let (walk, _) = walk_of(&r.state().waiting_for).unwrap();
        let search = search_of(r.state(), &walk);
        let complete = accepted_final_sets(&search);
        assert!(
            complete
                .iter()
                .any(|picks| picks.iter().all(Option::is_some)),
            "reach: both targets can change at once"
        );
        let pools = search.completable_pools();
        for picks in complete {
            for (pool, pick) in pools.iter().zip(&picks) {
                assert!(pick.iter().all(|target| pool.contains(target)), "{picks:?}");
            }
        }
    }
}

const AETHER_GALE: &str = "Return six target nonland permanents to their owners' hands.";

/// CR 115.3 + CR 115.7e: the targets nobody announced differ in nothing the
/// final set reads, so one of them answers for all. The search then costs the
/// same however many permanents there are.
#[test]
fn completable_pools_cost_does_not_grow_with_the_board() {
    let calls = [10, 60].map(|count| {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let ids: Vec<ObjectId> = (0..count)
            .map(|_| s.add_creature(P1, "Bear", 2, 2).id())
            .collect();
        let spell = free_spell(&mut s, "Aether Gale", AETHER_GALE);
        let mut r = s.build();
        r.cast(spell).target_objects(&ids[..6]).commit();
        let search = RetargetSearch::for_stack_entry(r.state(), 0).expect("the spell's targets");
        let pools = search.completable_pools();
        assert_eq!(pools.len(), 6, "reach: six targets");
        assert!(pools.iter().all(|pool| pool.len() == count));
        search.validator_calls()
    });
    assert_eq!(calls[0], calls[1]);
    assert!(calls[0] <= 100, "{calls:?}");
}

/// CR 115.3 + CR 115.7e: the positions of one run that announced legal targets
/// can trade places, and so can those whose target is gone, so the answers of one
/// position serve for its kind however many targets the spell has.
#[test]
fn completable_pools_cost_does_not_grow_with_the_number_of_targets() {
    for free in [0, 5] {
        let calls = [8, 24].map(|targets| {
            let r = descent_board(targets, free, &[0, 1], &[]);
            let search = RetargetSearch::for_stack_entry(r.state(), 0).expect("targets");
            let pools = search.completable_pools();
            assert_eq!(pools.len(), targets, "reach: every target has a position");
            assert_eq!(search.slot_pools()[0].len(), targets - 2 + free);
            assert_eq!(pools[2].len(), targets - 2 + free);
            assert_eq!(
                pools[0].len(),
                if free == 0 { 0 } else { targets - 2 + free },
                "a position whose target is gone needs a free one"
            );
            search.validator_calls()
        });
        assert_eq!(calls[0], calls[1]);
        assert!(calls[0] <= 15, "{calls:?}");
    }
}

/// The cards of Dwell on the Past have to be in the target player's graveyard,
/// so each target's legality depends on the player's and moving them to another
/// graveyard changes all five at once. With 15 cards in each graveyard a search
/// for that would try millions of final sets. The prompt opens without it.
#[test]
fn completable_pools_do_not_search_dependent_targets() {
    for player_count in [2, 4] {
        let mut s = GameScenario::new_n_player(player_count, 42);
        s.at_phase(Phase::PreCombatMain);
        let mut cards: Vec<ObjectId> = Vec::new();
        for player in (0..player_count).map(PlayerId) {
            for _ in 0..15 {
                cards.push(s.add_land_to_graveyard(player, "Forest").id());
            }
        }
        let spell = free_spell(&mut s, "Dwell on the Past", DWELL_ON_THE_PAST);
        let mut r = s.build();
        r.cast(spell)
            .target_player(P0)
            .target_objects(&cards[..4])
            .commit();
        let search = RetargetSearch::for_stack_entry(r.state(), 0).expect("the spell's targets");
        assert_eq!(search.len(), 5, "reach: a player and four cards");
        assert_eq!(
            search.slot_pools()[1].len(),
            cards.len(),
            "reach: the cards of every graveyard are in the pool"
        );
        assert_eq!(search.completable_pools(), search.slot_pools());
        assert!(search.validator_calls() <= 10);
    }
}

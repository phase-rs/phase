//! Issue #4945: Zada, Hedron Grinder — when you cast an instant or sorcery that
//! targets only Zada, copy that spell for each other creature you control that
//! the spell could target, with each copy targeting a different creature.

use crate::support::{restore, save, shared_card_db};
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::coverage::card_face_coverage;
use engine::game::object_reads::Reader;
use engine::game::perf_counters::take_cost_snapshot;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, ResolvedAbility, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::PlayerId;

const ZADA: &str = "Whenever you cast an instant or sorcery spell that targets only Zada, copy that spell for each other creature you control that the spell could target. Each copy targets a different one of those creatures.";

const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";

fn mana(color: ManaType) -> ManaUnit {
    ManaUnit::new(
        color,
        engine::types::identifiers::ObjectId(0),
        false,
        vec![],
    )
}

#[test]
fn zada_copies_giant_growth_onto_each_other_legal_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Green),
            mana(ManaType::Green),
            mana(ManaType::Green),
        ],
    );

    let zada = scenario
        .add_creature_from_oracle(P0, "Zada, Hedron Grinder", 3, 3, ZADA)
        .id();
    let elf_a = scenario.add_creature(P0, "Elf A", 1, 1).id();
    let elf_b = scenario.add_creature(P0, "Elf B", 1, 1).id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();

    let mut runner = scenario.build();
    runner.state_mut().turn_number = 1;
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;

    let outcome = runner.cast(growth).target_object(zada).resolve();
    let state = outcome.state();

    // Original targets Zada (+3/+3); copies target Elf A and Elf B.
    let zada_pt = state.objects.get(&zada).unwrap();
    let elf_a_pt = state.objects.get(&elf_a).unwrap();
    let elf_b_pt = state.objects.get(&elf_b).unwrap();

    assert_eq!(
        zada_pt.power(Reader::Outside),
        Some(6),
        "Zada should be pumped by original spell"
    );
    assert_eq!(
        elf_a_pt.power(Reader::Outside),
        Some(4),
        "Elf A should be pumped by a Zada copy"
    );
    assert_eq!(
        elf_b_pt.power(Reader::Outside),
        Some(4),
        "Elf B should be pumped by a Zada copy"
    );
    assert!(
        state.stack.is_empty(),
        "stack should be empty after full resolution; waiting_for={:?}",
        outcome.final_waiting_for()
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "game should return to priority after resolution"
    );
}

fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let pool = [
        ManaType::Blue,
        ManaType::Green,
        ManaType::White,
        ManaType::Black,
        ManaType::Red,
    ]
    .into_iter()
    .cycle()
    .take(20)
    .map(mana);
    s.with_mana_pool(P0, pool.collect());
    s.with_mana_pool(P1, vec![mana(ManaType::Blue); 10]);
    s
}

fn board() -> (GameScenario, ObjectId) {
    let mut s = table();
    let zada = s.add_real_card(
        P0,
        "Zada, Hedron Grinder",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    (s, zada)
}

fn trigger(r: &GameRunner, source: ObjectId) {
    let entry = r.state().stack.back().unwrap();
    assert!(matches!(
        entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(entry.source_id, source);
}

// A trigger can leave a larger stack, so pass exactly once per player.
fn copies(r: &mut GameRunner, source: ObjectId, count: usize) {
    trigger(r, source);
    let remaining = r.state().stack.len() - 1;
    for _ in 0..2 {
        r.pass_holding_team().unwrap();
    }
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(r.state().stack.len(), remaining + count);
    for entry in r.state().stack.iter().skip(remaining) {
        assert_eq!(entry.controller, P0);
        assert!(r.state().objects[&entry.id].is_token);
    }
}

fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().resolving_stack_entry.is_none());
}

fn top(r: &GameRunner) -> &ResolvedAbility {
    r.state().stack.back().unwrap().ability().unwrap()
}

fn counter_original(r: &mut GameRunner, source: ObjectId, original: ObjectId, counter: ObjectId) {
    trigger(r, source);
    r.act(GameAction::PassPriority).unwrap();
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P1 });
    r.cast(counter).target_object(original).commit();
    r.resolve_top();
    assert_eq!(r.state().objects[&original].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1);
    trigger(r, source);
}

#[test]
fn countered_zada_spell_has_constant_state_copies() {
    let db = shared_card_db().unwrap();
    let [two, five] = [2, 5].map(|count| {
        let (mut s, zada) = board();
        for _ in 0..count {
            s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        }
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        let mut r = s.build();
        r.cast(growth).target_object(zada).commit();
        counter_original(&mut r, zada, growth, counter);
        r.pass_holding_team().unwrap();
        trigger(&r, zada);

        let before = take_cost_snapshot();
        let events = r.pass_holding_team().unwrap();
        let copies = take_cost_snapshot().since(before).state_copies;
        // CR 707.10d: All copies are on the stack before any resolves.
        assert_eq!(r.state().stack.len(), count);
        assert!(r
            .state()
            .stack
            .iter()
            .all(|entry| r.state().objects[&entry.id].is_token));
        // CR 608.2h: Each one copies the countered spell, not an earlier copy.
        let originals: Vec<ObjectId> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::SpellCopied { original_id, .. } => Some(*original_id),
                _ => None,
            })
            .collect();
        assert_eq!(originals, vec![growth; count]);
        // Reading the countered spell uses up no object ids.
        let ids: Vec<u64> = r.state().stack.iter().map(|entry| entry.id.0).collect();
        assert!(ids.windows(2).all(|pair| pair[1] == pair[0] + 1));
        assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
        copies
    });
    // One state copy per spell copy would make these differ by three.
    assert_eq!(two, five);
}

// CR 400.7 + CR 707.10d: The returned creature can receive a copy of its Adventure.
#[test]
fn zada_copies_countered_adventure_onto_returned_creature() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let faerie = s.add_real_card(P0, "Faerie Guidemother", Zone::Hand, db);
    let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
    let grave = s.add_real_card(P0, "Shallow Grave", Zone::Hand, db);
    let mut r = s.build();

    r.cast(faerie)
        .adventure_face(false)
        .target_object(zada)
        .commit();
    counter_original(&mut r, zada, faerie, counter);
    r.cast(grave).commit();
    r.resolve_top();
    let returned = &r.state().objects[&faerie];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_eq!(returned.controller, P0);
    assert_eq!(returned.power(Reader::Outside), Some(1));
    assert_eq!(r.state().stack.len(), 1);

    copies(&mut r, zada, 2);
    for target in [bears, faerie] {
        assert!(
            r.state().stack.iter().any(|entry| {
                declared_targets_in_chain(entry.ability().unwrap()) == [TargetRef::Object(target)]
            }),
            "missing copy for {target:?}"
        );
    }
    finish(&mut r);
    for (id, power, toughness) in [(faerie, 3, 2), (bears, 4, 3)] {
        let creature = &r.state().objects[&id];
        assert_eq!(creature.power(Reader::Outside), Some(power));
        assert_eq!(creature.toughness(Reader::Outside), Some(toughness));
        assert!(creature.has_keyword(&Keyword::Flying));
    }
}

// CR 707.10d: Both positions must accept the same creature.
#[test]
fn wing_puncture_needs_a_flyer_for_the_second_position() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let jump = s.add_real_card(P0, "Jump", Zone::Hand, db);
    let drake = s.add_real_card(P0, "Wind Drake", Zone::Hand, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Wing Puncture", Zone::Hand, db);
    let mut r = s.build();
    r.cast(jump).target_object(zada).commit();
    finish(&mut r);
    assert!(r.state().objects[&zada].has_keyword(&Keyword::Flying));
    for creature in [drake, bears] {
        r.cast(creature).commit();
        finish(&mut r);
        assert_eq!(r.state().objects[&creature].zone, Zone::Battlefield);
    }
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::Flying));
    r.cast(spell).target_objects(&[zada; 2]).commit();
    copies(&mut r, zada, 1);
    assert_eq!(
        declared_targets_in_chain(top(&r)),
        vec![TargetRef::Object(drake); 2]
    );
    finish(&mut r);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
}

// CR 614.7: With no eligible creature, Twinning Staff has no copy to add to.
#[test]
fn wing_puncture_with_no_other_flyer_gives_twinning_staff_no_copy() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let jump = s.add_real_card(P0, "Jump", Zone::Hand, db);
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let staff = s.add_real_card(P0, "Twinning Staff", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Wing Puncture", Zone::Hand, db);
    let mut r = s.build();
    r.cast(jump).target_object(zada).commit();
    finish(&mut r);
    for permanent in [bears, staff] {
        r.cast(permanent).commit();
        finish(&mut r);
        assert_eq!(r.state().objects[&permanent].zone, Zone::Battlefield);
    }
    assert!(r.state().objects[&zada].has_keyword(&Keyword::Flying));
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::Flying));
    r.cast(spell).target_objects(&[zada; 2]).commit();
    copies(&mut r, zada, 0);
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, spell);
    finish(&mut r);
    assert_eq!(r.state().objects[&bears].zone, Zone::Battlefield);
}

// CR 707.10d + CR 603.2c: Both positions move, but the Bear becomes a target only once.
#[test]
fn zada_copy_targets_bear_once_for_two_positions() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let bear = s.add_real_card(P0, "Phantasmal Bear", Zone::Battlefield, db);
    let warp = s.add_real_card(P0, "Agony Warp", Zone::Hand, db);
    let mut r = s.build();
    r.cast(warp).target_objects(&[zada, zada]).commit();
    trigger(&r, zada);
    let mut events = r.pass_holding_team().unwrap();
    events.extend(r.pass_holding_team().unwrap());
    let stack = &r.state().stack;
    assert_eq!(stack[0].id, warp);
    let copy = &stack[1];
    assert!(matches!(copy.kind, StackEntryKind::Spell { .. }));
    assert_eq!(
        declared_targets_in_chain(copy.ability().unwrap()),
        vec![TargetRef::Object(bear); 2]
    );
    assert_bear_target(&events, copy.id, bear);
    assert_eq!(stack.len(), 3);
    trigger(&r, bear);
    finish(&mut r);
}

fn assert_bear_target(events: &[GameEvent], copy: ObjectId, bear: ObjectId) {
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
}

// CR 115.9c + CR 707.10d: Multiple occurrences still name only one creature.
#[test]
fn every_position_moves_to_the_same_member() {
    let db = shared_card_db().unwrap();
    for (name, count) in [("Seeds of Strength", 3), ("Agony Warp", 2)] {
        let (mut s, zada) = board();
        let members = ["Giant Spider", "Serra Angel"]
            .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db));
        let spell = s.add_real_card(P0, name, Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell).target_objects(&vec![zada; count]).commit();
        copies(&mut r, zada, members.len());
        let original = &r.state().stack[0];
        assert_eq!(original.id, spell);
        assert_eq!(
            declared_targets_in_chain(original.ability().unwrap()),
            vec![TargetRef::Object(zada); count]
        );
        for member in members {
            let expected = vec![TargetRef::Object(member); count];
            assert!(
                r.state().stack.iter().skip(1).any(|entry| {
                    declared_targets_in_chain(entry.ability().unwrap()) == expected
                }),
                "{name} missing {expected:?}"
            );
        }
        finish(&mut r);
    }
}

// CR 115.7f + CR 608.2h: Each copy keeps the entire announced share.
// CR 702.16b + CR 702.18a: Protection and shroud exclude two other creatures.
#[test]
fn forked_bolt_moves_damage_with_each_target_even_after_countering() {
    let db = shared_card_db().unwrap();
    for countered in [false, true] {
        let (mut s, zada) = board();
        let members = ["Giant Spider", "Serra Angel"]
            .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db));
        let excluded = ["Silver Knight", "Deadly Insect"]
            .map(|name| s.add_real_card(P0, name, Zone::Battlefield, db));
        let spell = s.add_real_card(P0, "Forked Bolt", Zone::Hand, db);
        let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell)
            .target_object(zada)
            .distribute_among(&[(TargetRef::Object(zada), 2)])
            .commit();
        if countered {
            counter_original(&mut r, zada, spell, counter);
        }
        copies(&mut r, zada, members.len());
        for member in members {
            let target = TargetRef::Object(member);
            let assigned = r
                .state()
                .stack
                .iter()
                .filter_map(|e| e.ability())
                .find(|a| declared_targets_in_chain(a) == [TargetRef::Object(member)])
                .expect("copy for each legal sibling");
            assert_eq!(assigned.distribution.as_deref(), Some(&[(target, 2)][..]));
        }
        finish(&mut r);
        for member in members {
            assert_eq!(r.state().objects[&member].damage_marked(Reader::Outside), 2);
        }
        assert_eq!(
            r.state().objects[&zada].damage_marked(Reader::Outside),
            if countered { 0 } else { 2 }
        );
        for id in excluded {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
            assert_eq!(r.state().objects[&id].damage_marked(Reader::Outside), 0);
        }
    }
}

// CR 707.10 + CR 608.2h: Only the chosen mode supplies target positions.
#[test]
fn countered_modal_spell_keeps_the_chosen_damage_mode() {
    let db = shared_card_db().unwrap();
    for (name, mode, damage) in [("Abrade", 0, 3), ("Izzet Charm", 1, 2)] {
        let (mut s, zada) = board();
        let spider = s.add_real_card(P0, "Giant Spider", Zone::Battlefield, db);
        let spell = s.add_real_card(P0, name, Zone::Hand, db);
        let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell).modes(&[mode]).target_object(zada).commit();
        counter_original(&mut r, zada, spell, counter);
        copies(&mut r, zada, 1);
        assert!(matches!(top(&r).effect, Effect::DealDamage { .. }));
        assert_eq!(
            declared_targets_in_chain(top(&r)),
            [TargetRef::Object(spider)]
        );
        finish(&mut r);
        assert_eq!(
            r.state().objects[&spider].damage_marked(Reader::Outside),
            damage
        );
        assert_eq!(r.state().objects[&zada].damage_marked(Reader::Outside), 0);
    }
}

// CR 707.10d + CR 608.2c: The copy's untap instruction follows its new target.
#[test]
fn shore_up_copy_pumps_protects_and_untaps_the_other_creature() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let ghoul = s.add_real_card(P0, "Diregraf Ghoul", Zone::Hand, db);
    let spell = s.add_real_card(P0, "Shore Up", Zone::Hand, db);
    let mut r = s.build();
    r.cast(ghoul).commit();
    finish(&mut r);
    assert!(r.state().objects[&ghoul].tapped);

    r.cast(spell).target_object(zada).commit();
    copies(&mut r, zada, 1);
    finish(&mut r);
    for (id, size) in [(ghoul, 3), (zada, 4)] {
        let creature = &r.state().objects[&id];
        assert_eq!(creature.zone, Zone::Battlefield);
        assert!(!creature.tapped);
        assert_eq!(creature.power(Reader::Outside), Some(size));
        assert_eq!(creature.toughness(Reader::Outside), Some(size));
        assert!(creature.has_keyword(&Keyword::Hexproof));
    }
}

// CR 109.5 + CR 707.10d: Commandeer changes whose Golems the original
// can target. Precursor still instructs the caster to make the copies.
#[test]
fn commandeered_shore_up_uses_the_original_controller_for_eligibility() {
    let db = shared_card_db().unwrap();
    for countered in [false, true] {
        let mut s = table();
        let precursor = s.add_real_card(P0, "Precursor Golem", Zone::Battlefield, db);
        let own = s.add_real_card(P0, "Stone Golem", Zone::Battlefield, db);
        let other = s.add_real_card(P1, "Stone Golem", Zone::Battlefield, db);
        let spell = s.add_real_card(P0, "Shore Up", Zone::Hand, db);
        let steal = s.add_real_card(P1, "Commandeer", Zone::Hand, db);
        let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell).target_object(precursor).commit();
        trigger(&r, precursor);
        r.act(GameAction::PassPriority).unwrap();
        r.cast(steal).target_object(spell).commit();
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ));
        r.act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        assert_eq!(r.state().objects[&spell].controller, P1);
        if countered {
            counter_original(&mut r, precursor, spell, counter);
        }
        copies(&mut r, precursor, 1);
        assert_eq!(
            declared_targets_in_chain(top(&r)),
            [TargetRef::Object(other)]
        );
        // CR 608.2b: The copy exists but its target is illegal on resolution.
        finish(&mut r);
        for id in [own, other] {
            assert_eq!(r.state().objects[&id].power(Reader::Outside), Some(4));
            assert!(!r.state().objects[&id].has_keyword(&Keyword::Hexproof));
        }
    }
}

fn cast_precursor(mut s: GameScenario) -> (GameRunner, [ObjectId; 3]) {
    let db = shared_card_db().unwrap();
    let golem = s.add_real_card(P0, "Precursor Golem", Zone::Hand, db);
    let mut r = s.build();
    r.cast(golem).commit();
    finish(&mut r);
    let tokens: Vec<_> = r
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| r.state().objects[id].is_token)
        .collect();
    let [a, b] = tokens.try_into().expect("Precursor's two tokens");
    (r, [golem, a, b])
}

fn assert_members(r: &GameRunner, members: &[ObjectId], positions: usize) {
    let start = r.state().stack.len() - members.len();
    for member in members {
        let expected = vec![TargetRef::Object(*member); positions];
        assert!(
            r.state()
                .stack
                .iter()
                .skip(start)
                .any(|entry| { declared_targets_in_chain(entry.ability().unwrap()) == expected }),
            "missing copy for {member:?}"
        );
    }
}

fn assert_sizes(r: &GameRunner, sizes: &[(ObjectId, i32)]) {
    for &(id, size) in sizes {
        let obj = &r.state().objects[&id];
        assert_eq!(obj.zone, Zone::Battlefield);
        assert_eq!(obj.power(Reader::Outside), Some(size), "{id:?}");
        assert_eq!(obj.toughness(Reader::Outside), Some(size), "{id:?}");
    }
}

// CR 707.10d: Any one Golem can be the original target, across controllers.
#[test]
fn precursor_excludes_only_the_targeted_golem() {
    let db = shared_card_db().unwrap();
    assert!(card_face_coverage(db.get_face_by_name("Precursor Golem").unwrap()).is_supported());
    for index in [1, 0, 3] {
        let mut s = table();
        let stone = s.add_real_card(P1, "Stone Golem", Zone::Battlefield, db);
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let (mut r, [g, a, b]) = cast_precursor(s);
        let mut members = vec![g, a, b, stone];
        r.cast(growth).target_object(members.remove(index)).commit();
        copies(&mut r, g, 3);
        assert_members(&r, &members, 1);
        finish(&mut r);
        assert_sizes(&r, &[(g, 6), (a, 6), (b, 6), (stone, 7)]);
    }
}

// CR 115.7d: Change the spell's target while its cast trigger waits.
fn redirect_growth(r: &mut GameRunner, redirect: ObjectId, growth: ObjectId, to: ObjectId) {
    r.act(GameAction::PassPriority).unwrap();
    r.cast(redirect).target_object(growth).commit();
    r.pass_both_players();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::RetargetChoice { player: P1, .. }
    ));
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(to))],
    })
    .unwrap();
    assert_eq!(
        declared_targets_in_chain(r.state().stack[0].ability().unwrap()),
        [TargetRef::Object(to)]
    );
}

// CR 608.2k + CR 608.2h: The cast target stays fixed even if the spell leaves.
#[test]
fn precursor_keeps_the_cast_target_after_redirect_counter_and_restore() {
    let db = shared_card_db().unwrap();
    for (redirected, countered, round_trip) in [
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let mut s = table();
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let redirect = s.add_real_card(P1, "Redirect", Zone::Hand, db);
        let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
        let (mut r, [g, a, b]) = cast_precursor(s);
        r.cast(growth).target_object(a).commit();
        trigger(&r, g);
        if redirected {
            redirect_growth(&mut r, redirect, growth, b);
        }
        if round_trip {
            r = GameRunner::from_state(restore(&save(&r)).unwrap());
        }
        if countered {
            counter_original(&mut r, g, growth, counter);
        }
        copies(&mut r, g, 2);
        assert_members(&r, &[g, b], 1);
        finish(&mut r);
        assert_sizes(&r, &[(g, 6), (a, 3), (b, if countered { 6 } else { 9 })]);
    }
}

// CR 608.2k: Zada's "other" still refers to Zada.
#[test]
fn zada_redirect_keeps_the_source_excluded() {
    let db = shared_card_db().unwrap();
    let (mut s, zada) = board();
    let bears = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let redirect = s.add_real_card(P1, "Redirect", Zone::Hand, db);
    let mut r = s.build();
    r.cast(growth).target_object(zada).commit();
    trigger(&r, zada);
    redirect_growth(&mut r, redirect, growth, bears);
    copies(&mut r, zada, 1);
    assert_members(&r, &[bears], 1);
    finish(&mut r);
    assert_sizes(&r, &[(zada, 3), (bears, 8)]);
}

// CR 400.7 + CR 608.2b: The returned Golem gets a copy. The original misses.
#[test]
fn precursor_copies_onto_a_blinked_target() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    let g = s.add_real_card(P0, "Precursor Golem", Zone::Battlefield, db);
    let stone = s.add_real_card(P0, "Stone Golem", Zone::Battlefield, db);
    let land = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let flicker = s.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
    let mut r = s.build();
    let before = r.state().objects[&stone].incarnation;
    r.cast(growth).target_object(stone).commit();
    trigger(&r, g);
    r.cast(flicker).target_objects(&[stone, land]).commit();
    r.resolve_top();
    assert_ne!(r.state().objects[&stone].incarnation, before);
    copies(&mut r, g, 2);
    assert_members(&r, &[g, stone], 1);
    finish(&mut r);
    assert_sizes(&r, &[(g, 6), (stone, 7)]);
}

// CR 115.9c + CR 707.10d: Count distinct objects and retarget every position.
#[test]
fn precursor_agony_warp_requires_one_distinct_golem() {
    let db = shared_card_db().unwrap();
    for split in [false, true] {
        let mut s = table();
        let warp = s.add_real_card(P0, "Agony Warp", Zone::Hand, db);
        let (mut r, [g, a, b]) = cast_precursor(s);
        r.cast(warp)
            .target_objects(&[a, if split { b } else { a }])
            .commit();
        if split {
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].id, warp);
        } else {
            copies(&mut r, g, 2);
            assert_members(&r, &[g, b], 2);
        }
        finish(&mut r);
        assert_eq!(
            r.state().objects[&g].zone,
            if split {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
    }
}

// CR 603.2 + CR 603.3b: Both Precursors trigger, and their controller orders the triggers.
#[test]
fn two_precursors_each_exclude_the_same_token() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    let h = s.add_real_card(P0, "Precursor Golem", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let (mut r, [g, a, b]) = cast_precursor(s);
    // The cast driver stops at the trigger-order prompt.
    r.act(GameAction::CastSpell {
        object_id: growth,
        card_id: r.state().objects[&growth].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap();
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(a)),
    })
    .unwrap();
    let WaitingFor::OrderTriggers { triggers, .. } = &r.state().waiting_for else {
        panic!("expected two triggers to order");
    };
    assert_eq!(triggers.len(), 2);
    r.act(GameAction::OrderTriggers { order: vec![0, 1] })
        .unwrap();
    assert_eq!(r.state().stack.len(), 3);
    let first = r.state().stack[2].source_id;
    assert!([g, h].contains(&first));
    copies(&mut r, first, 3);
    assert_members(&r, &[g, h, b], 1);
    for _ in 0..3 {
        r.resolve_top();
    }
    copies(&mut r, if first == g { h } else { g }, 3);
    assert_members(&r, &[g, h, b], 1);
    finish(&mut r);
    assert_sizes(&r, &[(g, 9), (h, 9), (a, 6), (b, 9)]);
}

// CR 800.4a + CR 800.4d: The trigger outlives the spell's caster, who makes no copies.
#[test]
fn precursor_copies_only_for_a_caster_still_in_the_game() {
    let db = shared_card_db().unwrap();
    for leaves in [false, true] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(P0, vec![mana(ManaType::Green)]);
        let g = s.add_real_card(P1, "Precursor Golem", Zone::Battlefield, db);
        let stone = s.add_real_card(P1, "Stone Golem", Zone::Battlefield, db);
        let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
        let mut r = s.build();
        r.cast(growth).target_object(stone).commit();
        trigger(&r, g);
        if leaves {
            r.act(GameAction::Concede { player_id: P0 }).unwrap();
            trigger(&r, g);
            assert_eq!(r.state().stack.len(), 1);
            copies(&mut r, g, 0);
        } else {
            r.pass_holding_team().unwrap();
            copies(&mut r, g, 1);
            assert_members(&r, &[g], 1);
        }
        finish(&mut r);
        let sizes = if leaves {
            [(g, 3), (stone, 4)]
        } else {
            [(g, 6), (stone, 7)]
        };
        assert_sizes(&r, &sizes);
    }
}

const MIRRORWING: &str = "Mirrorwing Dragon";

fn growth_board(s: &mut GameScenario, owner: PlayerId) -> (ObjectId, [ObjectId; 2], ObjectId) {
    let db = shared_card_db().unwrap();
    let dragon = s.add_real_card(owner, MIRRORWING, Zone::Battlefield, db);
    let bears = [(); 2].map(|_| s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    (dragon, bears, growth)
}

fn mirrorwing_trigger(r: &GameRunner, dragon: ObjectId, controller: PlayerId) {
    trigger(r, dragon);
    assert_eq!(r.state().stack.back().unwrap().controller, controller);
}

// Stop after one priority round, even when the trigger grew the stack.
fn pass_mirrorwing(
    r: &mut GameRunner,
    dragon: ObjectId,
    controller: PlayerId,
    passes: usize,
    staff: Option<PlayerId>,
) -> Vec<GameEvent> {
    mirrorwing_trigger(r, dragon, controller);
    let mut events = Vec::new();
    for _ in 0..passes {
        events.extend(r.pass_holding_team().unwrap());
    }
    if let Some(copier) = staff {
        assert!(
            matches!(r.state().waiting_for, WaitingFor::CopyRetarget { player, .. } if player == copier)
        );
        events.extend(r.act(GameAction::KeepAllCopyTargets).unwrap().events);
    }
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(r.state().resolving_stack_entry.is_none());
    events
}

// CR 707.10 + CR 707.10d: Each member gets a copy, without a cast.
fn check_mirrorwing_copies(
    r: &GameRunner,
    events: &[GameEvent],
    original: ObjectId,
    caster: PlayerId,
    dragon: ObjectId,
    positions: usize,
    members: &[ObjectId],
) {
    let stack = &r.state().stack;
    let start = stack
        .iter()
        .position(|e| e.id == original)
        .expect("original on stack");
    assert_eq!(stack.len(), start + 1 + members.len());
    let spell = &stack[start];
    assert_eq!(spell.controller, caster);
    assert_eq!(
        declared_targets_in_chain(spell.ability().unwrap()),
        vec![TargetRef::Object(dragon); positions]
    );
    let mut copied = Vec::new();
    for event in events {
        if let GameEvent::SpellCopied {
            original_id,
            controller,
            object_id,
            ..
        } = event
        {
            assert_eq!((*original_id, *controller), (original, caster));
            copied.push(*object_id);
        }
    }
    assert_eq!(copied.len(), members.len());
    for entry in stack.iter().skip(start + 1) {
        assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));
        assert_eq!(entry.controller, caster);
        assert!(r.state().objects[&entry.id].is_token);
        assert!(copied.contains(&entry.id));
        assert!(
            !events.iter().any(
                |e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == entry.id)
            ),
            "copy was cast"
        );
    }
    assert_members(r, members, positions);
}

fn check_pt(r: &GameRunner, id: ObjectId, pt: (i32, i32)) {
    let obj = &r.state().objects[&id];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert_eq!(
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside)),
        (Some(pt.0), Some(pt.1)),
        "{id:?}"
    );
}

fn cast_growth(r: &mut GameRunner, growth: ObjectId, dragon: ObjectId, controller: PlayerId) {
    r.cast(growth).target_object(dragon).commit();
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[0].id, growth);
    mirrorwing_trigger(r, dragon, controller);
}

fn finish_growth(
    r: &mut GameRunner,
    growth: ObjectId,
    dragon: ObjectId,
    bears: [ObjectId; 2],
    events: &[GameEvent],
) {
    assert_eq!(r.state().stack[0].id, growth);
    check_mirrorwing_copies(r, events, growth, P0, dragon, 1, &bears);
    finish(r);
    assert_sizes(r, &bears.map(|id| (id, 5)));
    assert_eq!(r.state().objects[&growth].zone, Zone::Graveyard);
}

// CR 707.10d + CR 603.3: The Bear's sacrifice goes above the copy that targets it.
#[test]
fn mirrorwing_copy_sacrifices_bear_before_growth() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    let dragon = s.add_real_card(P1, MIRRORWING, Zone::Battlefield, db);
    let bear = s.add_real_card(P0, "Phantasmal Bear", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P1);
    let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
    let stack = &r.state().stack;
    assert_eq!(stack[0].id, growth);
    assert_eq!(
        declared_targets_in_chain(stack[0].ability().unwrap()),
        [TargetRef::Object(dragon)]
    );
    let copy = stack[1].id;
    assert_eq!(
        declared_targets_in_chain(stack[1].ability().unwrap()),
        [TargetRef::Object(bear)]
    );
    let copied: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::SpellCopied {
                object_id,
                original_id,
                controller,
                ..
            } => Some((*object_id, *original_id, *controller)),
            _ => None,
        })
        .collect();
    assert_eq!(copied, [(copy, growth, P0)]);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == copy)));
    assert_eq!(
        stack.len(),
        3,
        "expected the Bear's sacrifice trigger above the Growth copy"
    );
    trigger(&r, bear);
    assert_bear_target(&events, copy, bear);
    r.resolve_top();
    assert_eq!(r.state().objects[&bear].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(
        [r.state().stack[0].id, r.state().stack[1].id],
        [growth, copy]
    );
    // CR 608.2b: Only the copy has lost its target.
    let mut resolved = r.pass_holding_team().unwrap();
    resolved.extend(r.pass_holding_team().unwrap());
    assert!(resolved.iter().any(|e| matches!(
        e,
        GameEvent::StackResolved {
            object_id,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        } if *object_id == copy
    )));
    finish(&mut r);
    check_pt(&r, dragon, (7, 8));
}

#[test]
fn mirrorwing_caster_controls_copies_and_creatures() {
    let mut s = table();
    let (dragon, bears, growth) = growth_board(&mut s, P1);
    let other = s.add_real_card(
        P1,
        "Grizzly Bears",
        Zone::Battlefield,
        shared_card_db().unwrap(),
    );
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P1);
    let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
    finish_growth(&mut r, growth, dragon, bears, &events);
    assert_sizes(&r, &[(other, 2)]);
    check_pt(&r, dragon, (7, 8));
}

#[test]
fn mirrorwing_excludes_the_casters_own_dragon() {
    let mut s = table();
    let (dragon, bears, growth) = growth_board(&mut s, P0);
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P0);
    let events = pass_mirrorwing(&mut r, dragon, P0, 2, None);
    finish_growth(&mut r, growth, dragon, bears, &events);
    check_pt(&r, dragon, (7, 8));
}

// CR 702.18a: Shroud rules out a member even for its controller.
#[test]
fn mirrorwing_skips_shroud() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    let (dragon, bears, growth) = growth_board(&mut s, P1);
    let other = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mongoose = s.add_real_card(P0, "Nimble Mongoose", Zone::Battlefield, db);
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P1);
    assert!(r.state().objects[&mongoose].has_keyword(&Keyword::Shroud));
    let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
    finish_growth(&mut r, growth, dragon, bears, &events);
    assert_sizes(&r, &[(other, 2), (mongoose, 1)]);
    check_pt(&r, dragon, (7, 8));
}

// CR 113.7a: The first trigger survives the Dragon's death.
#[test]
fn mirrorwing_murder_leaves_growth_trigger() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    s.with_mana_pool(P1, vec![mana(ManaType::Black); 3]);
    let (dragon, bears, growth) = growth_board(&mut s, P1);
    let other = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let murder = s.add_real_card(P1, "Murder", Zone::Hand, db);
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P1);
    let pending = r.state().stack[1].id;
    r.pass_holding_team().unwrap();
    assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P1 });
    r.cast(murder).target_object(dragon).commit();
    assert_eq!(r.state().stack.len(), 4);
    assert_eq!(r.state().stack[2].id, murder);
    let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
    check_mirrorwing_copies(&r, &events, murder, P1, dragon, 1, &[other]);
    r.resolve_top();
    assert_eq!(r.state().objects[&other].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.back().unwrap().id, murder);
    r.resolve_top();
    assert_eq!(r.state().objects[&dragon].zone, Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[1].id, pending);
    assert_sizes(&r, &bears.map(|id| (id, 2)));
    let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
    finish_growth(&mut r, growth, dragon, bears, &events);
}

// CR 614.1a: Only the copier's Staff adds a copy.
#[test]
fn mirrorwing_staff_follows_the_copier() {
    let db = shared_card_db().unwrap();
    for owner in [P0, P1] {
        let mut s = table();
        let (dragon, bears, growth) = growth_board(&mut s, P1);
        let other = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        s.add_real_card(owner, "Twinning Staff", Zone::Battlefield, db);
        let mut r = s.build();
        cast_growth(&mut r, growth, dragon, P1);
        let events = pass_mirrorwing(&mut r, dragon, P1, 2, (owner == P0).then_some(P0));
        let mut targets = bears.to_vec();
        if owner == P0 {
            targets.push(dragon);
        }
        check_mirrorwing_copies(&r, &events, growth, P0, dragon, 1, &targets);
        finish(&mut r);
        assert_sizes(&r, &[(bears[0], 5), (bears[1], 5), (other, 2)]);
        check_pt(&r, dragon, if owner == P0 { (10, 11) } else { (7, 8) });
    }
}

// CR 800.4a + CR 800.4d: The surviving trigger makes no copies for a departed caster.
#[test]
fn mirrorwing_caster_concedes() {
    let db = shared_card_db().unwrap();
    for leaves in [false, true] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(P0, vec![mana(ManaType::Green)]);
        let (dragon, bears, growth) = growth_board(&mut s, P1);
        let other = s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let mut r = s.build();
        cast_growth(&mut r, growth, dragon, P1);
        if leaves {
            let pending = r.state().stack[1].id;
            r.act(GameAction::Concede { player_id: P0 }).unwrap();
            assert_eq!(r.state().stack.len(), 1);
            assert_eq!(r.state().stack[0].id, pending);
            let events = pass_mirrorwing(&mut r, dragon, P1, 2, None);
            assert!(!events
                .iter()
                .any(|e| matches!(e, GameEvent::SpellCopied { .. })));
            assert!(r.state().stack.is_empty());
            finish(&mut r);
            check_pt(&r, dragon, (4, 5));
        } else {
            let events = pass_mirrorwing(&mut r, dragon, P1, 3, None);
            finish_growth(&mut r, growth, dragon, bears, &events);
            check_pt(&r, dragon, (7, 8));
        }
        assert_sizes(&r, &[(other, 2)]);
    }
}

// CR 115.9c + CR 707.10d: A member must be legal for every target position.
#[test]
fn mirrorwing_all_positions_require_the_same_legal_member() {
    let db = shared_card_db().unwrap();
    for (name, count) in [
        ("Seeds of Strength", 3),
        ("Agony Warp", 2),
        ("Wing Puncture", 2),
    ] {
        let mut s = table();
        let [dragon, spider, angel] = [MIRRORWING, "Giant Spider", "Serra Angel"]
            .map(|n| s.add_real_card(P0, n, Zone::Battlefield, db));
        let spell = s.add_real_card(P0, name, Zone::Hand, db);
        let mut r = s.build();
        r.cast(spell).target_objects(&vec![dragon; count]).commit();
        assert_eq!(r.state().stack.len(), 2);
        assert_eq!(r.state().stack[0].id, spell);
        let events = pass_mirrorwing(&mut r, dragon, P0, 2, None);
        let members = [angel, spider];
        let eligible = if name == "Wing Puncture" { 1 } else { 2 };
        check_mirrorwing_copies(&r, &events, spell, P0, dragon, count, &members[..eligible]);
        finish(&mut r);
        match name {
            "Seeds of Strength" => {
                check_pt(&r, spider, (5, 7));
                check_pt(&r, angel, (7, 7));
                check_pt(&r, dragon, (7, 8));
            }
            "Agony Warp" => {
                check_pt(&r, spider, (-1, 1));
                check_pt(&r, angel, (1, 1));
                check_pt(&r, dragon, (1, 2));
            }
            "Wing Puncture" => {
                assert_eq!(r.state().objects[&angel].zone, Zone::Graveyard);
                assert_eq!(r.state().objects[&dragon].damage_marked(Reader::Outside), 4);
                check_pt(&r, spider, (2, 4));
            }
            _ => unreachable!(),
        }
    }
}

// CR 400.7: Flicker returns a new Dragon eligible for a copy.
#[test]
fn mirrorwing_blinked_dragon_is_a_new_member() {
    let db = shared_card_db().unwrap();
    let mut s = table();
    let dragon = s.add_real_card(P0, MIRRORWING, Zone::Battlefield, db);
    let bear = s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let island = s.add_real_card(P0, "Island", Zone::Battlefield, db);
    let growth = s.add_real_card(P0, "Giant Growth", Zone::Hand, db);
    let flicker = s.add_real_card(P0, "Ghostly Flicker", Zone::Hand, db);
    let mut r = s.build();
    cast_growth(&mut r, growth, dragon, P0);
    let before = r.state().objects[&dragon].incarnation;
    let pending = r.state().stack[1].id;
    r.cast(flicker).target_objects(&[dragon, island]).commit();
    assert_eq!(r.state().stack.len(), 3);
    assert_eq!(r.state().stack[2].id, flicker);
    assert_eq!(
        declared_targets_in_chain(top(&r)),
        vec![TargetRef::Object(dragon), TargetRef::Object(island)]
    );
    r.resolve_top();
    assert_ne!(r.state().objects[&dragon].incarnation, before);
    assert_eq!(r.state().stack.len(), 2);
    assert_eq!(r.state().stack[1].id, pending);
    let events = pass_mirrorwing(&mut r, dragon, P0, 2, None);
    check_mirrorwing_copies(&r, &events, growth, P0, dragon, 1, &[dragon, bear]);
    finish(&mut r);
    check_pt(&r, dragon, (7, 8));
    assert_sizes(&r, &[(bear, 5)]);
}

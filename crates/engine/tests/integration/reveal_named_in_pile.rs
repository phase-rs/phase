//! Stomping Slabs checks the disclosure before the cards go to the bottom.
use crate::support::{
    advance_until_stack_empty_and_collect_events, assert_damage_dealt, restore, save,
    shared_card_db,
};
use engine::game::coverage::card_face_coverage;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityCondition, Effect, QuantityExpr, QuantityRef, ResolvedAbility, TargetFilter, TargetRef,
    TypeFilter, TypedFilter,
};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SLABS: &str = "Stomping Slabs";
const SEVENTH: [&str; 9] = [
    "Island",
    "Forest",
    "Mountain",
    "Plains",
    "Swamp",
    "Shock",
    SLABS,
    "Lightning Bolt",
    "Hill Giant",
];

// CR 601.2c: announce the target before the reveal can establish a match.
fn cast(library: &[&str], creature: bool) -> (GameRunner, ObjectId, TargetRef) {
    let db = shared_card_db().unwrap();
    let face = db.get_face_by_name(SLABS).unwrap();
    // The missing "in any order" choice is the card's one recorded gap.
    let coverage = card_face_coverage(face);
    let gaps: Vec<_> = coverage.gaps.iter().map(|g| g.handler.as_str()).collect();
    assert_eq!(gaps, ["Misparse:dropped_qualifier"]);
    assert_eq!(face.abilities.len(), 1);
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
    );
    let spell = scenario.add_real_card(P0, SLABS, Zone::Hand, db);
    let victim =
        creature.then(|| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let ids: Vec<_> = library
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Library, db))
        .collect();
    let mut runner = scenario.build();
    let target = if let Some(id) = victim {
        runner.cast(spell).target_object(id).commit();
        TargetRef::Object(id)
    } else {
        runner.cast(spell).target_player(P1).commit();
        TargetRef::Player(P1)
    };
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner
            .state()
            .library_of(P0)
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        ids
    );
    (runner, spell, target)
}

// CR 701.20a + CR 609.3: disclose exactly the available prefix. The
// untouched suffix keeps its order. The bottom pile is compared as a set.
fn resolve(
    runner: &mut GameRunner,
    spell: ObjectId,
    target: TargetRef,
    hit: bool,
) -> Vec<ObjectId> {
    let before: Vec<_> = runner.state().library_of(P0).iter().copied().collect();
    let (shown, untouched) = before.split_at(before.len().min(7));
    let events = advance_until_stack_empty_and_collect_events(runner);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
    let disclosures: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.as_slice())),
            _ => None,
        })
        .collect();
    if shown.is_empty() {
        assert!(disclosures.is_empty());
    } else {
        assert_eq!(disclosures, [(P0, shown)]);
    }
    let after: Vec<_> = runner.state().library_of(P0).iter().copied().collect();
    let (top, bottom) = after.split_at(untouched.len());
    assert_eq!(top, untouched);
    let mut expected = shown.to_vec();
    let mut actual = bottom.to_vec();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::DamageDealt { .. }))
            .count(),
        usize::from(hit)
    );
    if hit {
        assert_damage_dealt(&events, spell, target, 7, false);
    }
    after
}

// This replays a committed spell. No count has been bound at save time.
fn check_replay(library: &[&str], hit: bool) {
    let (mut runner, spell, target) = cast(library, false);
    let mut replay = GameRunner::from_state(restore(&save(&runner)).unwrap());
    let uninterrupted = resolve(&mut runner, spell, target.clone(), hit);
    assert_eq!(resolve(&mut replay, spell, target, hit), uninterrupted);
}

#[test]
fn seventh_position_hits_the_announced_player() {
    check_replay(&SEVENTH, true);
}

#[test]
fn eighth_position_misses_the_announced_player() {
    let mut library = SEVENTH;
    library.swap(6, 7);
    check_replay(&library, false);
}

#[test]
fn short_library_with_and_without_a_match() {
    let libraries: [(&[&str], bool); 3] = [
        (&["Island", "Forest", SLABS], true),
        (&["Island", "Forest", "Mountain"], false),
        (&[], false),
    ];
    for (library, hit) in libraries {
        let (mut runner, spell, target) = cast(library, false);
        resolve(&mut runner, spell, target, hit);
    }
}

#[test]
fn two_matches_damage_the_announced_creature_once() {
    let mut library = SEVENTH;
    library[0] = SLABS;
    let (mut runner, spell, target) = cast(&library, true);
    resolve(&mut runner, spell, target, true);
}

// Synthetic: no printed card puts a second instruction under this guard.
// Nearest printed form: Stomping Slabs' single damage instruction. A second
// instruction carrying the same check must read the same reveal. A third with
// a land check must not: five lands were revealed, none are in the remainder.
#[test]
fn every_instruction_under_the_guard_reads_the_reveal() {
    let (mut runner, spell, target) = cast(&SEVENTH, false);
    let reveal = runner.state_mut().stack[0].ability_mut().unwrap();
    let placement = reveal.sub_ability.as_deref_mut().unwrap();
    let damage = placement.sub_ability.as_deref_mut().unwrap();
    let mut gain = damage.clone();
    gain.effect = Effect::GainLife {
        amount: QuantityExpr::Fixed { value: 7 },
        player: TargetFilter::Controller,
    };
    let mut land_gain = gain.clone();
    set_land_check(&mut land_gain);
    gain.sub_ability = Some(Box::new(land_gain));
    damage.sub_ability = Some(Box::new(gain));
    let life = runner.state().players[0].life;
    resolve(&mut runner, spell, target, true);
    assert_eq!(runner.state().players[0].life, life + 7);
}

// Synthetic: no printed card tests a land count over this pile, and the
// parser refuses that guard. This pins the binder's restriction: it freezes
// only the literal-name check, so a count it does not recognize stays live
// (five lands were revealed, none are in the remainder).
#[test]
fn unrelated_count_stays_live_after_placement() {
    let (mut runner, spell, target) = cast(&SEVENTH, false);
    let reveal = runner.state_mut().stack[0].ability_mut().unwrap();
    let placement = reveal.sub_ability.as_deref_mut().unwrap();
    set_land_check(placement.sub_ability.as_deref_mut().unwrap());
    resolve(&mut runner, spell, target, false);
}

fn set_land_check(node: &mut ResolvedAbility) {
    let Some(AbilityCondition::QuantityCheck {
        lhs:
            QuantityExpr::Ref {
                qty: QuantityRef::FilteredTrackedSetSize { filter, .. },
            },
        ..
    }) = node.condition.as_mut()
    else {
        panic!("expected a live count before resolution");
    };
    **filter = TargetFilter::Typed(TypedFilter::new(TypeFilter::Land));
}

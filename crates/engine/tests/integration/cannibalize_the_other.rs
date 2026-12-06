//! Cannibalize: "Choose two target creatures controlled by the same player.
//! Exile one of those creatures and put two +1/+1 counters on the other."
//! CR 608.2c + CR 608.2d: the controller picks which announced target is
//! exiled; "the other" is the unpicked target, which stays on the battlefield
//! and receives the counters (CR 400.7: the exiled object is a new object).
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Effect, TargetFilter, ZoneChoiceCandidateSource};
use engine::types::zones::Zone;

#[test]
fn cannibalize_other_target_gets_the_counters() {
    let parsed = parse_oracle_text(
        "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.",
        "Cannibalize",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let head = &parsed.abilities[0];
    assert!(matches!(&*head.effect, Effect::TargetOnly { .. }));
    let choose = head.sub_ability.as_deref().expect("pick step");
    assert!(
        matches!(
            &*choose.effect,
            Effect::ChooseFromZone {
                count: 1,
                zone: Zone::Battlefield,
                candidate_source: ZoneChoiceCandidateSource::ParentTargets,
                ..
            }
        ),
        "got {:?}",
        choose.effect
    );
    let exile = choose.sub_ability.as_deref().expect("exile step");
    assert!(
        matches!(
            &*exile.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "got {:?}",
        exile.effect
    );
    let counters = exile.sub_ability.as_deref().expect("counter step");
    assert!(
        matches!(
            &*counters.effect,
            Effect::PutCounter {
                target: TargetFilter::ParentTarget,
                ..
            }
        ),
        "the other must be the unexiled target, got {:?}",
        counters.effect
    );
}

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

/// Resolve Cannibalize through the production cast pipeline, exiling `exile_first`
/// (true: the first target; false: the second).
fn resolve_cannibalize(exile_first: bool) {
    resolve_cannibalize_with(exile_first, |scenario| {
        let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
        let b = scenario.add_creature(P1, "Bear B", 2, 2).id();
        (a, b)
    });
}

const CANNIBALIZE_ORACLE: &str = "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.";

fn resolve_cannibalize_with(
    exile_first: bool,
    setup: impl FnOnce(&mut GameScenario) -> (ObjectId, ObjectId),
) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let (a, b) = setup(&mut scenario);
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Cannibalize",
            false,
            "Choose two target creatures controlled by the same player. Exile one of those creatures and put two +1/+1 counters on the other.",
        )
        .id();
    let mut runner = scenario.build();
    let (exiled, kept) = if exile_first { (a, b) } else { (b, a) };
    runner.cast(spell).target_objects(&[a, b]).resolve();
    // CR 608.2d: P0 (the caster) is offered exactly the two announced targets.
    match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0, "prompt must go to caster, not P1");
            assert_eq!(cards.len(), 2, "exactly two candidates");
        }
        other => panic!("expected ChooseFromZoneChoice, got {:?}", other),
    }
    runner
        .act(GameAction::SelectCards {
            cards: vec![exiled],
        })
        .expect("pick which target is exiled");
    let state = runner.state();
    assert_eq!(
        state.objects[&exiled].zone,
        Zone::Exile,
        "picked target is exiled"
    );
    assert_eq!(
        state.objects[&kept].zone,
        Zone::Battlefield,
        "the other stays"
    );
    assert_eq!(
        state.objects[&kept]
            .counters
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0),
        2,
        "the other target receives the counters"
    );
    // spell finished resolving
    assert!(
        runner.state().stack.is_empty(),
        "stack empty after resolution"
    );
}

#[test]
fn cannibalize_exiles_pick_and_counters_the_other() {
    resolve_cannibalize(true);
    resolve_cannibalize(false);
}

/// CR 115.1 + CR 601.2c: "controlled by the same player" reads CONTROLLERS, so
/// two creatures with the same owner but different controllers are rejected at
/// announcement.
#[test]
fn cannibalize_rejects_targets_with_different_controllers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P1, "Bear A", 2, 2).id();
    // Same owner as A, but controlled by P0.
    let b = scenario
        .add_creature(P1, "Bear B", 2, 2)
        .controlled_by(P0)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cannibalize", false, CANNIBALIZE_ORACLE)
        .id();
    let mut runner = scenario.build();
    assert!(
        runner
            .cast(spell)
            .target_objects(&[a, b])
            .try_resolve()
            .is_err(),
        "targets with different controllers must be rejected"
    );
}

/// The converse: different OWNERS but the same controller satisfies the
/// restriction, and the full exile + counters resolution still works.
#[test]
fn cannibalize_accepts_same_controller_with_different_owners() {
    resolve_cannibalize_with(true, |scenario| {
        let a = scenario
            .add_creature(P1, "Bear A", 2, 2)
            .controlled_by(P0)
            .id();
        let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
        (a, b)
    });
}

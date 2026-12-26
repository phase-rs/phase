//! Mirror Box — "Each nontoken creature you control gets +1/+1 for each other
//! creature you control with the same name as that creature."
//!
//! Regression coverage for `FilterProp::SameNameAsParentTarget` in per-recipient
//! layer evaluation (CR 613.4c). The ability is a passive static with no resolving
//! `ResolvedAbility` on the stack, so `source.ability` is `None`; the parent-target
//! referent ("that creature") must fall back to the per-recipient object being
//! modified, mirroring `FilterProp::Another`'s `recipient_id` branch. Before the
//! fix the same-name count evaluated to 0 and the bonus never applied (#3254).
//!
//! Drives the REAL parse → synthesis → layer pipeline with the full Oracle text
//! (all three abilities) and reads back the EFFECTIVE post-`evaluate_layers`
//! power/toughness — a runtime test, not an AST-shape test.

use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

const MIRROR_BOX: &str = "The \"legend rule\" doesn't apply to permanents you control.\nEach legendary creature you control gets +1/+1.\nEach nontoken creature you control gets +1/+1 for each other creature you control with the same name as that creature.";

fn effective_pt(runner: &mut GameRunner, id: ObjectId) -> (i32, i32) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    live_pt(runner, id)
}

/// Read the layer-derived values WITHOUT forcing a full pass — entry
/// escalation must have already re-resolved them through the normal path.
fn live_pt(runner: &GameRunner, id: ObjectId) -> (i32, i32) {
    let obj = &runner.state().objects[&id];
    (
        obj.power(Reader::Outside).expect("creature has power"),
        obj.toughness(Reader::Outside)
            .expect("creature has toughness"),
    )
}

#[test]
fn mirror_box_buffs_each_creature_for_each_other_same_named_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Source: the artifact with its full Oracle text (real parse + synthesis).
    scenario.add_artifact_from_oracle(P0, "Mirror Box", MIRROR_BOX);

    // Two nontoken Grizzly Bears — each sees exactly one other same-named
    // creature it controls, so each gets +1/+1.
    let bear_a = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let bear_b = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    // A token copy of Grizzly Bears: tokens count toward "each other creature"
    // (the count filter has no NonToken prop) but the bonus applies to
    // nontoken creatures only, so the token itself stays 2/2.
    let token_bear = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    // A uniquely-named creature you control — no same-named other, no bonus.
    let solo = scenario
        .add_creature(P0, "Runeclaw Bear", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    // An opponent's Grizzly Bears — excluded by "you control".
    let foe = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();

    let mut runner = scenario.build();

    runner
        .state_mut()
        .objects
        .get_mut(&token_bear)
        .unwrap()
        .is_token = true;

    // Each nontoken bear sees bear_bear + token_bear as the other same-named
    // creatures: +2/+2 → 4/4.
    assert_eq!(
        effective_pt(&mut runner, bear_a),
        (4, 4),
        "bear A gets +1/+1 for each other same-named creature (nontoken bear + token bear)"
    );
    assert_eq!(
        effective_pt(&mut runner, bear_b),
        (4, 4),
        "bear B gets +1/+1 for each other same-named creature (nontoken bear + token bear)"
    );

    // The token counts toward the others' bonus but receives none itself.
    assert_eq!(
        effective_pt(&mut runner, token_bear),
        (2, 2),
        "a token is not a nontoken creature, so it gets no bonus"
    );

    // No other Runeclaw Bear in P0's control: no bonus.
    assert_eq!(
        effective_pt(&mut runner, solo),
        (2, 2),
        "a uniquely-named creature gets no bonus"
    );

    // P1's bear is not controlled by Mirror Box's controller: no bonus, and it
    // does not inflate P0's bears (they would be 5/5 if it counted).
    assert_eq!(
        effective_pt(&mut runner, foe),
        (2, 2),
        "an opponent's creature is unaffected ('you control')"
    );
}

/// F1: entry escalation without a full layer pass. Casting the second Bear
/// through the normal resolution path must update the first Bear via the
/// entry probe — which rebinds existing recipients because the name property
/// now grades `Characteristics` — with no forced pass afterwards. Before the
/// grading fix, a plain entry rederived just the new Bear and left the
/// original at 2/2.
#[test]
fn mirror_box_updates_existing_bear_when_second_bear_enters() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_artifact_from_oracle(P0, "Mirror Box", MIRROR_BOX);

    let first = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let second = scenario
        .add_creature_to_hand_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .id();

    let mut runner = scenario.build();
    assert_eq!(live_pt(&runner, first), (2, 2), "a lone Bear starts 2/2");

    // Cast the second Bear through the normal path and resolve it.
    runner.cast(second).resolve();

    assert_eq!(
        live_pt(&runner, first),
        (3, 3),
        "the existing Bear updates when a same-named creature enters (no full pass forced)"
    );
    assert_eq!(
        live_pt(&runner, second),
        (3, 3),
        "the entering Bear sees the existing one"
    );
}

#[test]
fn mirror_box_scales_with_each_additional_same_named_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    scenario.add_artifact_from_oracle(P0, "Mirror Box", MIRROR_BOX);

    // Three nontoken copies: each sees two others → +2/+2.
    let bears: Vec<ObjectId> = (0..3)
        .map(|_| {
            scenario
                .add_creature(P0, "Grizzly Bears", 2, 2)
                .with_subtypes(vec!["Bear"])
                .id()
        })
        .collect();

    let mut runner = scenario.build();

    for (i, &bear) in bears.iter().enumerate() {
        assert_eq!(
            effective_pt(&mut runner, bear),
            (4, 4),
            "bear {i} gets +2/+2 with two other same-named creatures"
        );
    }
}

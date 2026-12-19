//! Sanctum Lurker (Reality Fracture) — CR 704.5i zero-loyalty exemption and
//! the granted "[+2]: This planeswalker deals 1 damage to each opponent and
//! you gain 1 life." loyalty ability.
//!
//! Oracle text (MTGJSON): "When this creature enters, empower Jace 1.
//! Planeswalkers you control aren't put into their owners' graveyards for
//! having 0 loyalty.
//! Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to
//! each opponent and you gain 1 life.\""

use engine::game::effects::sacrifice::resolve as resolve_sacrifice;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, Effect, QuantityExpr, ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::game_state::GameState;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SANCTUM_LURKER_ORACLE: &str = "When this creature enters, empower Jace 1.\n\
Planeswalkers you control aren't put into their owners' graveyards for having 0 loyalty.\n\
Planeswalkers you control have \"[+2]: This planeswalker deals 1 damage to each opponent and you gain 1 life.\"";

const THEORIST_ORACLE: &str = "At the beginning of each opponent's draw step, you draw a card.\n\
[+1]: Create a 1/1 blue Illusion creature token.\n\
\u{2212}2: For each opponent, return up to one target artifact or creature that player controls to its owner's hand.\n\
\u{2212}6: Draw three cards. Then put X +1/+1 counters on each creature you control, where X is the number of cards in your hand.";

/// The granted loyalty ability is the planeswalker's only +2 loyalty ability
/// in these fixtures (The Theorist's own costs are +1, −2, and −6).
fn granted_plus_two_ability_index(state: &GameState, planeswalker: ObjectId) -> usize {
    state.objects[&planeswalker]
        .abilities
        .iter()
        .position(|ability| matches!(ability.cost, Some(AbilityCost::Loyalty { amount: 2 })))
        .expect("Sanctum Lurker must grant a +2 loyalty ability")
}

/// CR 704.5i: A planeswalker you control with 0 loyalty stays on the
/// battlefield while you control Sanctum Lurker, and its granted [+2] ability
/// can be activated: loyalty rises 0 -> 2, each opponent loses 1 life, and you
/// gain 1 life.
#[test]
fn sanctum_lurker_exempts_zero_loyalty_planeswalker_and_grants_plus_two_ability() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lurker = scenario
        .add_creature_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .id();
    let theorist = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(
        runner.state().objects[&theorist].zone,
        Zone::Battlefield,
        "CR 704.5i: Sanctum Lurker must keep a controlled 0-loyalty planeswalker alive"
    );
    assert_eq!(
        runner.state().objects[&theorist].loyalty(Reader::Outside),
        Some(0)
    );
    assert_eq!(runner.state().objects[&lurker].zone, Zone::Battlefield);

    let ability_index = granted_plus_two_ability_index(runner.state(), theorist);
    let outcome = runner.activate(theorist, ability_index).resolve();

    assert_eq!(
        outcome.state().objects[&theorist].zone,
        Zone::Battlefield,
        "the planeswalker remains on the battlefield after adding loyalty"
    );
    assert_eq!(
        outcome.state().objects[&theorist].loyalty(Reader::Outside),
        Some(2),
        "[+2] must add two loyalty counters"
    );
    assert_eq!(
        outcome.state().players[1].life,
        19,
        "the granted ability must deal 1 damage to each opponent"
    );
    assert_eq!(
        outcome.state().players[0].life,
        21,
        "the granted ability must make you gain 1 life"
    );
}

/// CR 704.5i + CR 109.5: the exemption is scoped to planeswalkers controlled
/// by Sanctum Lurker's controller. An opponent's Sanctum Lurker does not save
/// your 0-loyalty planeswalker, while it does save theirs.
#[test]
fn sanctum_lurker_zero_loyalty_exemption_is_controller_scoped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P1, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"]);
    let own_walker = scenario
        .add_planeswalker_from_oracle(P1, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();
    let opposing_walker = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(
        runner.state().objects[&own_walker].zone,
        Zone::Battlefield,
        "P1's planeswalker is protected by P1's Sanctum Lurker"
    );
    assert_eq!(
        runner.state().objects[&opposing_walker].zone,
        Zone::Graveyard,
        "P0's planeswalker is not protected by P1's Sanctum Lurker"
    );
}

/// CR 704.5i: the exemption is not a lasting marker; once Sanctum Lurker
/// leaves the battlefield, the next state-based action check puts a
/// 0-loyalty planeswalker into its owner's graveyard.
#[test]
fn sanctum_lurker_leaving_ends_zero_loyalty_exemption() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lurker = scenario
        .add_creature_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .id();
    let walker = scenario
        .add_planeswalker_from_oracle(P0, "The Theorist, Jace Beleren", "Jace", 0, THEORIST_ORACLE)
        .id();

    let mut runner = scenario.build();
    evaluate_layers(runner.state_mut());
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&walker].zone, Zone::Battlefield);

    let sacrifice = ResolvedAbility::new(
        Effect::Sacrifice {
            target: TargetFilter::SpecificObject { id: lurker },
            count: QuantityExpr::Fixed { value: 1 }.into(),
            min_count: 0,
        },
        vec![TargetRef::Object(lurker)],
        lurker,
        P0,
    );
    let mut sacrifice_events = Vec::new();
    resolve_sacrifice(runner.state_mut(), &sacrifice, &mut sacrifice_events)
        .expect("Sanctum Lurker can be sacrificed");
    let mut events = Vec::new();
    check_state_based_actions(runner.state_mut(), &mut events);

    assert_eq!(runner.state().objects[&lurker].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&walker].zone,
        Zone::Graveyard,
        "CR 704.5i: without Sanctum Lurker's static, the 0-loyalty planeswalker dies"
    );
}

/// Production cast path: casting Sanctum Lurker triggers "empower Jace 1",
/// creating a 1-loyalty Jace token; the token receives the granted [+2]
/// ability and can activate it for its controller.
#[test]
fn sanctum_lurker_enters_empowers_jace_and_grants_token_plus_two() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, Vec::new()))
            .collect(),
    );
    let lurker = scenario
        .add_creature_to_hand_from_oracle(P0, "Sanctum Lurker", 3, 2, SANCTUM_LURKER_ORACLE)
        .with_subtypes(vec!["Horror"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id();

    let mut runner = scenario.build();
    runner.cast(lurker).resolve();

    assert_eq!(runner.state().objects[&lurker].zone, Zone::Battlefield);
    let jace_token = runner
        .state()
        .objects
        .values()
        .find(|obj| {
            obj.is_token
                && obj.zone == Zone::Battlefield
                && obj.controller == P0
                && obj
                    .card_types
                    .subtypes
                    .iter()
                    .any(|subtype| subtype == "Jace")
        })
        .map(|obj| obj.id)
        .expect("Sanctum Lurker's enters trigger must create a Jace planeswalker token");
    assert_eq!(
        runner.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(1),
        "empower Jace 1 puts one loyalty counter on the new Jace token"
    );

    let ability_index = granted_plus_two_ability_index(runner.state(), jace_token);
    let outcome = runner.activate(jace_token, ability_index).resolve();
    assert_eq!(
        outcome.state().objects[&jace_token].loyalty(Reader::Outside),
        Some(3),
        "the Jace token starts at 1 loyalty and the granted [+2] raises it to 3"
    );
    assert_eq!(outcome.state().players[1].life, 19);
    assert_eq!(outcome.state().players[0].life, 21);
}

//! Issue #7896: Biomancer's Familiar reportedly did not reduce the activation
//! cost of Walking Bulwark, an ARTIFACT creature.
//!
//! Biomancer's Familiar (verbatim Oracle): "Activated abilities of creatures you
//! control cost {2} less to activate. This effect can't reduce the mana in that
//! cost to less than one mana."
//!
//! Walking Bulwark is an Artifact Creature — Golem, so it is a "creature you
//! control" and its `{2}` ability is reduced. The floor clause stops the
//! reduction at one mana, so the rules-correct activation cost is `{1}`, not
//! `{0}` and not the full `{2}`.
//!
//! CR 602.2b: an activated ability's activation cost is the analog of a spell's
//! mana cost for CR 601.2f, which subtracts all cost reductions when the total
//! cost is determined. CR 118.7a: a generic reduction affects only the generic
//! component — Walking Bulwark's `{2}` is entirely generic.
//!
//! Driven through the production activation pipeline
//! (`GameAction::ActivateAbility` via `GameRunner::activate`) with Walking
//! Bulwark from the integration card fixture and Biomancer's Familiar from its
//! verbatim Oracle text.

use engine::database::CardDatabase;
use engine::game::keywords::has_keyword;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityKind;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Oracle text of Biomancer's Familiar (2/2 Mutant).
const BIOMANCERS_FAMILIAR: &str = "Activated abilities of creatures you control cost {2} less to activate. This effect can't reduce the mana in that cost to less than one mana.\n{T}: The next time target creature adapts this turn, it adapts as though it had no +1/+1 counters on it.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load for the Walking Bulwark tests")
}

fn colorless(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

enum Familiar {
    Present,
    Absent,
}

/// P0 controls Walking Bulwark (and, optionally, Biomancer's Familiar) in its
/// precombat main phase with `pool` colorless mana floating.
fn board(familiar: Familiar, pool: usize) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    match familiar {
        Familiar::Present => {
            scenario.add_creature_from_oracle(
                P0,
                "Biomancer's Familiar",
                2,
                2,
                BIOMANCERS_FAMILIAR,
            );
        }
        Familiar::Absent => {}
    }
    let bulwark = scenario.add_real_card(P0, "Walking Bulwark", Zone::Battlefield, db());
    scenario.with_mana_pool(P0, colorless(pool));
    let runner = scenario.build();

    // Reach guard: the card under test really is an artifact creature, which is
    // the axis the report suspects.
    let card_types = &runner.state().objects[&bulwark].card_types;
    assert!(
        card_types.core_types.contains(&CoreType::Artifact)
            && card_types.core_types.contains(&CoreType::Creature),
        "Walking Bulwark must be an artifact creature, got {:?}",
        card_types.core_types
    );
    (runner, bulwark)
}

fn activated_index(runner: &GameRunner, source: ObjectId) -> usize {
    let indices: Vec<usize> = runner.state().objects[&source]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, ability)| matches!(ability.kind, AbilityKind::Activated))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        indices.len(),
        1,
        "Walking Bulwark must parse to exactly one activated ability"
    );
    indices[0]
}

fn pool(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].mana_pool.total()
}

/// Activate Walking Bulwark's ability targeting itself (it has defender), let
/// it resolve, and return the mana spent.
fn activate_on_itself(runner: &mut GameRunner, bulwark: ObjectId) -> usize {
    let before = pool(runner);
    let index = activated_index(runner, bulwark);
    assert!(
        !has_keyword(&runner.state().objects[&bulwark], &Keyword::Haste),
        "precondition: Walking Bulwark starts without haste"
    );
    runner
        .activate(bulwark, index)
        .target_object(bulwark)
        .resolve();
    runner.advance_until_stack_empty();

    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the activation must fully resolve, got {:?}",
        runner.state().waiting_for
    );
    // The ability resolved: its target gained haste until end of turn.
    assert!(
        has_keyword(&runner.state().objects[&bulwark], &Keyword::Haste),
        "the activated ability must resolve and grant haste to its target"
    );
    before - pool(runner)
}

/// The issue's claim: with Biomancer's Familiar, Walking Bulwark's `{2}` ability
/// costs `{1}` (reduced by 2, floored at one mana).
#[test]
fn biomancers_familiar_reduces_walking_bulwark_ability_to_one_mana() {
    let (mut runner, bulwark) = board(Familiar::Present, 2);

    let spent = activate_on_itself(&mut runner, bulwark);

    // CR 602.2b + CR 601.2f: the reduction applies to an artifact creature's
    // activated ability; the Familiar's own floor keeps one mana in the cost.
    assert_eq!(
        spent, 1,
        "Biomancer's Familiar must reduce Walking Bulwark's {{2}} ability to {{1}} \
         (reduced by 2, but not below one mana)"
    );
}

/// The reduced `{1}` cost is affordable with exactly one mana.
#[test]
fn biomancers_familiar_lets_walking_bulwark_activate_with_one_mana() {
    let (mut runner, bulwark) = board(Familiar::Present, 1);

    let spent = activate_on_itself(&mut runner, bulwark);

    assert_eq!(spent, 1);
    assert_eq!(pool(&runner), 0);
}

/// Reach guard for the tests above: without the Familiar, the same activation
/// spends the full `{2}`, so the one-mana spend is caused by the reduction.
#[test]
fn walking_bulwark_ability_costs_two_without_biomancers_familiar() {
    let (mut runner, bulwark) = board(Familiar::Absent, 2);

    let spent = activate_on_itself(&mut runner, bulwark);

    assert_eq!(spent, 2, "Walking Bulwark's ability costs {{2}} unmodified");
}

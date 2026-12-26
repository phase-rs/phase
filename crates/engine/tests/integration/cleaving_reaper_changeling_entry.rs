//! Issue #9615 — Cleaving Reaper's graveyard ability and a Changeling entrant.
//!
//! Cleaving Reaper: "Pay 3 life: Return this card from your graveyard to your
//! hand. Activate only if you had an Angel or Berserker enter the battlefield
//! under your control this turn."
//!
//! CR 702.73a: "Changeling" means "This object is every creature type." So
//! Changeling Outcast entering under your control satisfies the restriction.
//! CR 602.5: a player can't begin to activate an ability that's prohibited
//! from being activated — so with no qualifying entrant the activation is
//! refused even with priority and enough life to pay.
//!
//! Both legs run the printed cards through public actions: the entrant is cast
//! and resolved, then the Reaper's graveyard ability is submitted.

use engine::ai_support::legal_actions_full;
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const STARTING_LIFE: i32 = 20;

/// Cast `entrant` from P0's hand and resolve it, leaving P0 with priority in
/// precombat main and Cleaving Reaper in P0's graveyard.
fn board_after_entry(entrant: &str) -> Option<(GameRunner, ObjectId, ObjectId)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, STARTING_LIFE);
    let reaper = scenario.add_real_card(P0, "Cleaving Reaper", Zone::Graveyard, db);
    let entrant_id = scenario.add_real_card(P0, entrant, Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    // CR 205.3m: a loaded game seeds the creature-type vocabulary from the card
    // corpus (`hydrate_loaded_game_from_card_db`); `GameScenario` does not, and
    // Changeling's "every creature type" expands against that vocabulary.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();

    runner.cast(entrant_id).resolve();
    assert_eq!(
        runner.state().objects[&entrant_id].zone,
        Zone::Battlefield,
        "{entrant} must resolve onto the battlefield under P0's control"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority after the entrant resolves, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[P0.0 as usize].life, STARTING_LIFE);
    Some((runner, reaper, entrant_id))
}

/// Index of the Reaper's single graveyard-activated ability.
fn graveyard_ability_index(runner: &GameRunner, reaper: ObjectId) -> usize {
    let abilities = &runner.state().objects[&reaper].abilities;
    let indices: Vec<usize> = abilities
        .iter()
        .enumerate()
        .filter(|(_, def)| def.activation_zone == Some(Zone::Graveyard))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        indices.len(),
        1,
        "Cleaving Reaper prints exactly one graveyard ability"
    );
    indices[0]
}

fn reaper_activation_offered(runner: &GameRunner, reaper: ObjectId, index: usize) -> bool {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped.get(&reaper).is_some_and(|actions| {
        actions.iter().any(|action| {
            matches!(
                action,
                GameAction::ActivateAbility { source_id, ability_index, .. }
                    if *source_id == reaper && *ability_index == index
            )
        })
    })
}

fn activate_reaper(
    runner: &mut GameRunner,
    reaper: ObjectId,
    index: usize,
) -> Result<(), EngineError> {
    runner
        .act(GameAction::ActivateAbility {
            source_id: reaper,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
}

/// CR 702.73a: Changeling Outcast is an Angel and a Berserker, so the Reaper's
/// ability is offered, costs 3 life, and returns the Reaper to hand.
#[test]
fn changeling_entrant_unlocks_cleaving_reaper_graveyard_return() {
    let Some((mut runner, reaper, _)) = board_after_entry("Changeling Outcast") else {
        return;
    };
    let index = graveyard_ability_index(&runner, reaper);

    assert!(
        reaper_activation_offered(&runner, reaper, index),
        "a Changeling entrant under P0's control must satisfy the Angel-or-Berserker restriction"
    );
    activate_reaper(&mut runner, reaper, index)
        .expect("the Reaper's graveyard ability is legal after a Changeling entered");
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        STARTING_LIFE - 3,
        "activation pays 3 life"
    );

    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&reaper].zone,
        Zone::Hand,
        "resolution returns Cleaving Reaper from the graveyard to P0's hand"
    );
}

/// CR 602.5 control: a non-Angel, non-Berserker entrant (Grizzly Bears) leaves
/// the restriction unmet, so the activation is neither offered nor accepted —
/// with priority held and life to spare.
#[test]
fn non_angel_berserker_entrant_does_not_unlock_cleaving_reaper() {
    let Some((mut runner, reaper, _)) = board_after_entry("Grizzly Bears") else {
        return;
    };
    let index = graveyard_ability_index(&runner, reaper);

    assert!(
        !reaper_activation_offered(&runner, reaper, index),
        "a Bear entering must not satisfy the Angel-or-Berserker restriction"
    );
    assert!(
        activate_reaper(&mut runner, reaper, index).is_err(),
        "the engine must refuse the prohibited activation"
    );
    assert_eq!(runner.state().players[P0.0 as usize].life, STARTING_LIFE);
    assert_eq!(runner.state().objects[&reaper].zone, Zone::Graveyard);
}

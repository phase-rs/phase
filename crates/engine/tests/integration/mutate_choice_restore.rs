//! A game saved as soon as a mutate merge is chosen loads again.
//!
//! Sea-Dasher Octopus: "Mutate {1}{U} / Flash / Whenever this creature deals combat
//! damage to a player, draw a card." It has no "whenever this creature mutates"
//! ability, so nothing follows the merge onto the stack.

use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::game_state::{CastingVariant, GameState, PersistedGameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn db() -> &'static engine::database::card_db::CardDatabase {
    crate::support::shared_card_db().expect("committed printed-card fixture")
}

fn save_and_load(state: &GameState) -> Result<GameState, String> {
    let saved = serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap();
    serde_json::from_value::<PersistedGameState>(saved)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| error.to_string())
}

/// P0 mutates Sea-Dasher Octopus onto their Grizzly Bears during `active`'s main
/// phase and is asked for the side.
fn octopus_merge_offer(active: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        (0..2)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    if active == P1 {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
        runner.act(GameAction::PassPriority).unwrap();
    }
    runner
        .cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .commit();
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, merging_id, target_id }
            if (merging_id, target_id) == (spell, host)
    ));
    (runner, spell, host)
}

/// CR 702.140c + CR 608.3d + CR 117.3b: the merge is the whole of the mutating
/// spell's resolution, so once the side is chosen that spell is no longer
/// resolving, the active player has priority, and the game can be saved there.
#[test]
fn a_game_saved_right_after_the_merge_choice_loads() {
    for active in [P0, P1] {
        for side in [MergeSide::Top, MergeSide::Bottom] {
            let (mut runner, spell, host) = octopus_merge_offer(active);
            save_and_load(runner.state()).expect("the open choice itself can be saved");
            runner
                .act(GameAction::ChooseMutateMergeSide { side })
                .unwrap();
            let state = runner.state();
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: active });
            assert!(state.stack.is_empty());
            let mut expected = [spell, host];
            if matches!(side, MergeSide::Bottom) {
                expected.reverse();
            }
            assert_eq!(state.objects[&host].merged_components, expected);

            let loaded = save_and_load(state).expect("the settled merge can be saved");
            assert_eq!(loaded.objects[&host].merged_components, expected);
            assert_eq!(loaded.waiting_for, state.waiting_for);
            assert!(loaded.resolving_stack_entry.is_none());
        }
    }
}

/// Gemrazer: "Mutate {1}{G}{G} / Reach, trample / Whenever this creature mutates,
/// destroy target artifact or enchantment an opponent controls."
///
/// CR 702.140c + CR 608.3d: the mutating spell has finished resolving before its
/// mutate ability goes on the stack, so a save with that ability waiting loads.
#[test]
fn a_game_saved_with_the_mutate_trigger_on_the_stack_loads() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let chosen = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db());
    let other = scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db());
    scenario.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .cast(spell)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .commit();
    runner.resolve_top();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 1);

    let loaded = save_and_load(runner.state()).expect("the waiting mutate trigger can be saved");
    let mut loaded = GameRunner::from_state(loaded);
    loaded.resolve_top();
    assert_eq!(loaded.state().objects[&chosen].zone, Zone::Graveyard);
    assert_eq!(loaded.state().objects[&other].zone, Zone::Battlefield);
}

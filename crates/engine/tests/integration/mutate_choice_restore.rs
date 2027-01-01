//! A game saved as soon as a mutate merge is chosen loads again.
//!
//! Sea-Dasher Octopus: "Mutate {1}{U} / Flash / Whenever this creature deals combat
//! damage to a player, draw a card." It has no "whenever this creature mutates"
//! ability, so nothing follows the merge onto the stack.
//!
//! Gemrazer: "Mutate {1}{G}{G} / Reach, trample / Whenever this creature mutates,
//! destroy target artifact or enchantment an opponent controls."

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

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// Makes it `active`'s main phase, with priority.
fn give_turn(runner: &mut GameRunner, active: PlayerId) {
    let state = runner.state_mut();
    state.active_player = active;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
}

/// P0 casts `spell` for its mutate cost onto `host`, both players pass, and P0 is
/// asked for the side.
fn merge_offer(runner: &mut GameRunner, spell: ObjectId, host: ObjectId) {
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
}

/// P0 mutates Sea-Dasher Octopus onto their Grizzly Bears during `active`'s main
/// phase and is asked for the side.
fn octopus_merge_offer(active: PlayerId) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    let mut runner = scenario.build();
    if active == P1 {
        give_turn(&mut runner, P1);
        runner.act(GameAction::PassPriority).unwrap();
    }
    merge_offer(&mut runner, spell, host);
    (runner, spell, host)
}

/// CR 702.140e: the top card gives the name, and the Octopus's triggered ability
/// is there on either side.
fn assert_octopus_merge(state: &GameState, host: ObjectId, components: &[ObjectId], top: &str) {
    let merged = &state.objects[&host];
    assert_eq!(merged.zone, Zone::Battlefield);
    assert_eq!(merged.merged_components, components);
    assert_eq!(merged.name, top);
    assert_eq!(merged.trigger_definitions.len(), 1);
}

/// With the stack empty in `active`'s main phase, both players pass.
fn assert_passes_end_the_main_phase(
    runner: &mut GameRunner,
    active: PlayerId,
    other: PlayerId,
    host: ObjectId,
    components: &[ObjectId],
) {
    // CR 117.3d: the next player in turn order receives priority.
    runner.act(GameAction::PassPriority).unwrap();
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: other });
    assert_eq!(state.phase, Phase::PreCombatMain);
    assert_eq!(state.objects[&host].merged_components, components);

    // CR 117.4 + CR 500.2 + CR 117.3a: the phase ends, and the active player
    // receives priority in the next step.
    runner.act(GameAction::PassPriority).unwrap();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert_eq!(state.phase, Phase::BeginCombat);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: active });
    assert_eq!(state.objects[&host].merged_components, components);
}

/// CR 702.140c + CR 608.3d + CR 117.3b: the merge is the whole of the mutating
/// spell's resolution, so once the side is chosen that spell is no longer
/// resolving, the active player has priority, and the game can be saved there.
#[test]
fn a_game_saved_right_after_the_merge_choice_loads() {
    for (active, other) in [(P0, P1), (P1, P0)] {
        for side in [MergeSide::Top, MergeSide::Bottom] {
            let (mut runner, spell, host) = octopus_merge_offer(active);
            save_and_load(runner.state()).expect("the open choice itself can be saved");
            runner
                .act(GameAction::ChooseMutateMergeSide { side })
                .unwrap();
            let (components, top) = match side {
                MergeSide::Top => ([spell, host], "Sea-Dasher Octopus"),
                MergeSide::Bottom => ([host, spell], "Grizzly Bears"),
            };
            let state = runner.state();
            assert_eq!(state.waiting_for, WaitingFor::Priority { player: active });
            assert!(state.stack.is_empty());
            assert!(state.resolving_stack_entry.is_none());
            assert!(state.priority_passes.is_empty());
            assert_octopus_merge(state, host, &components, top);

            let loaded = save_and_load(state).expect("the settled merge can be saved");
            assert_eq!(loaded.waiting_for, state.waiting_for);
            assert!(loaded.resolving_stack_entry.is_none());
            assert_octopus_merge(&loaded, host, &components, top);

            let mut loaded = GameRunner::from_state(loaded);
            for game in [&mut runner, &mut loaded] {
                assert_passes_end_the_main_phase(game, active, other, host, &components);
            }
        }
    }
}

/// On P0's turn, P0 mutates Gemrazer on top of `host_name` while P1 controls
/// `ornithopters` Ornithopters. Returns the game after the side is chosen, and the
/// Ornithopters.
fn gemrazer_merged_onto(host_name: &str, ornithopters: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, host_name, Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let ornithopters = (0..ornithopters)
        .map(|_| scenario.add_real_card(P1, "Ornithopter", Zone::Battlefield, db()))
        .collect();
    scenario.with_mana_pool(P0, mana(ManaType::Green, 3));
    let mut runner = scenario.build();
    merge_offer(&mut runner, spell, host);
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    assert_eq!(
        runner.state().objects[&host].merged_components,
        [spell, host]
    );
    (runner, ornithopters)
}

/// CR 702.140c + CR 608.3d: the mutating spell has finished resolving before its
/// mutate abilities go on the stack, so a save with them waiting loads.
/// CR 702.140d + CR 702.140e: Gemrazer on top of Gemrazer has both cards'
/// abilities, and one merge triggers each of them.
/// CR 603.3b: P0 puts those two abilities on the stack in the order they choose.
#[test]
fn a_game_saved_with_the_mutate_trigger_on_the_stack_loads() {
    for (host_name, triggers) in [("Grizzly Bears", 1), ("Gemrazer", 2)] {
        let (mut runner, ornithopters) = gemrazer_merged_onto(host_name, 3);
        let (chosen, spared) = ornithopters.split_at(triggers);
        assert!(runner.state().resolving_stack_entry.is_none());
        if triggers > 1 {
            let waiting_for = &runner.state().waiting_for;
            assert!(
                matches!(
                    waiting_for,
                    WaitingFor::OrderTriggers { player: P0, triggers: offered }
                        if offered.len() == triggers
                ),
                "{host_name}: expected {triggers} triggers to order, got {waiting_for:?}"
            );
            runner
                .act(GameAction::OrderTriggers {
                    order: (0..triggers).collect(),
                })
                .unwrap();
        }
        for &target in chosen {
            let waiting_for = &runner.state().waiting_for;
            assert!(
                matches!(
                    waiting_for,
                    WaitingFor::TriggerTargetSelection { player: P0, .. }
                ),
                "{host_name}: expected a target choice, got {waiting_for:?}"
            );
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                })
                .unwrap();
        }
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
        assert_eq!(runner.state().stack.len(), triggers);

        let loaded =
            save_and_load(runner.state()).expect("the waiting mutate triggers can be saved");
        let mut loaded = GameRunner::from_state(loaded);
        for _ in chosen {
            loaded.resolve_top();
        }
        let state = loaded.state();
        assert!(state.stack.is_empty());
        for destroyed in chosen {
            assert_eq!(state.objects[destroyed].zone, Zone::Graveyard);
        }
        for kept in spared {
            assert_eq!(state.objects[kept].zone, Zone::Battlefield);
        }
    }
}

/// CR 603.3d: with no artifact or enchantment to target, the mutate ability is
/// removed from the stack and the active player has priority.
#[test]
fn a_game_saved_after_a_mutate_trigger_without_a_target_loads() {
    let (runner, _) = gemrazer_merged_onto("Grizzly Bears", 0);
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert!(state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    save_and_load(state).expect("the settled merge can be saved");
}

/// Lightning Bolt: "Lightning Bolt deals 3 damage to any target."
///
/// CR 608.3d + CR 117.3b: P0 mutates in response to P1's Lightning Bolt. The merge
/// settles only the mutating spell, so Lightning Bolt still waits on the stack.
#[test]
fn a_spell_below_the_mutating_spell_survives_the_save() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db());
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P1, mana(ManaType::Red, 1));
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    runner.cast(bolt).target_player(P0).commit();
    runner.act(GameAction::PassPriority).unwrap();
    merge_offer(&mut runner, spell, host);
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    let state = runner.state();
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, bolt);
    assert!(state.resolving_stack_entry.is_none());

    let loaded = save_and_load(state).expect("the settled merge can be saved");
    let mut loaded = GameRunner::from_state(loaded);
    assert_eq!(loaded.life(P0), 20);
    loaded.resolve_top();
    assert_eq!(loaded.life(P0), 17);
    assert!(loaded.state().stack.is_empty());
}

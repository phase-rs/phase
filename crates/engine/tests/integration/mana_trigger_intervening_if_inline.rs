//! Issue #11653: a triggered mana ability resolves with the tap that set it
//! off, so the inline coupling must honor the trigger's own condition: an
//! intervening-if (Barbflare Gremlin, CR 603.4) or a "while" qualifier that is
//! part of the trigger event (Regal Behemoth, CR 603.2). A false condition
//! means the ability does not trigger, adds no mana and deals no damage, and
//! the tap keeps its undo.
//!
//! https://github.com/phase-rs/phase/issues/11653

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BARBFLARE_GREMLIN: &str = "First strike, haste\nWhenever a player taps a land for mana, if this creature is tapped, that player adds one mana of any type that land produced. Then that land deals 1 damage to that player.";
const REGAL_BEHEMOTH: &str = "Trample\nWhen this creature enters, you become the monarch.\nWhenever you tap a land for mana while you're the monarch, add an additional one mana of any color.";

fn card_db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load")
}

fn real_card(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Battlefield, card_db())
}

/// Taps `land` through the `TapLandForMana` action the engine offers for it.
fn tap_land(runner: &mut GameRunner, land: ObjectId) -> Vec<GameEvent> {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let selection = grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
            _ => None,
        })
        .expect("the land offers a tap-for-mana action");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("tapping the land for mana is legal")
        .events
}

fn stack_pushes(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::StackPushed { .. }))
        .count()
}

fn pool_total(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

fn published_undos(runner: &GameRunner, viewer: PlayerId) -> Vec<ObjectId> {
    let state = runner.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
    engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
        .undoable_mana_taps
}

/// CR 603.4: Barbflare Gremlin's "if this creature is tapped" is checked when
/// the land is tapped for mana. Tapped, the ability triggers and resolves with
/// the tap (CR 605.4a): the tapper gets the extra R and takes 1 damage.
/// Untapped, it does not trigger: the tap makes only the Mountain's R.
#[test]
fn barbflare_gremlin_intervening_if_gates_the_inline_ability() {
    for (gremlin_tapped, red, life) in [(true, 2, 19), (false, 1, 20)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let gremlin = scenario
            .add_creature_from_oracle(P0, "Barbflare Gremlin", 3, 2, BARBFLARE_GREMLIN)
            .id();
        let mountain = real_card(&mut scenario, P0, "Mountain");
        let mut runner = scenario.build();
        // Harness setup: the Gremlin's tapped state is the condition under test.
        runner.state_mut().objects.get_mut(&gremlin).unwrap().tapped = gremlin_tapped;

        let events = tap_land(&mut runner, mountain);

        assert_eq!(stack_pushes(&events), 0, "gremlin tapped: {gremlin_tapped}");
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            runner.state().players[0]
                .mana_pool
                .count_color(ManaType::Red),
            red,
            "gremlin tapped: {gremlin_tapped}"
        );
        assert_eq!(runner.life(P0), life, "gremlin tapped: {gremlin_tapped}");
    }
}

/// CR 603.2: Regal Behemoth's "while you're the monarch" is part of its
/// trigger event. With no monarch, tapping a land does not trigger it; as the
/// monarch, the land's R plus one additional mana.
#[test]
fn regal_behemoth_monarch_qualifier_gates_the_inline_ability() {
    for (monarch, pool) in [(None, 1), (Some(P0), 2)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P0, "Regal Behemoth", 5, 5, REGAL_BEHEMOTH);
        let mountain = real_card(&mut scenario, P0, "Mountain");
        let mut runner = scenario.build();
        // Harness setup: the monarch designation is the condition under test.
        runner.state_mut().monarch = monarch;

        let events = tap_land(&mut runner, mountain);

        assert_eq!(stack_pushes(&events), 0, "monarch: {monarch:?}");
        assert!(runner.state().stack.is_empty());
        assert_eq!(pool_total(&runner, P0), pool, "monarch: {monarch:?}");
    }
}

/// CR 605.4a + CR 605.3b: the undo record reads the same gated coupling as
/// the inline pass. A tapped Gremlin's ability resolves with the tap and
/// deals damage, so the tap is not undoable; an untapped Gremlin's does not
/// trigger, so the plain Mountain tap keeps its undo.
#[test]
fn barbflare_gremlin_undo_follows_the_intervening_if() {
    for gremlin_tapped in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let gremlin = real_card(&mut scenario, P0, "Barbflare Gremlin");
        let mountain = real_card(&mut scenario, P0, "Mountain");
        let mut runner = scenario.build();
        // Harness setup: the Gremlin's tapped state is the condition under test.
        runner.state_mut().objects.get_mut(&gremlin).unwrap().tapped = gremlin_tapped;

        tap_land(&mut runner, mountain);

        if gremlin_tapped {
            assert_eq!(pool_total(&runner, P0), 2);
            assert_eq!(runner.life(P0), 19);
            assert!(!published_undos(&runner, P0).contains(&mountain));
            assert!(runner
                .act(GameAction::UntapLandForMana {
                    object_id: mountain
                })
                .is_err());
            assert!(runner.state().objects[&mountain].tapped);
            assert_eq!(pool_total(&runner, P0), 2);
        } else {
            assert_eq!(pool_total(&runner, P0), 1);
            assert!(published_undos(&runner, P0).contains(&mountain));
            runner
                .act(GameAction::UntapLandForMana {
                    object_id: mountain,
                })
                .expect("the undo is accepted");
            assert!(!runner.state().objects[&mountain].tapped);
            assert_eq!(pool_total(&runner, P0), 0);
            assert_eq!(runner.life(P0), 20);
        }
    }
}

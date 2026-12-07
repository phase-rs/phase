//! Issue #11653: a triggered ability that adds mana is a mana ability even when
//! its chain also carries a non-mana effect (Overabundance's damage, Winter's
//! Night's "doesn't untap"). It resolves with the tap that set it off, without
//! the stack, and the tap is not offered for undo because undo cannot reverse
//! the ability's other effect.
//!
//! https://github.com/phase-rs/phase/issues/11653

use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const OVERABUNDANCE: &str = "Whenever a player taps a land for mana, that player adds one mana of any type that land produced, and this enchantment deals 1 damage to the player.";
const MANABARBS: &str =
    "Whenever a player taps a land for mana, this enchantment deals 1 damage to that player.";
const MANA_FLARE: &str =
    "Whenever a player taps a land for mana, that player adds one mana of any type that land produced.";
const BARBFLARE_GREMLIN: &str = "First strike, haste\nWhenever a player taps a land for mana, if this creature is tapped, that player adds one mana of any type that land produced. Then that land deals 1 damage to that player.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const GRUUL_TURF: &str = "This land enters tapped.\nWhen this land enters, return a land you control to its owner's hand.\n{T}: Add {R}{G}.";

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
            GameAction::TapLandForMana { selection } => Some(selection.clone()),
            _ => None,
        })
        .expect("the land offers a tap-for-mana action");
    runner
        .act(GameAction::TapLandForMana { selection })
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

fn red(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize]
        .mana_pool
        .count_color(ManaType::Red)
}

fn published_undos(runner: &GameRunner, viewer: PlayerId) -> Vec<ObjectId> {
    let state = runner.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
    engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
        .undoable_mana_taps
}

fn assert_priority_without_stack(runner: &GameRunner, player: PlayerId) {
    assert!(runner.state().stack.is_empty(), "nothing went on the stack");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player },
        "the tapper keeps priority"
    );
}

/// CR 605.1b + CR 605.4a + CR 120.3a: an opponent taps a Mountain beside
/// Overabundance. The trigger has no target, triggers from a mana ability and
/// could add mana, so it resolves immediately: the tapper gets the extra mana
/// and Overabundance deals 1 damage to the tapper, not to its controller.
#[test]
fn opponent_tap_resolves_overabundance_without_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Overabundance", OVERABUNDANCE);
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap the Mountain");

    let events = tap_land(&mut runner, mountain);

    assert_eq!(stack_pushes(&events), 0, "CR 605.4a: no stack object");
    assert_priority_without_stack(&runner, P1);
    assert_eq!(
        red(&runner, P1),
        2,
        "the Mountain's R plus Overabundance's R"
    );
    assert_eq!(runner.life(P1), 19, "Overabundance damages the tapper");
    assert_eq!(runner.life(P0), 20, "its controller is not the player");
}

/// CR 605.4a + CR 120.3a: Overabundance's controller taps its own Mountain.
#[test]
fn controller_tap_resolves_overabundance_without_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Overabundance", OVERABUNDANCE);
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let mut runner = scenario.build();

    let events = tap_land(&mut runner, mountain);

    assert_eq!(stack_pushes(&events), 0, "CR 605.4a: no stack object");
    assert_priority_without_stack(&runner, P0);
    assert_eq!(red(&runner, P0), 2);
    assert_eq!(runner.life(P0), 19);
}

/// CR 605.4a: auto-payment taps the Mountain while casting Lightning Bolt.
/// Overabundance resolves with that tap, so only the Bolt is pushed and its
/// damage to the tapper lands before the Bolt resolves; the extra R floats.
#[test]
fn autopay_tap_resolves_overabundance_without_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Overabundance", OVERABUNDANCE);
    real_card(&mut scenario, P0, "Mountain");
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let mut runner = scenario.build();

    let commit = runner.cast(bolt).target_player(P1).commit();
    assert_eq!(
        stack_pushes(commit.events()),
        1,
        "CR 605.4a: only Lightning Bolt goes on the stack"
    );
    assert_eq!(
        commit.state().players[0].life,
        19,
        "Overabundance resolved with the payment tap"
    );
    drop(commit);
    runner.advance_until_stack_empty();

    assert_eq!(runner.life(P1), 17, "Lightning Bolt resolved");
    assert_eq!(runner.life(P0), 19);
    assert_eq!(red(&runner, P0), 1, "Overabundance's extra R floats");
}

/// CR 605.4a: two Overabundances, one under each player, both resolve with
/// P1's single tap and each damages the tapper.
#[test]
fn two_overabundances_each_resolve_with_one_tap() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Overabundance", OVERABUNDANCE);
    scenario.add_enchantment_from_oracle(P1, "Overabundance", OVERABUNDANCE);
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap the Mountain");

    let events = tap_land(&mut runner, mountain);

    assert_eq!(stack_pushes(&events), 0);
    assert_priority_without_stack(&runner, P1);
    assert_eq!(red(&runner, P1), 3);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.life(P0), 20);
}

/// CR 605.5a: Manabarbs cannot add mana, so it is not a mana ability and
/// still uses the stack.
#[test]
fn manabarbs_without_a_mana_link_keeps_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Manabarbs", MANABARBS);
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let mut runner = scenario.build();

    let events = tap_land(&mut runner, mountain);

    assert_eq!(red(&runner, P0), 1, "the Mountain was tapped for R");
    assert_eq!(stack_pushes(&events), 1, "CR 605.5a: Manabarbs is stacked");
    assert_eq!(runner.stack_names(), vec!["Manabarbs".to_string()]);
    runner.advance_until_stack_empty();
    assert_eq!(runner.life(P0), 19);
}

/// CR 605.4a: Mana Flare (mana only) stays stackless.
#[test]
fn mana_flare_stays_stackless() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Mana Flare", MANA_FLARE);
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let mut runner = scenario.build();

    let events = tap_land(&mut runner, mountain);

    assert_eq!(stack_pushes(&events), 0);
    assert_priority_without_stack(&runner, P0);
    assert_eq!(red(&runner, P0), 2);
    assert_eq!(runner.life(P0), 20);
}

/// CR 603.4 + CR 605.4a: with Barbflare Gremlin tapped, its intervening-if
/// holds, so the mixed mana-and-damage ability resolves with P1's tap.
#[test]
fn tapped_barbflare_gremlin_resolves_without_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gremlin = scenario
        .add_creature_from_oracle(P0, "Barbflare Gremlin", 3, 2, BARBFLARE_GREMLIN)
        .id();
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    // Harness setup: the Gremlin is tapped (its tapped state is the
    // intervening-if under test elsewhere, not how it became tapped).
    runner.state_mut().objects.get_mut(&gremlin).unwrap().tapped = true;
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap the Mountain");

    let events = tap_land(&mut runner, mountain);

    assert_eq!(stack_pushes(&events), 0);
    assert_priority_without_stack(&runner, P1);
    assert_eq!(red(&runner, P1), 2);
    assert_eq!(runner.life(P1), 19);
}

/// CR 605.4a + CR 502.3: Winter's Night resolves with the snow land's tap,
/// and its "doesn't untap" effect keeps the land tapped through its
/// controller's next untap step. The non-snow Mountain is the control.
#[test]
fn winters_night_resolves_without_the_stack_and_keeps_the_land_tapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Winter's Night");
    let snow = real_card(&mut scenario, P0, "Snow-Covered Mountain");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    scenario.with_library_top(P0, &["Library Card A", "Library Card B"]);
    scenario.with_library_top(P1, &["Library Card C", "Library Card D"]);
    let mut runner = scenario.build();

    let events = tap_land(&mut runner, snow);
    assert_eq!(stack_pushes(&events), 0, "CR 605.4a: no stack object");
    assert_eq!(pool_total(&runner, P0), 2, "the land's R plus the echo");
    tap_land(&mut runner, mountain);

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_phase(Phase::End);
    runner.advance_until_stack_empty();
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0, "P0's next turn");
    assert!(
        runner.state().objects[&snow].tapped,
        "Winter's Night: the snow land doesn't untap"
    );
    assert!(
        !runner.state().objects[&mountain].tapped,
        "the non-snow Mountain untaps as usual"
    );
}

/// CR 605.4a + CR 106.12a: a two-type tap (Gruul Turf) makes Overabundance's
/// echo choose among the produced types; it still resolves without the stack,
/// for the controller and for an opponent.
#[test]
fn multi_type_tap_resolves_overabundance_without_the_stack() {
    for tapper in [P0, P1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_enchantment_from_oracle(P0, "Overabundance", OVERABUNDANCE);
        let turf = scenario
            .add_land_from_oracle(tapper, "Gruul Turf", GRUUL_TURF)
            .id();
        let mut runner = scenario.build();
        // Harness setup: a Turf that entered on a prior turn and untapped since.
        runner.state_mut().objects.get_mut(&turf).unwrap().tapped = false;
        if tapper == P1 {
            runner
                .act(GameAction::PassPriority)
                .expect("P1 receives priority to tap Gruul Turf");
        }

        let events = tap_land(&mut runner, turf);

        assert_eq!(stack_pushes(&events), 0, "{tapper:?}");
        assert_priority_without_stack(&runner, tapper);
        assert_eq!(
            pool_total(&runner, tapper),
            3,
            "{tapper:?}: R, G and the echo"
        );
        assert_eq!(runner.life(tapper), 19, "{tapper:?}");
        if tapper == P1 {
            assert_eq!(runner.life(P0), 20);
        }
    }
}

/// Taps `land`, asserts the undo is neither published nor accepted, and that
/// the land and the tapper's pool are unchanged by the refused undo.
fn assert_tap_not_undoable(runner: &mut GameRunner, tapper: PlayerId, land: ObjectId, pool: usize) {
    assert!(
        !published_undos(runner, tapper).contains(&land),
        "the tap is not offered for undo"
    );
    assert!(
        runner
            .act(GameAction::UntapLandForMana { object_id: land })
            .is_err(),
        "the undo is refused"
    );
    assert!(
        runner.state().objects[&land].tapped,
        "the land stays tapped"
    );
    assert_eq!(pool_total(runner, tapper), pool, "the pool is unchanged");
}

/// CR 605.4a + CR 605.3b: Overabundance resolved with the tap and dealt its
/// damage; undo could return only the mana and the tap, so it is not offered.
#[test]
fn overabundance_tap_is_not_undoable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let mut runner = scenario.build();

    tap_land(&mut runner, mountain);
    assert!(runner.state().stack.is_empty());
    assert_eq!(pool_total(&runner, P0), 2);
    assert_eq!(
        runner.life(P0),
        19,
        "Overabundance resolved before the undo"
    );

    assert_tap_not_undoable(&mut runner, P0, mountain, 2);
    assert_eq!(runner.life(P0), 19);
}

/// CR 605.3b: a tap whose coupled ability only adds mana (or that sets off
/// none) keeps its undo, which returns the land and every mana it made.
#[test]
fn mana_only_taps_stay_undoable() {
    for (enchantment, pool) in [(None, 1), (Some("Mana Flare"), 2)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        if let Some(name) = enchantment {
            real_card(&mut scenario, P0, name);
        }
        let mountain = real_card(&mut scenario, P0, "Mountain");
        let mut runner = scenario.build();

        tap_land(&mut runner, mountain);
        assert_eq!(pool_total(&runner, P0), pool, "{enchantment:?}");
        assert!(
            published_undos(&runner, P0).contains(&mountain),
            "{enchantment:?}: the undo is offered"
        );
        runner
            .act(GameAction::UntapLandForMana {
                object_id: mountain,
            })
            .expect("the undo is accepted");
        assert!(!runner.state().objects[&mountain].tapped);
        assert_eq!(pool_total(&runner, P0), 0, "{enchantment:?}");
        assert_eq!(runner.life(P0), 20);
    }
}

/// CR 605.4a + CR 605.3b: Winter's Night's "doesn't untap" effect is created
/// with the tap and undo cannot remove it, so the tap is not offered for undo.
#[test]
fn winters_night_tap_is_not_undoable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Winter's Night");
    let snow = real_card(&mut scenario, P0, "Snow-Covered Mountain");
    let mut runner = scenario.build();

    let events = tap_land(&mut runner, snow);
    assert_eq!(stack_pushes(&events), 0);
    assert_eq!(pool_total(&runner, P0), 2);

    assert_tap_not_undoable(&mut runner, P0, snow, 2);
}

/// CR 605.4a + CR 605.3b: the refusal also holds for a two-type tap.
#[test]
fn multi_type_overabundance_tap_is_not_undoable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let turf = real_card(&mut scenario, P0, "Gruul Turf");
    let mut runner = scenario.build();
    // Harness setup: a Turf that entered on a prior turn and untapped since.
    runner.state_mut().objects.get_mut(&turf).unwrap().tapped = false;

    tap_land(&mut runner, turf);
    assert_eq!(pool_total(&runner, P0), 3);
    assert_eq!(runner.life(P0), 19);

    assert_tap_not_undoable(&mut runner, P0, turf, 3);
}

/// CR 605.4a + CR 605.3b: the refusal holds for a tapper who does not
/// control Overabundance.
#[test]
fn opponent_overabundance_tap_is_not_undoable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap the Mountain");

    tap_land(&mut runner, mountain);
    assert_eq!(pool_total(&runner, P1), 2);
    assert_eq!(runner.life(P1), 19);
    assert_eq!(runner.life(P0), 20);

    assert_tap_not_undoable(&mut runner, P1, mountain, 2);
}

/// CR 605.4a + CR 605.3b: activating the Mountain's mana ability directly
/// (`ActivateAbility`) records the same way and is refused the same way.
#[test]
fn activated_overabundance_tap_is_not_undoable() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: mountain,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Mountain's mana ability is activatable");
    assert_eq!(pool_total(&runner, P0), 2);
    assert_eq!(runner.life(P0), 19);

    assert_tap_not_undoable(&mut runner, P0, mountain, 2);
}

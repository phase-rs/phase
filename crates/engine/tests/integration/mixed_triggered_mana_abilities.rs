//! Issue #11653: a triggered ability that adds mana is a mana ability even when
//! its chain also carries a non-mana effect (Overabundance's damage, Winter's
//! Night's "doesn't untap"). It resolves with the tap that set it off, without
//! the stack, and the tap is not offered for undo because undo cannot reverse
//! the ability's other effect.
//!
//! https://github.com/phase-rs/phase/issues/11653

use engine::database::card_db::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::{GameAction, ReplacementAutoChoice};
use engine::types::events::{GameEvent, LifeTotalReading, ReportedLife};
use engine::types::game_state::{
    CastPaymentMode, ProductionOverride, ShardChoice, ShardOptions, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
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
            GameAction::TapLandForMana { selection, .. } => Some(selection.clone()),
            _ => None,
        })
        .expect("the land offers a tap-for-mana action");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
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

// Settlement surfaces for a firing the inline tap pass leaves: the
// affordability and Phyrexian previews, and the resolution-time payment that
// has no resume root (Leyline Tyrant's "pay any amount of {R}"). Every card
// below loads from the shared fixture; its verbatim Oracle text (MTGJSON) is
// quoted at the helper or test that uses it.

fn hand_card(scenario: &mut GameScenario, player: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(player, name, Zone::Hand, card_db())
}

fn floating(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|&mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect()
}

/// Casts `spell` from hand with automatic payment, returning its events.
fn cast_auto(runner: &mut GameRunner, spell: ObjectId) -> Result<Vec<GameEvent>, EngineError> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|result| result.events)
}

/// Whether the engine offers casting `spell` to the priority player.
fn cast_offered(runner: &GameRunner, spell: ObjectId) -> bool {
    let (actions, _, _) = engine::ai_support::legal_actions_full(runner.state());
    actions.iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// Every `DamageDealt` amount `source` dealt to `player` in `events`.
fn damage_to_player(events: &[GameEvent], source: ObjectId, player: PlayerId) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(target),
                amount,
                ..
            } if *source_id == source && *target == player => Some(*amount),
            _ => None,
        })
        .collect()
}

fn replacement_applied_by(events: &[GameEvent], source: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::ReplacementApplied { source_id, .. } if *source_id == source),
    )
}

/// Passes priority until the stack is empty and returns every event emitted.
/// Ends at Priority with an empty stack; any other prompt fails the test.
fn pass_until_stack_empty(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return events,
            WaitingFor::Priority { .. } => events.extend(
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority")
                    .events,
            ),
            other => panic!("unexpected prompt while the stack resolves: {other:?}"),
        }
    }
    panic!("the stack never emptied");
}

/// Leyline Tyrant {2}{R}{R}: "Flying / You don't lose unspent red mana as
/// steps and phases end. / When this creature dies, you may pay any amount of
/// {R}. When you do, it deals that much damage to any target."
/// Vendetta {B}: "Destroy target nonblack creature. It can't be regenerated.
/// You lose life equal to that creature's toughness."
///
/// The priority player casts Vendetta on their own (red, so nonblack) Leyline
/// Tyrant.
fn cast_vendetta_on_own_tyrant(runner: &mut GameRunner, vendetta: ObjectId, tyrant: ObjectId) {
    runner.cast(vendetta).target_object(tyrant).commit();
}

/// Passes priority until Vendetta resolves and the Tyrant's dies trigger
/// offers its payment, accepts it, and returns the per-unit {R} prompt's
/// `max`. Reach guard: the prompt belongs to `payer`, who lost 4 life to
/// Vendetta (the Tyrant is a 4/4).
fn drive_to_tyrant_prompt(runner: &mut GameRunner, payer: PlayerId) -> u32 {
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(
                    player, payer,
                    "the payment belongs to the Tyrant's controller"
                );
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the payment");
            }
            WaitingFor::PayAmountChoice { player, max, .. } => {
                assert_eq!(player, payer);
                assert_eq!(runner.life(payer), 16, "reach: Vendetta resolved");
                return max;
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt before the payment: {other:?}"),
        }
    }
    panic!("the dies trigger never reached its payment");
}

/// CR 603.12: answers the "When you do" reflexive trigger's "any target"
/// prompt, which the resolving payment creates even for a zero payment.
fn choose_reflexive_target(runner: &mut GameRunner, target: TargetRef) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. }
        ),
        "the reflexive trigger chooses its target: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("choose the reflexive trigger's target")
        .events
}

/// Overabundance (`OVERABUNDANCE` above).
/// Furnace of Rath: "If a source would deal damage to a permanent or player,
/// it deals double that damage to that permanent or player instead."
/// Torbran, Thane of Red Fell: "If a red source you control would deal damage
/// to an opponent or a permanent an opponent controls, it deals that much
/// damage plus 2 instead."
///
/// P0 controls Overabundance and Furnace of Rath, plus Torbran when `torbran`.
/// P1 controls Leyline Tyrant and a Mountain, holds Vendetta with {B}
/// floating, and casts Vendetta on the Tyrant. Returns the runner, the
/// Mountain, Overabundance and Furnace of Rath.
fn overabundance_tyrant_board(torbran: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let overabundance = real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    if torbran {
        real_card(&mut scenario, P0, "Torbran, Thane of Red Fell");
    }
    let tyrant = real_card(&mut scenario, P1, "Leyline Tyrant");
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let vendetta = hand_card(&mut scenario, P1, "Vendetta");
    scenario.with_mana_pool(P1, floating(&[ManaType::Black]));
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to cast Vendetta");
    cast_vendetta_on_own_tyrant(&mut runner, vendetta, tyrant);
    (runner, mountain, overabundance, furnace)
}

/// CR 608.2g + CR 605.4a + CR 616.1: P1 pays Leyline Tyrant's {R} during
/// resolution. Tapping the Mountain sets off Overabundance, whose 1 damage to
/// P1 meets Furnace of Rath and Torbran, and P1 must choose their order
/// (CR 616.1). The rules let P1 tap the Mountain and answer (CR 608.2g), but
/// the engine's rootless payment cannot suspend for the question, so it
/// refuses the Mountain as a source (engine limitation, tracker #11908; this
/// row changes when that lands): the prompt offers 0, and paying 0 taps
/// nothing and deals no damage.
#[test]
fn rootless_tyrant_payment_refuses_a_source_whose_overabundance_damage_needs_an_order() {
    let (mut runner, mountain, _, _) = overabundance_tyrant_board(true);

    let max = drive_to_tyrant_prompt(&mut runner, P1);
    assert_eq!(
        max, 0,
        "the Mountain's frame leaves an order question the payment cannot answer"
    );
    assert!(
        runner
            .act(GameAction::SubmitPayAmount { amount: 2 })
            .is_err(),
        "2 is outside [0, 0]"
    );
    let events = runner
        .act(GameAction::SubmitPayAmount { amount: 0 })
        .expect("paying zero is legal")
        .events;

    assert!(
        runner.state().pending_replacement.is_none(),
        "no order question is left open"
    );
    assert_eq!(runner.life(P1), 16);
    assert_eq!(runner.life(P0), 20);
    assert!(
        !runner.state().objects[&mountain].tapped,
        "the Mountain was not tapped"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, GameEvent::DamageDealt { .. })),
        "no damage was dealt: {events:?}"
    );
}

/// CR 608.2g + CR 605.4a: the same payment with only Furnace of Rath (no
/// order question). The Mountain's {R} and Overabundance's {R} both count,
/// and paying 2 deals Overabundance's damage, doubled, to P1 within the
/// payment.
#[test]
fn rootless_tyrant_payment_counts_overabundance_under_one_replacement() {
    let (mut runner, _, overabundance, furnace) = overabundance_tyrant_board(false);

    let max = drive_to_tyrant_prompt(&mut runner, P1);
    assert_eq!(max, 2, "the Mountain's {{R}} plus Overabundance's {{R}}");
    let events = runner
        .act(GameAction::SubmitPayAmount { amount: 2 })
        .expect("pay {R}{R}")
        .events;

    assert!(
        replacement_applied_by(&events, furnace),
        "Furnace of Rath doubled the damage: {events:?}"
    );
    assert_eq!(
        damage_to_player(&events, overabundance, P1),
        vec![2],
        "Overabundance's 1 damage, doubled"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::LifeChanged {
                player_id,
                new_total: LifeTotalReading(Some(ReportedLife { total: 14, .. })),
                ..
            } if *player_id == P1
        )),
        "CR 120.3a: P1 loses that life: {events:?}"
    );
    assert_eq!(runner.life(P1), 14);
    assert!(runner.state().pending_replacement.is_none());
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "the reflexive trigger asks for its target: {:?}",
        runner.state().waiting_for
    );
}

/// High Tide {U}: "Until end of turn, whenever a player taps an Island for
/// mana, that player adds an additional {U}."
/// Phyrexian Metamorph {3}{U/P}: "({U/P} can be paid with either {U} or 2
/// life.) / You may have this creature enter as a copy of any artifact or
/// creature on the battlefield, except it's an artifact in addition to its
/// other types."
///
/// P0 controls three Islands and holds Phyrexian Metamorph. With `high_tide`,
/// P0 first casts High Tide from a floating {U} and lets it resolve. Then P0
/// casts the Metamorph; the cast stops at its Phyrexian choice. Returns the
/// runner and whether the cast was offered before it.
fn metamorph_at_phyrexian_choice(high_tide: bool) -> (GameRunner, bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..3 {
        real_card(&mut scenario, P0, "Island");
    }
    let tide = high_tide.then(|| hand_card(&mut scenario, P0, "High Tide"));
    let metamorph = hand_card(&mut scenario, P0, "Phyrexian Metamorph");
    if high_tide {
        scenario.with_mana_pool(P0, floating(&[ManaType::Blue]));
    }
    let mut runner = scenario.build();
    if let Some(tide) = tide {
        cast_auto(&mut runner, tide).expect("cast High Tide");
        runner.advance_until_stack_empty();
    }
    let offered = cast_offered(&runner, metamorph);
    cast_auto(&mut runner, metamorph).expect("cast Phyrexian Metamorph");
    (runner, offered)
}

fn phyrexian_options(runner: &GameRunner) -> Vec<ShardOptions> {
    let WaitingFor::PhyrexianPayment { shards, .. } = &runner.state().waiting_for else {
        panic!(
            "the cast stops at its Phyrexian choice: {:?}",
            runner.state().waiting_for
        );
    };
    shards.iter().map(|shard| shard.options).collect()
}

fn submit_phyrexian(
    runner: &mut GameRunner,
    choices: &[ShardChoice],
) -> Result<Vec<GameEvent>, EngineError> {
    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: choices.to_vec(),
        })
        .map(|result| result.events)
}

/// CR 605.4a + CR 107.4f: under High Tide, each Island tapped for the
/// Metamorph also adds {U}, so three Islands give 6 {U} for {3}{U/P}. The
/// shard can be paid with mana, and paying it with mana is accepted. Paying 2
/// life instead stays accepted.
#[test]
fn phyrexian_payment_counts_a_delayed_high_tide_bonus() {
    let (mut runner, offered) = metamorph_at_phyrexian_choice(true);
    assert!(offered, "reach: the Metamorph was offered");
    assert_eq!(
        phyrexian_options(&runner),
        vec![ShardOptions::ManaOrLife],
        "High Tide's {{U}} counts toward the shard"
    );
    submit_phyrexian(&mut runner, &[ShardChoice::PayMana]).expect("pay the shard with {U}");
    assert_eq!(runner.life(P0), 20, "no life was paid");
    assert_eq!(
        runner.stack_names(),
        vec!["Phyrexian Metamorph".to_string()]
    );

    let (mut runner, _) = metamorph_at_phyrexian_choice(true);
    submit_phyrexian(&mut runner, &[ShardChoice::PayLife]).expect("pay the shard with 2 life");
    assert_eq!(runner.life(P0), 18);
}

/// CR 107.4f: without High Tide, three Islands give 3 {U}, which cannot pay
/// {3}{U}, so the shard can be paid only with life.
#[test]
fn phyrexian_payment_without_high_tide_stays_life_only() {
    let (mut runner, _) = metamorph_at_phyrexian_choice(false);
    assert_eq!(phyrexian_options(&runner), vec![ShardOptions::LifeOnly]);
    assert!(submit_phyrexian(&mut runner, &[ShardChoice::PayMana]).is_err());
    submit_phyrexian(&mut runner, &[ShardChoice::PayLife]).expect("pay the shard with 2 life");
    assert_eq!(runner.life(P0), 18);
}

/// Dismember {1}{B/P}{B/P}: "({B/P} can be paid with either {B} or 2 life.)
/// / Target creature gets -5/-5 until end of turn."
///
/// CR 605.4a + CR 107.4f: P1 casts Dismember on P0's Grizzly Bears beside
/// P0's Overabundance. The Swamp's {B} plus Overabundance's {B} pay {1} and
/// one {B/P}; 2 life pays the other, and Overabundance deals 1 damage to P1.
#[test]
fn dismember_with_overabundance_keeps_mana_or_life() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let bears = real_card(&mut scenario, P0, "Grizzly Bears");
    real_card(&mut scenario, P1, "Swamp");
    let dismember = hand_card(&mut scenario, P1, "Dismember");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to cast Dismember");
    cast_auto(&mut runner, dismember).expect("cast Dismember");
    while matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            })
            .expect("target the Grizzly Bears");
    }

    assert_eq!(
        phyrexian_options(&runner),
        vec![ShardOptions::ManaOrLife, ShardOptions::ManaOrLife]
    );
    submit_phyrexian(&mut runner, &[ShardChoice::PayMana, ShardChoice::PayLife])
        .expect("pay one shard with {B} and one with 2 life");
    assert_eq!(
        runner.life(P1),
        17,
        "1 from Overabundance, 2 from the shard"
    );
}

/// Kinnan, Bonder Prodigy {G}{U}: "Whenever you tap a nonland permanent for
/// mana, add one mana of any type that permanent produced. / {5}{G}{U}: Look
/// at the top five cards of your library. You may put a non-Human creature
/// card from among them onto the battlefield. Put the rest on the bottom of
/// your library in a random order."
/// Annie Joins Up {1}{R}{G}{W}: "When Annie Joins Up enters, it deals 5
/// damage to target creature or planeswalker an opponent controls. / If a
/// triggered ability of a legendary creature you control triggers, that
/// ability triggers an additional time."
/// Sol Ring {1}: "{T}: Add {C}{C}."
/// Solemn Simulacrum {4}: "When this creature enters, you may search your
/// library for a basic land card, put that card onto the battlefield tapped,
/// then shuffle. / When this creature dies, you may draw a card."
///
/// P0 controls Kinnan and Sol Ring, plus Annie Joins Up when `annie`, and
/// holds Solemn Simulacrum. Returns the runner, Sol Ring and Solemn.
fn kinnan_board(annie: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Kinnan, Bonder Prodigy");
    if annie {
        real_card(&mut scenario, P0, "Annie Joins Up");
    }
    let sol_ring = real_card(&mut scenario, P0, "Sol Ring");
    let solemn = hand_card(&mut scenario, P0, "Solemn Simulacrum");
    (scenario.build(), sol_ring, solemn)
}

/// CR 605.4a + CR 603.2d: tapping Sol Ring adds {C}{C}; Kinnan's ability
/// adds one {C}, and Annie Joins Up makes it trigger an additional time for
/// another {C}. Four {C} pay for Solemn Simulacrum, so the cast is offered,
/// and the live payment agrees.
#[test]
fn annie_doubled_kinnan_bonus_makes_a_four_mana_cast_offered() {
    let (mut runner, sol_ring, solemn) = kinnan_board(true);
    assert!(
        cast_offered(&runner, solemn),
        "the doubled Kinnan bonus makes {{4}} payable"
    );
    cast_auto(&mut runner, solemn).expect("cast Solemn Simulacrum");
    assert_eq!(runner.stack_names(), vec!["Solemn Simulacrum".to_string()]);
    assert!(runner.state().objects[&sol_ring].tapped);
    assert_eq!(pool_total(&runner, P0), 0, "all four {{C}} were spent");
}

/// CR 605.4a: without Annie Joins Up, Sol Ring and one Kinnan bonus give
/// three {C}, which cannot pay {4}.
#[test]
fn kinnan_without_annie_does_not_offer_the_four_mana_cast() {
    let (mut runner, _, solemn) = kinnan_board(false);
    assert!(!cast_offered(&runner, solemn));
    let error = cast_auto(&mut runner, solemn).expect_err("three {C} cannot pay {4}");
    assert!(
        matches!(&error, EngineError::ActionNotAllowed(message) if message == "Cannot pay mana cost"),
        "{error:?}"
    );
}

/// CR 614.12a: casts Roaming Throne and names `creature_type` as it enters.
fn enter_roaming_throne_naming(runner: &mut GameRunner, throne: ObjectId, creature_type: &str) {
    cast_auto(runner, throne).expect("cast Roaming Throne");
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::NamedChoice { .. } => {
                runner
                    .act(GameAction::ChooseOption {
                        choice: creature_type.to_string(),
                    })
                    .expect("name the creature type");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => break,
        }
    }
    assert_eq!(
        runner.state().objects[&throne].chosen_attributes,
        vec![ChosenAttribute::CreatureType(creature_type.to_string())],
        "reach: Roaming Throne names {creature_type}"
    );
}

/// Barbflare Gremlin (`BARBFLARE_GREMLIN` above).
/// Roaming Throne {4}: "Ward {2} / As this creature enters, choose a creature
/// type. / This creature is the chosen type in addition to its other types. /
/// If a triggered ability of another creature you control of the chosen type
/// triggers, it triggers an additional time."
/// Exquisite Blood {4}{B}: "Whenever an opponent loses life, you gain that
/// much life."
///
/// P0 controls Leyline Tyrant, a Mountain, a Swamp and Barbflare Gremlin and
/// holds Vendetta; P1 controls Exquisite Blood. With `throne`, P0 casts
/// Roaming Throne from {C}{C}{C}{C} floating and names Gremlin. P0 then casts
/// Vendetta on the Tyrant, paying with the Swamp. Returns the runner, the
/// Tyrant and the Mountain.
fn gremlin_tyrant_board(throne: bool) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tyrant = real_card(&mut scenario, P0, "Leyline Tyrant");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    real_card(&mut scenario, P0, "Swamp");
    let gremlin = real_card(&mut scenario, P0, "Barbflare Gremlin");
    let throne_card = throne.then(|| hand_card(&mut scenario, P0, "Roaming Throne"));
    real_card(&mut scenario, P1, "Exquisite Blood");
    let vendetta = hand_card(&mut scenario, P0, "Vendetta");
    if throne {
        scenario.with_mana_pool(P0, floating(&[ManaType::Colorless; 4]));
    }
    let mut runner = scenario.build();
    if let Some(throne_card) = throne_card {
        // The creature-type vocabulary production hydration seeds
        // (`deck_loading::hydrate_loaded_game_from_card_db`).
        runner.state_mut().all_creature_types = card_db().creature_type_vocabulary().to_vec();
        enter_roaming_throne_naming(&mut runner, throne_card, "Gremlin");
    }
    cast_vendetta_on_own_tyrant(&mut runner, vendetta, tyrant);
    // Harness setup: the Gremlin's tapped state is its intervening-if (see
    // `tapped_barbflare_gremlin_resolves_without_the_stack`). It is set after
    // Vendetta's Swamp tap, so only the Tyrant payment's Mountain tap sets the
    // Gremlin off.
    runner.state_mut().objects.get_mut(&gremlin).unwrap().tapped = true;
    (runner, tyrant, mountain)
}

/// How many stack entries are named `name`.
fn on_stack(runner: &GameRunner, name: &str) -> usize {
    runner
        .stack_names()
        .iter()
        .filter(|entry| *entry == name)
        .count()
}

/// CR 608.2g + CR 605.4a + CR 603.2d + CR 603.2: P0 pays Leyline Tyrant's
/// {R} from one Mountain. Barbflare Gremlin's ability triggers, and Roaming
/// Throne makes it trigger an additional time; both instances resolve with
/// the Mountain's mana ability, each adding {R} and having the Mountain deal
/// 1 damage to P0. So 3 {R} are payable, the payment deals both 1s to P0
/// (CR 120.3a), and Exquisite Blood triggers once for each life loss.
#[test]
fn rootless_tyrant_payment_settles_a_throne_doubled_gremlin_with_its_damage_observed() {
    let (mut runner, tyrant, mountain) = gremlin_tyrant_board(true);

    let max = drive_to_tyrant_prompt(&mut runner, P0);
    assert_eq!(
        max, 3,
        "the Mountain's {{R}} plus one {{R}} from each Gremlin instance"
    );
    let submit = runner
        .act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("pay {R}{R}{R}")
        .events;
    assert_eq!(
        damage_to_player(&submit, mountain, P0),
        vec![1, 1],
        "each Gremlin instance has the Mountain deal 1 damage to P0 within the payment: {submit:?}"
    );
    assert_eq!(runner.life(P0), 14);

    let mut events = choose_reflexive_target(&mut runner, TargetRef::Player(P1));
    assert_eq!(
        on_stack(&runner, "Exquisite Blood"),
        2,
        "CR 603.2: one Exquisite Blood trigger per life loss: {:?}",
        runner.stack_names()
    );
    assert_eq!(
        on_stack(&runner, "Leyline Tyrant"),
        1,
        "the reflexive trigger is on the stack: {:?}",
        runner.stack_names()
    );
    events.extend(pass_until_stack_empty(&mut runner));

    assert_eq!(damage_to_player(&events, tyrant, P1), vec![3]);
    assert_eq!(runner.life(P1), 23, "20 + 4 + 1 + 1 - 3");
    assert_eq!(runner.life(P0), 14);
}

/// CR 608.2g + CR 605.4a: the control without Roaming Throne. One Gremlin
/// instance gives 2 {R}, one 1 damage to P0, and one Exquisite Blood trigger.
#[test]
fn rootless_tyrant_payment_with_one_gremlin_instance() {
    let (mut runner, tyrant, mountain) = gremlin_tyrant_board(false);

    let max = drive_to_tyrant_prompt(&mut runner, P0);
    assert_eq!(max, 2, "the Mountain's {{R}} plus the Gremlin's {{R}}");
    let submit = runner
        .act(GameAction::SubmitPayAmount { amount: 2 })
        .expect("pay {R}{R}")
        .events;
    assert_eq!(damage_to_player(&submit, mountain, P0), vec![1]);
    assert_eq!(runner.life(P0), 15);

    let mut events = choose_reflexive_target(&mut runner, TargetRef::Player(P1));
    assert_eq!(on_stack(&runner, "Exquisite Blood"), 1);
    assert_eq!(on_stack(&runner, "Leyline Tyrant"), 1);
    events.extend(pass_until_stack_empty(&mut runner));

    assert_eq!(damage_to_player(&events, tyrant, P1), vec![2]);
    assert_eq!(runner.life(P1), 23, "20 + 4 + 1 - 2");
    assert_eq!(runner.life(P0), 15);
}

/// Battlefield Forge: "{T}: Add {C}. / {T}: Add {R} or {W}. This land deals 1
/// damage to you."
/// Urza's Armor {6}: "If a source would deal damage to you, prevent 1 of that
/// damage."
///
/// P0 controls Leyline Tyrant and Battlefield Forge, plus a Mountain when
/// `mountain` and Urza's Armor when `armor`, and holds Vendetta with {B}
/// floating; P1 controls Furnace of Rath. P0 casts Vendetta on the Tyrant.
/// Returns the runner, the Forge, the Mountain (if any) and Furnace of Rath.
fn painland_tyrant_board(
    mountain: bool,
    armor: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tyrant = real_card(&mut scenario, P0, "Leyline Tyrant");
    let mountain = mountain.then(|| real_card(&mut scenario, P0, "Mountain"));
    let forge = real_card(&mut scenario, P0, "Battlefield Forge");
    if armor {
        real_card(&mut scenario, P0, "Urza's Armor");
    }
    let furnace = real_card(&mut scenario, P1, "Furnace of Rath");
    let vendetta = hand_card(&mut scenario, P0, "Vendetta");
    scenario.with_mana_pool(P0, floating(&[ManaType::Black]));
    let mut runner = scenario.build();
    cast_vendetta_on_own_tyrant(&mut runner, vendetta, tyrant);
    (runner, forge, mountain, furnace)
}

/// CR 608.2g + CR 605.3b + CR 615.1a + CR 616.1: the Forge's damage is part
/// of its mana ability. Under Urza's Armor and Furnace of Rath, P0 chooses
/// their order (1 → 0 → 0, or 1 → 2 → 1). The engine's rootless payment
/// cannot suspend for that question, so it refuses the Forge as a source
/// (engine limitation, tracker #11908): the prompt offers 0, and paying 0
/// taps nothing. The reflexive trigger still resolves and the game continues.
#[test]
fn rootless_tyrant_payment_refuses_a_painland_whose_damage_needs_an_order() {
    let (mut runner, forge, _, _) = painland_tyrant_board(false, true);

    let max = drive_to_tyrant_prompt(&mut runner, P0);
    assert_eq!(
        max, 0,
        "the Forge's frame leaves an order question the payment cannot answer"
    );
    assert!(
        runner
            .act(GameAction::SubmitPayAmount { amount: 1 })
            .is_err(),
        "1 is outside [0, 0]"
    );
    runner
        .act(GameAction::SubmitPayAmount { amount: 0 })
        .expect("paying zero is legal");
    assert!(runner.state().pending_replacement.is_none());
    assert!(
        !runner.state().objects[&forge].tapped,
        "the Forge was not tapped"
    );
    assert_eq!(runner.life(P0), 16);

    choose_reflexive_target(&mut runner, TargetRef::Player(P1));
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P1), 20, "CR 120.8: zero damage is no damage");
}

/// CR 608.2g + CR 605.3b: the control without Urza's Armor. The Forge pays
/// {R}, its 1 damage is doubled by Furnace of Rath within the payment, and
/// the reflexive 1 damage is doubled too.
#[test]
fn rootless_tyrant_payment_counts_a_painland_under_one_replacement() {
    let (mut runner, _, _, furnace) = painland_tyrant_board(false, false);

    let max = drive_to_tyrant_prompt(&mut runner, P0);
    assert_eq!(max, 1, "the Forge's {{R}}");
    let events = runner
        .act(GameAction::SubmitPayAmount { amount: 1 })
        .expect("pay {R}")
        .events;
    assert!(
        replacement_applied_by(&events, furnace),
        "Furnace of Rath doubled the Forge's damage: {events:?}"
    );
    assert_eq!(runner.life(P0), 14);

    choose_reflexive_target(&mut runner, TargetRef::Player(P1));
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P1), 18, "the reflexive 1 damage, doubled");
}

/// CR 608.2g + CR 616.1: two sources, only one of which raises the order
/// question. Two {R} would need the Forge, which the rootless payment refuses
/// (engine limitation, tracker #11908), so 2 is refused; one {R} is paid from
/// the Mountain, leaving the Forge untapped.
#[test]
fn rootless_tyrant_payment_uses_the_mountain_beside_a_refused_painland() {
    let (mut runner, forge, mountain, _) = painland_tyrant_board(true, true);
    let mountain = mountain.expect("the board has a Mountain");

    let max = drive_to_tyrant_prompt(&mut runner, P0);
    assert_eq!(max, 1, "only the Mountain can fund the payment");
    assert!(
        runner
            .act(GameAction::SubmitPayAmount { amount: 2 })
            .is_err(),
        "2 is outside [0, 1]"
    );
    runner
        .act(GameAction::SubmitPayAmount { amount: 1 })
        .expect("pay {R} from the Mountain");
    assert!(runner.state().objects[&mountain].tapped);
    assert!(!runner.state().objects[&forge].tapped);
    assert!(runner.state().pending_replacement.is_none());
    assert_eq!(runner.life(P0), 16);

    choose_reflexive_target(&mut runner, TargetRef::Player(P1));
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P1), 18, "the reflexive 1 damage, doubled");
}

// Order questions raised by a mixed triggered mana ability's damage
// (CR 616.1), answered at the boundary of the mana ability that triggered it
// (CR 605.4a). Every card loads from the shared fixture, except Armada Wurm,
// which is built from its verbatim Oracle text. Furnace of Rath and Torbran,
// Thane of Red Fell are quoted at `overabundance_tyrant_board`.
// Lightning Strike {1}{R}: "Lightning Strike deals 3 damage to any target."

fn triggered_mana_resume_is_live(runner: &GameRunner) -> bool {
    serde_json::to_value(runner.state())
        .expect("the authoritative state serializes")
        .get("pending_triggered_mana_resume")
        .is_some_and(|value| !value.is_null())
}

fn mana_of(runner: &GameRunner, player: PlayerId, mana: ManaType) -> usize {
    runner.state().players[player.0 as usize]
        .mana_pool
        .count_color(mana)
}

fn untap(runner: &mut GameRunner, permanent: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&permanent)
        .unwrap()
        .tapped = false;
}

fn on_battlefield(runner: &GameRunner, object: ObjectId) -> bool {
    runner
        .state()
        .objects
        .get(&object)
        .is_some_and(|object| object.zone == Zone::Battlefield)
}

/// Taps `land` through the offered `TapLandForMana` row whose Overabundance
/// echo selection is `echo`.
fn tap_land_with_echo(runner: &mut GameRunner, land: ObjectId, echo: ManaType) -> Vec<GameEvent> {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    let selection = grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection, .. }
                if selection.taps_for_mana.iter().any(|selected| {
                    selected.production_override == ProductionOverride::SingleColor(echo)
                }) =>
            {
                Some(selection.clone())
            }
            _ => None,
        })
        .expect("the land offers a tap row with that echo selection");
    runner
        .act(GameAction::TapLandForMana {
            selection,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tapping the land for mana is legal")
        .events
}

/// CR 616.1 + CR 616.1f: answers every `ReplacementChoice` by applying the
/// effect of `first` first, and returns how many prompts it answered. It
/// stops at the first other wait.
fn answer_replacement_choices(runner: &mut GameRunner, first: ObjectId) -> usize {
    let mut answered = 0;
    while let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    {
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == first)
            .expect("the order question offers that effect");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("apply the chosen effect first");
        answered += 1;
        assert!(answered <= 8, "the order questions never ended");
    }
    answered
}

fn replacement_choice_sources(runner: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    let WaitingFor::ReplacementChoice {
        player: chooser,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "an order question is pending: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, player, "the damaged player orders the effects");
    candidates
        .iter()
        .map(|candidate| candidate.source_id)
        .collect()
}

/// Submits `CastSpell` for `spell` with `payment_mode` and answers its
/// target prompt with `target`, returning the target answer's events.
fn cast_targeting(
    runner: &mut GameRunner,
    spell: ObjectId,
    payment_mode: CastPaymentMode,
    target: TargetRef,
) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode,
        })
        .expect("the cast is proposed");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "the cast chooses its target: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(target),
        })
        .expect("choose the spell's target")
        .events
}

/// The payment modes the engine offers for casting `spell`.
fn offered_payment_modes(runner: &GameRunner, spell: ObjectId) -> Vec<CastPaymentMode> {
    let (actions, _, _) = engine::ai_support::legal_actions_full(runner.state());
    actions
        .iter()
        .filter_map(|action| match action {
            GameAction::CastSpell {
                object_id,
                payment_mode,
                ..
            } if *object_id == spell => Some(*payment_mode),
            _ => None,
        })
        .collect()
}

/// P0 controls Overabundance and Furnace of Rath, plus Torbran when
/// `torbran`. P1 controls `mountains` Mountains, plus Lotus Petal when
/// `petal`, and holds Lightning Strike when `strike`. P1 has priority.
struct OrderBoard {
    runner: GameRunner,
    furnace: ObjectId,
    torbran: Option<ObjectId>,
    mountains: Vec<ObjectId>,
    strike: Option<ObjectId>,
    petal: Option<ObjectId>,
}

fn order_board(torbran: bool, mountains: usize, strike: bool, petal: bool) -> OrderBoard {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    let torbran = torbran.then(|| real_card(&mut scenario, P0, "Torbran, Thane of Red Fell"));
    let mountains = (0..mountains)
        .map(|_| real_card(&mut scenario, P1, "Mountain"))
        .collect();
    let petal = petal.then(|| real_card(&mut scenario, P1, "Lotus Petal"));
    let strike = strike.then(|| hand_card(&mut scenario, P1, "Lightning Strike"));
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority");
    OrderBoard {
        runner,
        furnace,
        torbran,
        mountains,
        strike,
        petal,
    }
}

/// CR 605.4a + CR 616.1 + CR 616.1f + CR 120.3a + CR 117.3c: P1 taps a
/// Mountain beside P0's Overabundance, Furnace of Rath and Torbran. The
/// trigger resolves with the tap, without the stack, and its 1 damage to P1
/// meets two replacement effects, so P1 orders them: Furnace first gives
/// 1 → 2 → 4 (P1 16), Torbran first gives 1 → 3 → 6 (P1 14). P1 keeps
/// priority, and the tap is not undoable because the damage was dealt.
#[test]
fn opponent_tap_pauses_for_overabundance_damage_order_and_returns_priority() {
    for (first_is_furnace, life) in [(true, 16), (false, 14)] {
        let OrderBoard {
            mut runner,
            furnace,
            torbran,
            mountains,
            ..
        } = order_board(true, 1, false, false);
        let torbran = torbran.expect("the board has Torbran");
        let mountain = mountains[0];

        let events = tap_land(&mut runner, mountain);
        assert_eq!(stack_pushes(&events), 0, "CR 605.4a: no stack object");
        let mut sources = replacement_choice_sources(&runner, P1);
        sources.sort();
        let mut expected = vec![furnace, torbran];
        expected.sort();
        assert_eq!(sources, expected, "Furnace of Rath and Torbran compete");
        assert_eq!(red(&runner, P1), 2, "the Mountain's R plus the echo");

        let first = if first_is_furnace { furnace } else { torbran };
        assert_eq!(answer_replacement_choices(&mut runner, first), 1);
        assert_priority_without_stack(&runner, P1);
        assert_eq!(
            runner.life(P1),
            life,
            "first is Furnace: {first_is_furnace}"
        );
        assert_eq!(runner.life(P0), 20);
        assert_eq!(pool_total(&runner, P1), 2);
        assert!(runner.state().pending_replacement.is_none());
        assert_tap_not_undoable(&mut runner, P1, mountain, 2);

        runner.act(GameAction::PassPriority).expect("P1 passes");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        );
    }
}

/// CR 605.4a + CR 120.3a: the control with Furnace of Rath alone. One
/// replacement applies without a question: 1 → 2, P1 18.
#[test]
fn opponent_tap_under_one_replacement_needs_no_order_question() {
    let OrderBoard {
        mut runner,
        mountains,
        ..
    } = order_board(false, 1, false, false);

    tap_land(&mut runner, mountains[0]);
    assert_priority_without_stack(&runner, P1);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(pool_total(&runner, P1), 2);
    assert_tap_not_undoable(&mut runner, P1, mountains[0], 2);
}

/// CR 616.1: P1 answers the first tap's order question with "remember"
/// (Furnace of Rath first). The second Mountain's Overabundance damage uses
/// that order without a prompt: 4 more damage, P1 12, pool R 4.
#[test]
fn remembered_order_applies_to_the_next_tap_without_a_prompt() {
    let OrderBoard {
        mut runner,
        furnace,
        mountains,
        ..
    } = order_board(true, 2, false, false);

    tap_land(&mut runner, mountains[0]);
    let sources = replacement_choice_sources(&runner, P1);
    let furnace_index = sources
        .iter()
        .position(|source| *source == furnace)
        .expect("Furnace of Rath is offered");
    let mut order = vec![furnace_index];
    order.extend((0..sources.len()).filter(|index| *index != furnace_index));
    runner
        .act(GameAction::ChooseReplacementAndRemember {
            choice: ReplacementAutoChoice::Order { order },
        })
        .expect("answer and remember Furnace of Rath first");
    assert_priority_without_stack(&runner, P1);
    assert_eq!(runner.life(P1), 16);
    assert_tap_not_undoable(&mut runner, P1, mountains[0], 2);

    tap_land(&mut runner, mountains[1]);
    assert_priority_without_stack(&runner, P1);
    assert_eq!(runner.life(P1), 12, "the remembered order applied again");
    assert_eq!(red(&runner, P1), 4);
    assert!(runner.state().pending_replacement.is_none());
    assert_tap_not_undoable(&mut runner, P1, mountains[1], 4);
}

/// CR 601.2g + CR 601.2h + CR 605.4a + CR 616.1: P1 casts Lightning Strike
/// at P0 with automatic payment. The Mountain's Overabundance trigger
/// resolves at that mana ability's boundary inside the payment, so P1 orders
/// the damage before the cost is paid; the R R then pays {1}{R}. Strike's
/// 3 damage to P0 is doubled by Furnace of Rath (Torbran applies only to
/// P0's sources): P0 14.
#[test]
fn autopay_cast_pauses_for_overabundance_damage_order_then_casts() {
    let OrderBoard {
        mut runner,
        furnace,
        strike,
        ..
    } = order_board(true, 1, true, false);
    let strike = strike.expect("P1 holds Lightning Strike");

    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::Auto,
        TargetRef::Player(P0),
    );
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 1);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(pool_total(&runner, P1), 0, "R R paid {{1}}{{R}}");
    assert_eq!(runner.life(P1), 16);
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P0), 14);
    assert_eq!(runner.life(P1), 16);
}

/// Dismember {1}{B/P}{B/P}: "({B/P} can be paid with either {B} or 2 life.)
/// / Target creature gets -5/-5 until end of turn."
///
/// CR 601.2g + CR 601.2h + CR 605.4a + CR 616.1 + CR 107.4f + CR 120.3a: P1
/// casts Dismember on P0's Grizzly Bears with automatic payment beside P0's
/// Overabundance, Furnace of Rath and Torbran. The Swamp's Overabundance
/// trigger resolves with its mana ability, before the cost is paid, so P1
/// orders its damage before choosing how to pay the Phyrexian shards. Furnace
/// first: 1 → 2 → 4, P1 16. B B then pay {1} and one {B/P}, and 2 life pays
/// the other: P1 14, Dismember on the stack.
#[test]
fn phyrexian_cast_orders_overabundance_damage_before_the_shard_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    real_card(&mut scenario, P0, "Torbran, Thane of Red Fell");
    let bears = real_card(&mut scenario, P0, "Grizzly Bears");
    let swamp = real_card(&mut scenario, P1, "Swamp");
    let dismember = hand_card(&mut scenario, P1, "Dismember");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to cast Dismember");

    cast_targeting(
        &mut runner,
        dismember,
        CastPaymentMode::Auto,
        TargetRef::Object(bears),
    );
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 1);

    assert_eq!(
        phyrexian_options(&runner),
        vec![ShardOptions::ManaOrLife, ShardOptions::ManaOrLife]
    );
    assert_eq!(runner.life(P1), 16, "the ordered damage was dealt first");
    assert!(runner.state().objects[&swamp].tapped);
    assert!(runner.state().pending_replacement.is_none());

    submit_phyrexian(&mut runner, &[ShardChoice::PayMana, ShardChoice::PayLife])
        .expect("pay one shard with {B} and one with 2 life");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.stack_names(), vec!["Dismember".to_string()]);
    assert_eq!(runner.life(P1), 14);
    assert_eq!(runner.life(P0), 20);
}

/// CR 608.2d + CR 106.12a: P1 taps Gruul Turf ("{T}: Add {R}{G}.") with the
/// offered row whose Overabundance echo is R. The echo keeps that selection
/// across the order question: no colour prompt, pool R 2 G 1, P1 16.
#[test]
fn multi_type_tap_keeps_its_selected_echo_through_the_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    real_card(&mut scenario, P0, "Torbran, Thane of Red Fell");
    let turf = real_card(&mut scenario, P1, "Gruul Turf");
    let mut runner = scenario.build();
    // Harness setup: a Turf that entered on a prior turn and untapped since.
    untap(&mut runner, turf);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap Gruul Turf");

    tap_land_with_echo(&mut runner, turf, ManaType::Red);
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 1);

    assert_priority_without_stack(&runner, P1);
    assert_eq!(pool_total(&runner, P1), 3);
    assert_eq!(red(&runner, P1), 2, "the selected R echo");
    assert_eq!(mana_of(&runner, P1, ManaType::Green), 1);
    assert_eq!(runner.life(P1), 16);
    assert_tap_not_undoable(&mut runner, P1, turf, 3);
}

/// CR 605.4a + CR 616.1: Overabundance under each player triggers on P1's
/// Mountain. P0's (red, so Torbran applies) asks P1 for one order; P1's own
/// meets only Furnace of Rath. Furnace first: 4 + 2 = 6, P1 14, pool R 3.
#[test]
fn both_overabundances_settle_with_one_order_question() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    real_card(&mut scenario, P0, "Torbran, Thane of Red Fell");
    real_card(&mut scenario, P1, "Overabundance");
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap the Mountain");

    tap_land(&mut runner, mountain);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 1);

    assert_priority_without_stack(&runner, P1);
    assert_eq!(runner.life(P1), 14);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(red(&runner, P1), 3);
    assert_tap_not_undoable(&mut runner, P1, mountain, 3);
}

/// Darkwater Catacombs: "{1}, {T}: Add {U}{B}."
///
/// CR 605.3b + CR 605.4a: P1 taps Darkwater Catacombs with its U echo
/// selected; the {1} is paid by auto-tapping the Mountain. Each land's
/// Overabundance trigger resolves after its own mana ability, so P1 answers
/// two order questions (Furnace first: 4 + 4, P1 12) and no colour prompt.
/// The Mountain's R plus its echo pay {1}, leaving R 1; Catacombs adds U B
/// and its echo U.
#[test]
fn catacombs_cost_tap_and_own_tap_each_settle_overabundance() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    real_card(&mut scenario, P0, "Torbran, Thane of Red Fell");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    let catacombs = real_card(&mut scenario, P1, "Darkwater Catacombs");
    real_card(&mut scenario, P1, "Mountain");
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to tap Darkwater Catacombs");

    tap_land_with_echo(&mut runner, catacombs, ManaType::Blue);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 2);

    assert_priority_without_stack(&runner, P1);
    assert_eq!(runner.life(P1), 12);
    assert_eq!(pool_total(&runner, P1), 4);
    assert_eq!(red(&runner, P1), 1);
    assert_eq!(mana_of(&runner, P1, ManaType::Blue), 2);
    assert_eq!(mana_of(&runner, P1, ManaType::Black), 1);
    assert!(runner.state().pending_replacement.is_none());
    assert!(!triggered_mana_resume_is_live(&runner));
}

/// Opt {U}: "Scry 1. (Look at the top card of your library. You may put that
/// card on the bottom.) / Draw a card."
///
/// CR 601.2g + CR 601.2h + CR 605.3a + CR 605.4a + CR 616.1: P1 controls
/// Overabundance, Furnace of Rath and Torbran. P0 casts Opt with automatic
/// payment from Darkwater Catacombs, whose {1} auto-tap pays from the
/// Mountain. The Mountain's trigger resolves inside that pre-payment and the
/// Catacombs' trigger at its own completion, each before Opt's cost is paid:
/// two order questions, Furnace first, 4 + 4 damage, P0 12. R 1, one U or B
/// echo and the other colour float.
#[test]
fn autopay_catacombs_prefund_pause_settles_both_overabundance_occurrences() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P1, "Overabundance");
    let furnace = real_card(&mut scenario, P1, "Furnace of Rath");
    real_card(&mut scenario, P1, "Torbran, Thane of Red Fell");
    let catacombs = real_card(&mut scenario, P0, "Darkwater Catacombs");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let opt = hand_card(&mut scenario, P0, "Opt");
    let mut runner = scenario.build();

    cast_auto(&mut runner, opt).expect("cast Opt");
    replacement_choice_sources(&runner, P0);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 2);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.stack_names(), vec!["Opt".to_string()]);
    assert_eq!(runner.life(P0), 12);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(pool_total(&runner, P0), 3);
    assert!(runner.state().objects[&catacombs].tapped);
    assert!(runner.state().objects[&mountain].tapped);
    assert!(runner.state().pending_replacement.is_none());
    assert!(!triggered_mana_resume_is_live(&runner));
    assert!(runner.state().pending_taps_for_mana_overrides.is_empty());
}

const ARMADA_WURM: &str =
    "Trample\nWhen this creature enters, create a 5/5 green Wurm creature token with trample.";

/// Boros Garrison: "This land enters tapped. / When this land enters, return
/// a land you control to its owner's hand. / {T}: Add {R}{W}."
/// Armada Wurm {2}{G}{G}{W}{W}: `ARMADA_WURM`.
///
/// CR 608.2d + CR 106.12a: Gruul Turf and Boros Garrison each make two types,
/// and auto-payment selects each echo (G and W) for the Wurm. Each land keeps
/// its own selection: six mana pay {2}{G}{G}{W}{W} with no colour prompt.
#[test]
fn two_bounce_lands_keep_their_own_echo_selections() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let turf = real_card(&mut scenario, P0, "Gruul Turf");
    let garrison = real_card(&mut scenario, P0, "Boros Garrison");
    let wurm = scenario
        .add_creature_to_hand_from_oracle(P0, "Armada Wurm", 5, 5, ARMADA_WURM)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}{G}{W}{W}"))
        .id();
    let mut runner = scenario.build();
    // Harness setup: lands that entered on a prior turn and untapped since.
    untap(&mut runner, turf);
    untap(&mut runner, garrison);

    assert!(cast_offered(&runner, wurm));
    cast_auto(&mut runner, wurm).expect("cast Armada Wurm");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.stack_names(), vec!["Armada Wurm".to_string()]);
    assert_eq!(runner.life(P0), 18);
    assert_eq!(pool_total(&runner, P0), 0);
}

/// CR 601.2g + CR 605.4a: casting Lightning Strike beside two Mountains, the
/// first Mountain's echo is in the pool before the payment plans its next
/// source, so R R pays {1}{R} and the second Mountain stays untapped (P0 19).
#[test]
fn autopay_with_a_spare_mountain_taps_one_mountain() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let first = real_card(&mut scenario, P0, "Mountain");
    let second = real_card(&mut scenario, P0, "Mountain");
    let strike = hand_card(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();

    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::Auto,
        TargetRef::Player(P1),
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(runner.life(P0), 19);
    let tapped = [first, second]
        .iter()
        .filter(|mountain| runner.state().objects[mountain].tapped)
        .count();
    assert_eq!(tapped, 1, "one Mountain pays with its echo");
}

/// CR 601.2g + CR 605.4a + CR 608.2d: the same with Gruul Turf and a
/// Mountain. The Turf's R G plus its selected echo pay {1}{R}; the Mountain
/// stays untapped and one G floats.
#[test]
fn autopay_with_gruul_turf_leaves_the_spare_mountain_untapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let turf = real_card(&mut scenario, P0, "Gruul Turf");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let strike = hand_card(&mut scenario, P0, "Lightning Strike");
    let mut runner = scenario.build();
    // Harness setup: a Turf that entered on a prior turn and untapped since.
    untap(&mut runner, turf);

    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::Auto,
        TargetRef::Player(P1),
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(runner.life(P0), 19);
    assert!(runner.state().objects[&turf].tapped);
    assert!(!runner.state().objects[&mountain].tapped);
    assert_eq!(mana_of(&runner, P0, ManaType::Green), 1);
}

/// CR 608.2g + CR 608.2d + CR 605.4a: P1 pays Leyline Tyrant's {R} with
/// Gruul Turf beside P0's Overabundance. The rootless payment counts the
/// Turf's R plus its selected R echo, so 2 is payable; paying it deals
/// Overabundance's 1 damage to P1 and one G floats.
#[test]
fn rootless_tyrant_payment_counts_a_selected_gruul_turf_echo() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let tyrant = real_card(&mut scenario, P1, "Leyline Tyrant");
    let turf = real_card(&mut scenario, P1, "Gruul Turf");
    let vendetta = hand_card(&mut scenario, P1, "Vendetta");
    scenario.with_mana_pool(P1, floating(&[ManaType::Black]));
    let mut runner = scenario.build();
    // Harness setup: a Turf that entered on a prior turn and untapped since.
    untap(&mut runner, turf);
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority to cast Vendetta");
    cast_vendetta_on_own_tyrant(&mut runner, vendetta, tyrant);

    let max = drive_to_tyrant_prompt(&mut runner, P1);
    assert_eq!(max, 2, "the Turf's R plus its selected R echo");
    runner
        .act(GameAction::SubmitPayAmount { amount: 2 })
        .expect("pay {R}{R}");
    assert_eq!(runner.life(P1), 15);
    assert_eq!(mana_of(&runner, P1, ManaType::Green), 1);
}

/// P0 controls Overabundance and Furnace of Rath. P1 controls `shield` and a
/// Mountain, and holds Lightning Strike when `strike`. P1 has priority.
/// Returns the runner, the Mountain, the shield, Furnace of Rath and the
/// Strike.
fn prevention_board(
    shield: &str,
    strike: bool,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let furnace = real_card(&mut scenario, P0, "Furnace of Rath");
    let shield = real_card(&mut scenario, P1, shield);
    let mountain = real_card(&mut scenario, P1, "Mountain");
    let strike = strike.then(|| hand_card(&mut scenario, P1, "Lightning Strike"));
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 receives priority");
    (runner, mountain, shield, furnace, strike)
}

/// Urza's Armor (quoted at `painland_tyrant_board`).
///
/// CR 615.1a + CR 616.1 + CR 616.1f: a prevention effect and a replacement
/// effect compete for Overabundance's 1 damage to P1. Urza's Armor first:
/// 1 → 0, nothing is left to double (P1 20). Furnace first: 1 → 2 → 1 (P1 19).
#[test]
fn urzas_armor_orders_with_furnace_for_an_overabundance_tap() {
    for (shield_first, life) in [(true, 20), (false, 19)] {
        let (mut runner, mountain, armor, furnace, _) = prevention_board("Urza's Armor", false);
        tap_land(&mut runner, mountain);
        replacement_choice_sources(&runner, P1);
        let first = if shield_first { armor } else { furnace };
        assert_eq!(answer_replacement_choices(&mut runner, first), 1);
        assert_priority_without_stack(&runner, P1);
        assert_eq!(runner.life(P1), life, "Urza's Armor first: {shield_first}");
        assert_eq!(red(&runner, P1), 2);
        assert!(runner.state().pending_replacement.is_none());
        assert_tap_not_undoable(&mut runner, P1, mountain, 2);
    }
}

/// CR 601.2h + CR 605.4a + CR 615.1a + CR 616.1: the same question inside an
/// automatic payment for Lightning Strike at P0; Urza's Armor first prevents
/// the 1 damage, and the Strike deals 6 to P0.
#[test]
fn urzas_armor_orders_with_furnace_inside_an_autopay_cast() {
    let (mut runner, _, armor, _, strike) = prevention_board("Urza's Armor", true);
    let strike = strike.expect("P1 holds Lightning Strike");
    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::Auto,
        TargetRef::Player(P0),
    );
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, armor), 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(runner.life(P1), 20);
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P0), 14);
}

/// Energy Field {1}{U}: "Prevent all damage that would be dealt to you by
/// sources you don't control. / When a card is put into your graveyard from
/// anywhere, sacrifice this enchantment."
///
/// CR 615.1a + CR 616.1 + CR 616.1f: Energy Field first prevents the 1
/// damage; Furnace first doubles it to 2 and Energy Field then prevents 2.
/// P1 stays at 20 either way.
#[test]
fn energy_field_orders_with_furnace_for_an_overabundance_tap() {
    for shield_first in [true, false] {
        let (mut runner, mountain, field, furnace, _) = prevention_board("Energy Field", false);
        tap_land(&mut runner, mountain);
        let first = if shield_first { field } else { furnace };
        let index = replacement_choice_sources(&runner, P1)
            .iter()
            .position(|source| *source == first)
            .expect("the order question offers that effect");
        let events = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("apply the chosen effect first")
            .events;
        assert_priority_without_stack(&runner, P1);
        assert_eq!(runner.life(P1), 20, "Energy Field first: {shield_first}");
        if !shield_first {
            assert!(
                events.iter().any(|event| matches!(
                    event,
                    GameEvent::DamagePrevented {
                        target: TargetRef::Player(player),
                        amount: 2,
                        ..
                    } if *player == P1
                )),
                "Energy Field prevents the doubled 2: {events:?}"
            );
        }
        assert_eq!(red(&runner, P1), 2);
        assert!(runner.state().pending_replacement.is_none());
        assert_tap_not_undoable(&mut runner, P1, mountain, 2);
    }
}

/// CR 601.2h + CR 605.4a + CR 615.1a + CR 616.1: the Energy Field question
/// inside an automatic payment for Lightning Strike at P0.
#[test]
fn energy_field_orders_with_furnace_inside_an_autopay_cast() {
    let (mut runner, _, field, _, strike) = prevention_board("Energy Field", true);
    let strike = strike.expect("P1 holds Lightning Strike");
    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::Auto,
        TargetRef::Player(P0),
    );
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, field), 1);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(runner.life(P1), 20);
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P0), 14);
}

/// Celestial Prism {3}: "{2}, {T}: Add one mana of any color."
///
/// CR 601.2g + CR 605.3a + CR 605.4a: Opt's {U} comes only from Celestial
/// Prism, whose {2} is paid by auto-tapping a Mountain. The Mountain's R plus
/// its Overabundance echo pay the {2}, so one Mountain is enough (P0 19), and
/// with a single Mountain the cast is still offered.
#[test]
fn celestial_prism_subcost_is_paid_by_the_overabundance_bonus() {
    for mountain_count in [2, 1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        real_card(&mut scenario, P0, "Overabundance");
        let prism = real_card(&mut scenario, P0, "Celestial Prism");
        let mountains: Vec<ObjectId> = (0..mountain_count)
            .map(|_| real_card(&mut scenario, P0, "Mountain"))
            .collect();
        let opt = hand_card(&mut scenario, P0, "Opt");
        let mut runner = scenario.build();

        assert!(cast_offered(&runner, opt), "{mountain_count} Mountains");
        cast_auto(&mut runner, opt).expect("cast Opt");
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 },
            "{mountain_count} Mountains"
        );
        assert_eq!(runner.stack_names(), vec!["Opt".to_string()]);
        assert_eq!(runner.life(P0), 19, "{mountain_count} Mountains");
        assert!(runner.state().objects[&prism].tapped);
        let tapped = mountains
            .iter()
            .filter(|mountain| runner.state().objects[mountain].tapped)
            .count();
        assert_eq!(tapped, 1, "{mountain_count} Mountains: one pays the {{2}}");
    }
}

/// Mana Confluence: "{T}, Pay 1 life: Add one mana of any color."
/// Fact or Fiction {3}{U}: "Reveal the top five cards of your library. An
/// opponent separates those cards into two piles. Put one pile into your hand
/// and the other into your graveyard."
/// Platinum Angel {7}: "Flying / You can't lose the game and your opponents
/// can't win the game."
///
/// CR 119.4 + CR 605.4a: each Confluence's Overabundance damage resolves
/// before the next Confluence's life payment. At 2 life, the first Confluence
/// leaves P0 at 0, the second cannot be paid, and two mana cannot pay
/// {3}{U}: not offered, and refused. With Platinum Angel at 3 life, both pay
/// (P0 −1, CR 704.5a does not end the game); at 20 life, P0 16.
#[test]
fn mana_confluence_life_payment_sees_overabundance_damage() {
    for (life, angel, castable, after) in [
        (2, false, false, 2),
        (3, true, true, -1),
        (20, false, true, 16),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        real_card(&mut scenario, P0, "Overabundance");
        if angel {
            real_card(&mut scenario, P0, "Platinum Angel");
        }
        let confluences = [
            real_card(&mut scenario, P0, "Mana Confluence"),
            real_card(&mut scenario, P0, "Mana Confluence"),
        ];
        let fact = hand_card(&mut scenario, P0, "Fact or Fiction");
        let mut runner = scenario.build();
        runner.state_mut().players[0].life = life;

        assert_eq!(cast_offered(&runner, fact), castable, "life {life}");
        let cast = cast_auto(&mut runner, fact);
        assert_eq!(cast.is_ok(), castable, "life {life}: {cast:?}");
        assert_eq!(runner.life(P0), after, "life {life}");
        if castable {
            assert_eq!(runner.stack_names(), vec!["Fact or Fiction".to_string()]);
            assert!(confluences
                .iter()
                .all(|confluence| runner.state().objects[confluence].tapped));
        }
    }
}

/// Dimir Signet {2}: "{1}, {T}: Add {U}{B}."
/// Terminate {B}{R}: "Destroy target creature. It can't be regenerated."
///
/// CR 608.2d + CR 605.4a: auto-payment for Terminate taps Gruul Turf with its
/// R echo selected, then Dimir Signet, whose {1} is paid from the pool. The
/// Turf's selection is kept across the Signet's activation: no colour
/// prompt, Terminate on the stack, P0 19. P1's Grizzly Bears are the only
/// creature, so the engine chooses Terminate's target without a prompt.
#[test]
fn costed_mana_ability_in_autopay_keeps_an_earlier_echo_selection() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P0, "Overabundance");
    let turf = real_card(&mut scenario, P0, "Gruul Turf");
    real_card(&mut scenario, P0, "Dimir Signet");
    let bears = real_card(&mut scenario, P1, "Grizzly Bears");
    let terminate = hand_card(&mut scenario, P0, "Terminate");
    let mut runner = scenario.build();
    // Harness setup: a Turf that entered on a prior turn and untapped since.
    untap(&mut runner, turf);

    cast_auto(&mut runner, terminate).expect("cast Terminate");
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.stack_names(), vec!["Terminate".to_string()]);
    assert_eq!(runner.life(P0), 19);
    pass_until_stack_empty(&mut runner);
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Graveyard,
        "Terminate destroyed the Grizzly Bears"
    );
}

/// Lotus Petal {0}: "{T}, Sacrifice this artifact: Add one mana of any
/// color."
///
/// CR 601.2g + CR 605.4a + CR 616.1: P1 casts Lightning Strike at P0 keeping
/// sacrificial sources. The Mountain's echo makes {1}{R} payable without
/// Lotus Petal, so only automatic payment is offered; submitted with
/// AutoExceptSacrificialMana anyway, the Mountain's order question pauses the
/// payment, and the payment then finishes from the pool with Lotus Petal
/// untouched. Furnace first: P1 16; the Strike deals 6 to P0.
#[test]
fn except_sacrificial_autopay_pauses_for_overabundance_damage_order() {
    let OrderBoard {
        mut runner,
        furnace,
        strike,
        petal,
        ..
    } = order_board(true, 1, true, true);
    let strike = strike.expect("P1 holds Lightning Strike");
    let petal = petal.expect("P1 controls Lotus Petal");

    assert_eq!(
        offered_payment_modes(&runner, strike),
        vec![CastPaymentMode::Auto],
        "the preview counts the Mountain's echo"
    );
    cast_targeting(
        &mut runner,
        strike,
        CastPaymentMode::AutoExceptSacrificialMana,
        TargetRef::Player(P0),
    );
    replacement_choice_sources(&runner, P1);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 1);

    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(runner.stack_names(), vec!["Lightning Strike".to_string()]);
    assert_eq!(runner.life(P1), 16);
    assert!(on_battlefield(&runner, petal), "Lotus Petal was kept");
    pass_until_stack_empty(&mut runner);
    assert_eq!(runner.life(P0), 14);
}

/// Lava Axe {4}{R}: "Lava Axe deals 5 damage to target player or
/// planeswalker."
///
/// CR 601.2a + CR 601.2g + CR 601.2h + CR 605.4a + CR 616.1: P1 controls
/// Overabundance, Furnace of Rath and Torbran. P0 casts Lava Axe at P1
/// keeping sacrificial sources. The Mountain and the Forest each pause on an
/// order question (Furnace first: 4 + 4, P0 12) and the payment resumes in
/// the same mode: R R G G cannot pay {4}{R}, so Lotus Petal is offered
/// explicitly instead of being sacrificed.
#[test]
fn except_sacrificial_autopay_keeps_lotus_petal_through_overabundance_pauses() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    real_card(&mut scenario, P1, "Overabundance");
    let furnace = real_card(&mut scenario, P1, "Furnace of Rath");
    real_card(&mut scenario, P1, "Torbran, Thane of Red Fell");
    let mountain = real_card(&mut scenario, P0, "Mountain");
    let forest = real_card(&mut scenario, P0, "Forest");
    let petal = real_card(&mut scenario, P0, "Lotus Petal");
    let axe = hand_card(&mut scenario, P0, "Lava Axe");
    let mut runner = scenario.build();

    assert_eq!(
        offered_payment_modes(&runner, axe),
        vec![CastPaymentMode::AutoExceptSacrificialMana]
    );
    cast_targeting(
        &mut runner,
        axe,
        CastPaymentMode::AutoExceptSacrificialMana,
        TargetRef::Player(P1),
    );
    replacement_choice_sources(&runner, P0);
    assert_eq!(answer_replacement_choices(&mut runner, furnace), 2);

    let WaitingFor::ManaSourceSelection {
        player, options, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Lotus Petal is offered explicitly: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(
        options
            .iter()
            .map(|option| option.source.object_id)
            .collect::<Vec<_>>(),
        vec![petal]
    );
    assert_eq!(runner.life(P0), 12);
    assert_eq!(pool_total(&runner, P0), 4);
    assert_eq!(red(&runner, P0), 2);
    assert_eq!(mana_of(&runner, P0, ManaType::Green), 2);
    assert!(runner.state().objects[&mountain].tapped);
    assert!(runner.state().objects[&forest].tapped);
    assert!(on_battlefield(&runner, petal));
    assert!(!runner.state().objects[&petal].tapped);
    assert!(runner.state().pending_replacement.is_none());
    assert!(!triggered_mana_resume_is_live(&runner));
    assert_eq!(runner.stack_names(), vec!["Lava Axe".to_string()]);
}

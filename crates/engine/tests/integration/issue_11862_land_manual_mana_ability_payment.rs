//! CR 602.2b + CR 601.2g + CR 601.2h + CR 605.3a: a land's mana ability whose
//! cost holds a mana payment is paid the way any activation is. Overflowing
//! Basin ("{1}, {T}: Add {G}{U}.") tapped in `CastPaymentMode::Manual` stops in
//! its own `ManaAbilityManaPayment` window before its `{1}` is paid, and the
//! pool unit the player pins is the one spent (CR 118.3a), exactly as Rakdos
//! Signet's "{1}, {T}: Add {B}{R}." already does.
//!
//! Only a land whose mana-ability cost is generic only opens that window. Any
//! other costed land tap is paid as Auto whatever its stamp: Sunken Ruins'
//! hybrid `{U/B}` (CR 601.2b announces its half before mana abilities are
//! activated) and Arena of Glory's coloured `{R}` (follow-up #11939).
//!
//! The land taps here are the engine's own offered `TapLandForMana` rows,
//! stamped with the player's payment mode the way the client stamps them.
//!
//! https://github.com/phase-rs/phase/issues/11862

use std::collections::BTreeMap;

use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::derived_views::derive_views;
use engine::game::effects::attach::attach_to;
use engine::game::layers::flush_layers;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaPipId, ManaType};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::json;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn scenario_at_main() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn build(scenario: GameScenario) -> GameRunner {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
}

fn add(scenario: &mut GameScenario, owner: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    scenario.add_real_card(owner, name, zone, db)
}

/// Every `TapLandForMana` row the engine offers for `land` now.
fn offered_taps(runner: &GameRunner, land: ObjectId) -> Vec<GameAction> {
    let (_, _, grouped) = legal_actions_full(runner.state());
    grouped
        .get(&land)
        .into_iter()
        .flatten()
        .filter(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .cloned()
        .collect()
}

/// The engine-offered row of `land`'s mana ability whose cost holds mana (the
/// indexed ability, not a CR 305.6 intrinsic one).
fn offered_costed_tap(runner: &GameRunner, land: ObjectId) -> GameAction {
    offered_taps(runner, land)
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.ability_index.is_some())
        })
        .expect("reach guard: the engine offers the land's costed mana ability")
}

/// The only engine-offered land tap for `land`.
fn offered_tap(runner: &GameRunner, land: ObjectId) -> GameAction {
    let taps = offered_taps(runner, land);
    assert_eq!(taps.len(), 1, "one offered tap for the land: {taps:?}");
    taps.into_iter().next().unwrap()
}

/// The client's stamp (`client/src/game/castPaymentMode.ts`): the engine-offered
/// action, sent on the wire with the player's `payment_mode`.
fn stamped(action: &GameAction, mode: CastPaymentMode) -> GameAction {
    let mut wire = serde_json::to_value(action).expect("actions serialize");
    wire["data"]["payment_mode"] = serde_json::to_value(mode).expect("modes serialize");
    serde_json::from_value(wire).expect("the stamped action deserializes")
}

fn act(runner: &mut GameRunner, action: GameAction) -> WaitingFor {
    match runner.act(action.clone()) {
        Ok(result) => result.waiting_for,
        Err(error) => panic!(
            "{action:?} rejected at {:?}: {error:?}",
            runner.state().waiting_for
        ),
    }
}

/// Tap `land` through its offered (Auto) mana ability.
fn float(runner: &mut GameRunner, land: ObjectId) {
    let tap = offered_tap(runner, land);
    act(runner, tap);
}

fn pass(runner: &mut GameRunner) -> WaitingFor {
    act(runner, GameAction::PassPriority)
}

fn pin(runner: &mut GameRunner, pip_id: ManaPipId) -> WaitingFor {
    act(runner, GameAction::SpendPoolMana { pip_id })
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

fn in_zone(runner: &GameRunner, id: ObjectId, zone: Zone) -> bool {
    runner.state().objects[&id].zone == zone
}

/// P0's floating mana, counted per type.
fn pool(runner: &GameRunner) -> BTreeMap<ManaType, usize> {
    let mut counts = BTreeMap::new();
    for unit in runner.state().players[P0.0 as usize].mana_pool.units() {
        *counts.entry(unit.color).or_default() += 1;
    }
    counts
}

fn mana(entries: &[(ManaType, usize)]) -> BTreeMap<ManaType, usize> {
    entries.iter().copied().collect()
}

/// The first floating unit of `color` in P0's pool.
fn pip_of(runner: &GameRunner, color: ManaType) -> ManaPipId {
    runner.state().players[P0.0 as usize]
        .mana_pool
        .units()
        .find(|unit| unit.color == color)
        .map(|unit| unit.pip_id)
        .unwrap_or_else(|| panic!("a floating {color:?}"))
}

/// The source of P0's open mana-ability payment window, if one is open.
fn window_source(waiting_for: &WaitingFor) -> Option<ObjectId> {
    match waiting_for {
        WaitingFor::ManaAbilityManaPayment {
            player,
            pending_mana_ability,
        } if *player == P0 => Some(pending_mana_ability.source_id),
        _ => None,
    }
}

fn is_priority(waiting_for: &WaitingFor) -> bool {
    matches!(waiting_for, WaitingFor::Priority { player } if *player == P0)
}

fn is_mana_payment(waiting_for: &WaitingFor) -> bool {
    matches!(waiting_for, WaitingFor::ManaPayment { player, .. } if *player == P0)
}

fn is_unless_payment(waiting_for: &WaitingFor) -> bool {
    matches!(waiting_for, WaitingFor::UnlessPayment { player, .. } if *player == P0)
}

const W: ManaType = ManaType::White;
const U: ManaType = ManaType::Blue;
const B: ManaType = ManaType::Black;
const R: ManaType = ManaType::Red;
const G: ManaType = ManaType::Green;

/// Overflowing Basin untapped, with a Plains and an Island tapped for mana:
/// P0 has {W}{U} floating, either of which can pay the Basin's `{1}`.
fn floating_basin_board() -> (GameRunner, ObjectId) {
    let mut scenario = scenario_at_main();
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let mut runner = build(scenario);
    float(&mut runner, plains);
    float(&mut runner, island);
    assert_eq!(
        pool(&runner),
        mana(&[(W, 1), (U, 1)]),
        "reach guard: {{W}}{{U}} floats"
    );
    (runner, basin)
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

/// The issue's scenario. CR 602.2b + CR 601.2g + CR 605.3a: a manual Overflowing
/// Basin stops before its `{1}` is paid, with the Basin untapped and the pool
/// untouched. CR 118.3a + CR 601.2h: the pinned unit is the one spent, so the
/// pin alone decides whether {W}{G}{U} or {G}{U}{U} is left.
#[test]
fn a_manual_overflowing_basin_pays_its_cost_with_the_pool_unit_the_player_pins() {
    for (pinned, left) in [
        (U, mana(&[(W, 1), (G, 1), (U, 1)])),
        (W, mana(&[(G, 1), (U, 2)])),
    ] {
        let (mut runner, basin) = floating_basin_board();
        let tap = offered_costed_tap(&runner, basin);
        let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
        assert_eq!(
            window_source(&waiting_for),
            Some(basin),
            "CR 601.2g: the manual land ability stops before paying, got {waiting_for:?}"
        );
        assert!(!tapped(&runner, basin), "nothing is paid yet");
        assert_eq!(
            pool(&runner),
            mana(&[(W, 1), (U, 1)]),
            "nothing is paid yet"
        );

        let pip = pip_of(&runner, pinned);
        let waiting_for = pin(&mut runner, pip);
        assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
        let waiting_for = pass(&mut runner);
        assert!(is_priority(&waiting_for), "{waiting_for:?}");
        assert!(tapped(&runner, basin), "the Basin paid {{T}}");
        assert_eq!(pool(&runner), left, "the pinned {pinned:?} paid the {{1}}");
    }
}

/// CR 605.3a + CR 117.1d: a manual Overflowing Basin tapped inside Grizzly
/// Bears' manual `ManaPayment` opens its own window; once confirmed it returns
/// to the spell's payment with its {G}{U} added, which then pays for the Bears.
/// The Basin's pin belongs to the Basin's activation, not to the spell.
#[test]
fn a_manual_basin_inside_a_manual_spell_payment_opens_its_own_window() {
    let mut scenario = scenario_at_main();
    let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Hand);
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let mut runner = build(scenario);
    float(&mut runner, plains);
    float(&mut runner, island);
    let card_id = runner.state().objects[&bears].card_id;
    let waiting_for = act(
        &mut runner,
        GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        },
    );
    assert!(
        is_mana_payment(&waiting_for),
        "reach guard: the manual cast waits in its payment, got {waiting_for:?}"
    );

    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(
        window_source(&waiting_for),
        Some(basin),
        "the nested manual Basin opens its own window, got {waiting_for:?}"
    );
    assert!(!tapped(&runner, basin), "nothing is paid yet");
    assert_eq!(pool(&runner), mana(&[(W, 1), (U, 1)]));

    let blue = pip_of(&runner, U);
    pin(&mut runner, blue);
    let spell_pins = runner
        .state()
        .pending_cast
        .as_ref()
        .map(|cast| cast.pinned_pool_units.clone());
    assert_eq!(
        spell_pins,
        Some(vec![]),
        "the Basin's pin is the Basin's, not the spell's"
    );
    let waiting_for = pass(&mut runner);
    assert!(is_mana_payment(&waiting_for), "{waiting_for:?}");
    assert!(tapped(&runner, basin), "the Basin paid {{T}}");
    assert_eq!(pool(&runner), mana(&[(W, 1), (G, 1), (U, 1)]));

    let waiting_for = pass(&mut runner);
    assert!(is_priority(&waiting_for), "{waiting_for:?}");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == bears),
        "the Bears are on the stack"
    );
    assert_eq!(pool(&runner).values().sum::<usize>(), 1);
}

/// CR 601.2h: with nothing floating, confirming the manual Basin is refused and
/// the window stays. CR 605.3a + CR 305.6: the Plains tapped in that window has
/// no mana in its cost, so it opens no window of its own even when stamped
/// Manual; its {W} then pays the Basin's `{1}`.
#[test]
fn a_manual_basin_with_an_empty_pool_is_paid_by_a_land_tapped_in_its_window() {
    let mut scenario = scenario_at_main();
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let mut runner = build(scenario);

    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
    assert!(!tapped(&runner, plains), "nothing is tapped for the player");

    assert!(
        runner.act(GameAction::PassPriority).is_err(),
        "CR 601.2h: an empty pool cannot pay the {{1}}"
    );
    assert_eq!(
        window_source(&runner.state().waiting_for),
        Some(basin),
        "the window stays"
    );
    assert!(!tapped(&runner, basin) && !tapped(&runner, plains));

    let plains_tap = offered_tap(&runner, plains);
    let waiting_for = act(&mut runner, stamped(&plains_tap, CastPaymentMode::Manual));
    assert_eq!(
        window_source(&waiting_for),
        Some(basin),
        "the Plains opens no window and returns to the Basin's, got {waiting_for:?}"
    );
    assert!(tapped(&runner, plains));
    assert_eq!(pool(&runner), mana(&[(W, 1)]));

    let waiting_for = pass(&mut runner);
    assert!(is_priority(&waiting_for), "{waiting_for:?}");
    assert!(tapped(&runner, basin), "the Basin paid {{T}}");
    assert_eq!(pool(&runner), mana(&[(G, 1), (U, 1)]));
}

/// P0 floats {W}{U} beside an untapped Overflowing Basin and has cast Grizzly
/// Bears; P1's Mana Leak ("Counter target spell unless its controller pays
/// {3}.") resolves and asks P0 to pay. Returns at that `UnlessPayment` prompt.
fn mana_leak_unless_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = scenario_at_main();
    let forests = [
        add(&mut scenario, P0, "Forest", Zone::Battlefield),
        add(&mut scenario, P0, "Forest", Zone::Battlefield),
    ];
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Hand);
    add(&mut scenario, P1, "Island", Zone::Battlefield);
    add(&mut scenario, P1, "Island", Zone::Battlefield);
    let mana_leak = add(&mut scenario, P1, "Mana Leak", Zone::Hand);
    let mut runner = build(scenario);

    for forest in forests {
        float(&mut runner, forest);
    }
    let card_id = runner.state().objects[&bears].card_id;
    let waiting_for = act(
        &mut runner,
        GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert!(is_priority(&waiting_for), "{waiting_for:?}");
    float(&mut runner, plains);
    float(&mut runner, island);
    pass(&mut runner);

    let card_id = runner.state().objects[&mana_leak].card_id;
    let mut opening_events = runner
        .act(GameAction::CastSpell {
            object_id: mana_leak,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap()
        .events;
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        opening_events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(!opening_events.iter().any(|event| matches!(event,
        GameEvent::StackResolved { object_id, .. } if *object_id == bears || *object_id == mana_leak
    )));
    let waiting_for = runner.state().waiting_for.clone();
    assert!(
        is_unless_payment(&waiting_for),
        "reach guard: Mana Leak asks P0 to pay {{3}}, got {waiting_for:?}"
    );
    assert_eq!(
        pool(&runner),
        mana(&[(W, 1), (U, 1)]),
        "reach guard: P0's {{W}}{{U}} still floats (CR 106.4)"
    );
    assert!(!tapped(&runner, basin), "reach guard: the Basin is unused");
    (runner, basin, bears, mana_leak)
}

/// CR 605.3a + CR 118.12a: an unless cost asks for a mana payment, and a manual
/// Overflowing Basin tapped to pay it stops in its own window, pays its `{1}`
/// with the pinned unit and returns to the unless prompt, which the player then
/// pays from the pool.
#[test]
fn a_manual_basin_during_an_unless_payment_opens_its_own_window_and_returns() {
    let (mut runner, basin, bears, mana_leak) = mana_leak_unless_board();

    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(
        window_source(&waiting_for),
        Some(basin),
        "the manual Basin stops before paying, got {waiting_for:?}"
    );
    assert!(!tapped(&runner, basin), "nothing is paid yet");
    assert_eq!(pool(&runner), mana(&[(W, 1), (U, 1)]));

    let blue = pip_of(&runner, U);
    pin(&mut runner, blue);
    let waiting_for = pass(&mut runner);
    assert!(is_unless_payment(&waiting_for), "{waiting_for:?}");
    assert!(tapped(&runner, basin), "the Basin paid {{T}}");
    assert_eq!(
        pool(&runner),
        mana(&[(W, 1), (G, 1), (U, 1)]),
        "the pinned {{U}} paid the {{1}}"
    );

    let mut events = runner
        .act(GameAction::PayUnlessCost { pay: true })
        .unwrap()
        .events;
    let resolved: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } => Some((*object_id, *outcome)),
            _ => None,
        })
        .collect();
    assert_eq!(resolved, [(mana_leak, StackResolutionOutcome::Resolved)]);
    while !runner.state().stack.is_empty() {
        events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    }
    assert!(!events.iter().any(
        |event| matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == bears)
    ));
    assert!(
        in_zone(&runner, bears, Zone::Battlefield),
        "Mana Leak's {{3}} was paid"
    );
    assert!(pool(&runner).is_empty(), "the {{3}} spent the pool");
}

/// Pass priority until Extort's "you may pay {W/B}" offer opens.
fn pass_until_extort_offer(runner: &mut GameRunner) {
    for _ in 0..12 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass is accepted");
            }
            WaitingFor::OptionalEffectChoice { .. } => return,
            other => panic!("extort offer never opened, got {other:?}"),
        }
    }
    panic!("priority passing never settled on the extort offer");
}

fn assert_extort_offer(waiting_for: &WaitingFor, blind_obedience: ObjectId) {
    match waiting_for {
        WaitingFor::OptionalEffectChoice { source_id, .. } => assert_eq!(
            *source_id, blind_obedience,
            "the offer is Blind Obedience's extort"
        ),
        other => panic!("extort offer expected, got {other:?}"),
    }
}

/// CR 702.101a + CR 608.2d + CR 605.3a: at Blind Obedience's extort offer
/// ("you may pay {W/B}") the payer may build the pool. A manual Overflowing
/// Basin stops in its own window there, pays its `{1}` with the pinned {U} and
/// returns to the offer; accepting spends the {W} on the {W/B}.
#[test]
fn a_manual_basin_at_an_extort_offer_returns_to_the_offer() {
    let mut scenario = scenario_at_main();
    let blind_obedience = add(&mut scenario, P0, "Blind Obedience", Zone::Battlefield);
    let forest = add(&mut scenario, P0, "Forest", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let bears = add(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
    let growth = add(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let mut runner = build(scenario);

    // The Forest's {G} floats first, so Giant Growth's automatic payment
    // spends it and leaves the Basin alone.
    float(&mut runner, forest);
    let card_id = runner.state().objects[&growth].card_id;
    act(
        &mut runner,
        GameAction::CastSpell {
            object_id: growth,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
        );
    }
    pass_until_extort_offer(&mut runner);
    assert_extort_offer(&runner.state().waiting_for, blind_obedience);
    assert!(!tapped(&runner, basin), "reach guard: the Basin is unused");

    float(&mut runner, plains);
    float(&mut runner, island);
    assert_extort_offer(&runner.state().waiting_for, blind_obedience);
    assert_eq!(pool(&runner), mana(&[(W, 1), (U, 1)]));

    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(
        window_source(&waiting_for),
        Some(basin),
        "the manual Basin stops in its own window at the offer, got {waiting_for:?}"
    );
    assert!(!tapped(&runner, basin), "nothing is paid yet");

    let blue = pip_of(&runner, U);
    pin(&mut runner, blue);
    let waiting_for = pass(&mut runner);
    assert_extort_offer(&waiting_for, blind_obedience);
    assert!(tapped(&runner, basin), "the Basin paid {{T}}");
    assert_eq!(pool(&runner), mana(&[(W, 1), (G, 1), (U, 1)]));

    act(
        &mut runner,
        GameAction::DecideOptionalEffect { accept: true },
    );
    assert_eq!(runner.state().players[P1.0 as usize].life, 19);
    assert_eq!(runner.state().players[P0.0 as usize].life, 21);
    assert_eq!(
        pool(&runner),
        mana(&[(G, 1), (U, 1)]),
        "only the {{W}} could pay {{W/B}}"
    );
}

/// CR 605.3b: the default stays automatic. With {W} the only floating unit, an
/// Auto (or AutoExceptSacrificialMana) Basin pays its `{1}` with it at once and
/// adds {G}{U}, with no window.
#[test]
fn an_auto_basin_still_pays_its_cost_itself() {
    for mode in [
        CastPaymentMode::Auto,
        CastPaymentMode::AutoExceptSacrificialMana,
    ] {
        let mut scenario = scenario_at_main();
        let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
        let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
        let mut runner = build(scenario);
        float(&mut runner, plains);
        assert_eq!(pool(&runner), mana(&[(W, 1)]), "reach guard: {{W}} floats");

        let tap = offered_costed_tap(&runner, basin);
        let waiting_for = act(&mut runner, stamped(&tap, mode));
        assert!(is_priority(&waiting_for), "{mode:?}: {waiting_for:?}");
        assert!(tapped(&runner, basin), "{mode:?}: the Basin paid {{T}}");
        assert_eq!(pool(&runner), mana(&[(G, 1), (U, 1)]), "{mode:?}");
    }
}

/// A Plains beside an untapped Overflowing Basin, nothing floating.
fn basic_and_basin_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario_at_main();
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let runner = build(scenario);
    (runner, basin, plains)
}

/// CR 305.6 + CR 605.3b: a basic land's "{T}: Add {W}." has no mana in its
/// cost, so it produces at once in every payment mode.
#[test]
fn a_basic_land_tap_is_the_same_in_every_mode() {
    for mode in [
        CastPaymentMode::Auto,
        CastPaymentMode::AutoExceptSacrificialMana,
        CastPaymentMode::Manual,
    ] {
        let (mut runner, _, plains) = basic_and_basin_board();
        let tap = offered_tap(&runner, plains);
        let waiting_for = act(&mut runner, stamped(&tap, mode));
        assert!(is_priority(&waiting_for), "{mode:?}: {waiting_for:?}");
        assert!(tapped(&runner, plains), "{mode:?}");
        assert_eq!(pool(&runner), mana(&[(W, 1)]), "{mode:?}");
    }
}

/// Reach guard for the basic-land row: on that same board the Manual stamp
/// does arrive, and opens the Basin's window (CR 602.2b + CR 601.2g + CR 605.3a).
#[test]
fn the_basic_land_board_opens_the_basins_window_in_manual() {
    let (mut runner, basin, plains) = basic_and_basin_board();
    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
    assert!(!tapped(&runner, basin) && !tapped(&runner, plains));
}

/// Whether `land`'s ability at `index` has mana in its cost.
fn ability_costs_mana(runner: &GameRunner, land: ObjectId, index: usize) -> bool {
    runner.state().objects[&land]
        .abilities
        .get(index)
        .is_some_and(|ability| match &ability.cost {
            Some(AbilityCost::Mana { .. }) => true,
            Some(AbilityCost::Composite { costs }) => costs
                .iter()
                .any(|cost| matches!(cost, AbilityCost::Mana { .. })),
            _ => false,
        })
}

/// Every engine-offered row of `land` whose mana ability has mana in its cost
/// (Arena of Glory's "{R}, {T}, Exert this land: Add {R}{R}. ...", not its
/// "{T}: Add {R}.").
fn offered_mana_paying_taps(runner: &GameRunner, land: ObjectId) -> Vec<GameAction> {
    offered_taps(runner, land)
        .into_iter()
        .filter(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection
                    .ability_index
                    .is_some_and(|index| ability_costs_mana(runner, land, index)))
        })
        .collect()
}

/// Sunken Ruins' offered "{U/B}, {T}: Add {U}{U}" row.
fn ruins_blue_blue_tap(runner: &GameRunner, ruins: ObjectId) -> GameAction {
    offered_taps(runner, ruins)
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.atomic_combination.as_deref() == Some(&[U, U][..]))
        })
        .expect("reach guard: the Ruins offer {U}{U}")
}

/// Sunken Ruins ("{T}: Add {C}.\n{U/B}, {T}: Add {U}{U}, {U}{B}, or {B}{B}.")
/// and Overflowing Basin untapped beside an Island and a Swamp tapped for mana
/// ({U}{B} floating), plus `spare_islands` untapped Islands.
fn sunken_ruins_board(spare_islands: usize) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = scenario_at_main();
    let ruins = add(&mut scenario, P0, "Sunken Ruins", Zone::Battlefield);
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
    let swamp = add(&mut scenario, P0, "Swamp", Zone::Battlefield);
    let spare: Vec<ObjectId> = (0..spare_islands)
        .map(|_| add(&mut scenario, P0, "Island", Zone::Battlefield))
        .collect();
    let mut runner = build(scenario);
    float(&mut runner, island);
    float(&mut runner, swamp);
    assert_eq!(
        pool(&runner),
        mana(&[(U, 1), (B, 1)]),
        "reach guard: {{U}}{{B}} floats"
    );
    (runner, ruins, basin, spare)
}

/// Asserts `waiting_for` asks P0 which half of Sunken Ruins' `{U/B}` pays.
fn assert_asks_which_half_pays(waiting_for: &WaitingFor, context: &str) {
    let WaitingFor::PayManaAbilityMana {
        player, options, ..
    } = waiting_for
    else {
        panic!(
            "{context}: CR 601.2b: the half that pays {{U/B}} is asked first, got {waiting_for:?}"
        );
    };
    assert_eq!(*player, P0, "{context}");
    let mut sorted = options.clone();
    sorted.sort();
    let mut expected = vec![vec![U], vec![B]];
    expected.sort();
    assert_eq!(sorted, expected, "{context}: both halves are offered");
}

/// CR 602.2b + CR 601.2b + CR 107.4e: Sunken Ruins' "{U/B}, {T}: Add {U}{U},
/// {U}{B}, or {B}{B}." has a hybrid cost whose half the player announces before
/// mana abilities are activated (CR 601.2g), so a land tap pays it
/// automatically whatever its stamp. Tapped for {U}{U} with {U}{B} floating,
/// the Manual and AutoExceptSacrificialMana stamps stop exactly where Auto
/// does: asking which half pays `{U/B}`, with nothing paid. The answered {B}
/// is the unit spent. On the same board the Basin's `{1}` still opens its
/// window in Manual, so the stamp does reach the reducer.
#[test]
fn a_manual_stamp_on_a_filter_land_is_paid_as_auto() {
    let mut auto_prompt: Option<WaitingFor> = None;
    for mode in [
        CastPaymentMode::Auto,
        CastPaymentMode::Manual,
        CastPaymentMode::AutoExceptSacrificialMana,
    ] {
        let (mut runner, ruins, _, _) = sunken_ruins_board(0);
        let tap = ruins_blue_blue_tap(&runner, ruins);
        let waiting_for = act(&mut runner, stamped(&tap, mode));
        assert_asks_which_half_pays(&waiting_for, &format!("{mode:?}"));
        assert!(!tapped(&runner, ruins), "{mode:?}: nothing is paid yet");
        assert_eq!(
            pool(&runner),
            mana(&[(U, 1), (B, 1)]),
            "{mode:?}: nothing is paid yet"
        );
        match &auto_prompt {
            None => auto_prompt = Some(waiting_for.clone()),
            Some(auto) => assert_eq!(&waiting_for, auto, "{mode:?} stops exactly where Auto does"),
        }

        let waiting_for = act(
            &mut runner,
            GameAction::PayManaAbilityMana { payment: vec![B] },
        );
        assert!(is_priority(&waiting_for), "{mode:?}: {waiting_for:?}");
        assert!(tapped(&runner, ruins), "{mode:?}: the Ruins paid {{T}}");
        assert_eq!(
            pool(&runner),
            mana(&[(U, 3)]),
            "{mode:?}: the answered {{B}} paid {{U/B}}"
        );
    }

    // Reach guard: the Manual stamp arrives on this board.
    let (mut runner, _, basin, _) = sunken_ruins_board(0);
    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
}

/// Arena of Glory and Overflowing Basin untapped beside a Mountain tapped for
/// mana: P0 has {R} floating.
fn arena_of_glory_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = scenario_at_main();
    let arena = add(&mut scenario, P0, "Arena of Glory", Zone::Battlefield);
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let mountain = add(&mut scenario, P0, "Mountain", Zone::Battlefield);
    let mut runner = build(scenario);
    // Arena of Glory enters tapped unless its controller controls a Mountain.
    runner.state_mut().objects.get_mut(&arena).unwrap().tapped = false;
    float(&mut runner, mountain);
    assert_eq!(pool(&runner), mana(&[(R, 1)]), "reach guard: {{R}} floats");
    (runner, arena, basin)
}

/// CR 602.2b + CR 601.2h: Arena of Glory's "{R}, {T}, Exert this land: Add
/// {R}{R}. If any of that mana is spent on a creature spell, it gains haste
/// until end of turn." has a coloured mana cost, so a land tap pays it
/// automatically whatever its stamp. With {R} floating, the Manual stamp ends
/// where Auto does: the floating {R} paid `{R}`, the Arena is tapped, and
/// {R}{R} is added. On the same board the Basin's `{1}` still opens its window
/// in Manual, so the stamp does reach the reducer.
#[test]
fn a_manual_stamp_on_a_coloured_cost_land_is_paid_as_auto() {
    let mut auto_result: Option<WaitingFor> = None;
    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        let (mut runner, arena, _) = arena_of_glory_board();
        let taps = offered_mana_paying_taps(&runner, arena);
        assert_eq!(
            taps.len(),
            1,
            "reach guard: the Arena offers {{R}}{{R}} (tapped: {}, rows: {:?})",
            tapped(&runner, arena),
            offered_taps(&runner, arena)
        );
        let waiting_for = act(&mut runner, stamped(&taps[0], mode));
        assert_eq!(
            window_source(&waiting_for),
            None,
            "{mode:?}: no manual window opens for the Arena's {{R}}"
        );
        assert!(is_priority(&waiting_for), "{mode:?}: {waiting_for:?}");
        assert!(tapped(&runner, arena), "{mode:?}: the Arena paid {{T}}");
        assert_eq!(
            pool(&runner),
            mana(&[(R, 2)]),
            "{mode:?}: the floating {{R}} paid {{R}}; {{R}}{{R}} is added"
        );
        match &auto_result {
            None => auto_result = Some(waiting_for),
            Some(auto) => assert_eq!(&waiting_for, auto, "{mode:?} ends where Auto does"),
        }
    }

    // Reach guard: the Manual stamp arrives on this board.
    let (mut runner, _, basin) = arena_of_glory_board();
    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
}

/// CR 601.2b + CR 601.2g via CR 602.2b (Graven Cairns ruling: "{(b/r)}, {T}" is
/// the same as saying "{B}, {T} or {R}, {T}."): the half of Sunken Ruins'
/// `{U/B}` is bound before any other mana ability can be activated. Tapped in
/// Manual, the Ruins ask `{U}` or `{B}` at once; a spare Island's offered tap
/// is refused at that prompt and changes nothing, and the answered {U} is the
/// unit spent.
#[test]
fn a_filter_land_tapped_in_manual_binds_its_half_before_any_other_mana_ability() {
    // Reach guard: the spare Island's offered tap is a live row at priority.
    {
        let (mut runner, _, _, spare) = sunken_ruins_board(1);
        let island_tap = offered_tap(&runner, spare[0]);
        let waiting_for = act(&mut runner, island_tap);
        assert!(is_priority(&waiting_for), "{waiting_for:?}");
        assert!(
            tapped(&runner, spare[0]),
            "the spare Island taps at priority"
        );
    }

    let (mut runner, ruins, _, spare) = sunken_ruins_board(1);
    let island = spare[0];
    let island_tap = offered_tap(&runner, island);
    let tap = ruins_blue_blue_tap(&runner, ruins);
    let prompt = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_asks_which_half_pays(&prompt, "Manual");
    assert!(!tapped(&runner, ruins), "nothing is paid before the answer");

    for mode in [CastPaymentMode::Manual, CastPaymentMode::Auto] {
        assert!(
            runner.act(stamped(&island_tap, mode)).is_err(),
            "{mode:?}: CR 601.2b: no mana ability is activated before the half is announced"
        );
        assert_eq!(runner.state().waiting_for, prompt, "{mode:?}");
        assert_eq!(pool(&runner), mana(&[(U, 1), (B, 1)]), "{mode:?}");
        assert!(
            !tapped(&runner, island),
            "{mode:?}: the Island stays untapped"
        );
    }

    let waiting_for = act(
        &mut runner,
        GameAction::PayManaAbilityMana { payment: vec![U] },
    );
    assert!(is_priority(&waiting_for), "{waiting_for:?}");
    assert!(tapped(&runner, ruins), "the Ruins paid {{T}}");
    assert_eq!(
        pool(&runner),
        mana(&[(B, 1), (U, 2)]),
        "the answered {{U}} paid {{U/B}}"
    );
}

/// CR 605.1b + CR 605.4a + CR 603.2: Wild Growth's "Whenever enchanted land is
/// tapped for mana, its controller adds an additional {G}." still adds its {G}
/// when the land's ability is confirmed from the manual window, as it does for
/// the automatic tap.
#[test]
fn wild_growth_still_adds_its_mana_to_a_manually_paid_basin() {
    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        let mut scenario = scenario_at_main();
        let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
        let growth = add(&mut scenario, P0, "Wild Growth", Zone::Battlefield);
        let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
        let island = add(&mut scenario, P0, "Island", Zone::Battlefield);
        let mut runner = build(scenario);
        flush_layers(runner.state_mut());
        attach_to(runner.state_mut(), growth, basin);
        flush_layers(runner.state_mut());
        float(&mut runner, plains);
        float(&mut runner, island);
        assert_eq!(pool(&runner), mana(&[(W, 1), (U, 1)]), "reach guard");

        let tap = offered_costed_tap(&runner, basin);
        let mut waiting_for = act(&mut runner, stamped(&tap, mode));
        if mode == CastPaymentMode::Manual {
            assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
            let blue = pip_of(&runner, U);
            pin(&mut runner, blue);
            waiting_for = pass(&mut runner);
            assert!(is_priority(&waiting_for), "{waiting_for:?}");
            assert_eq!(
                pool(&runner),
                mana(&[(W, 1), (G, 2), (U, 1)]),
                "the Basin's {{G}}{{U}} and Wild Growth's {{G}}"
            );
        } else {
            assert!(is_priority(&waiting_for), "{waiting_for:?}");
            assert_eq!(pool(&runner).values().sum::<usize>(), 4, "Auto");
            assert_eq!(pool(&runner).get(&G), Some(&2), "Auto");
        }
        assert!(tapped(&runner, basin), "{mode:?}");
    }
}

/// CR 733.1: withdrawing the manual Basin at its window reverses the
/// activation: the Basin is untapped and the pool is as it was.
#[test]
fn a_withdrawn_manual_basin_leaves_the_land_and_pool_as_they_were() {
    let (mut runner, basin) = floating_basin_board();
    let tap = offered_costed_tap(&runner, basin);
    let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
    assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
    let blue = pip_of(&runner, U);
    pin(&mut runner, blue);

    let waiting_for = act(&mut runner, GameAction::CancelCast);
    assert!(is_priority(&waiting_for), "{waiting_for:?}");
    assert!(!tapped(&runner, basin), "the withdrawn Basin is untapped");
    assert_eq!(pool(&runner), mana(&[(W, 1), (U, 1)]));
}

/// The payment mode is the player's declaration, not part of the engine's
/// offer: a stale land tap stays refused however it is stamped.
#[test]
fn a_manual_stamp_does_not_revive_a_stale_land_tap() {
    let mut scenario = scenario_at_main();
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let mut runner = build(scenario);
    float(&mut runner, plains);

    let tap = offered_costed_tap(&runner, basin);
    act(&mut runner, tap.clone());
    assert!(tapped(&runner, basin), "reach guard: the Basin resolved");
    assert_eq!(pool(&runner), mana(&[(G, 1), (U, 1)]));

    assert!(
        runner.act(stamped(&tap, CastPaymentMode::Manual)).is_err(),
        "the tapped Basin's old offer is no longer legal"
    );
    assert!(is_priority(&runner.state().waiting_for));
    assert_eq!(pool(&runner), mana(&[(G, 1), (U, 1)]));
}

/// The wire shape: Auto is the default and is not written, a payload without
/// the key reads as Auto, and Manual survives a round trip.
#[test]
fn the_payment_mode_of_a_land_tap_is_optional_on_the_wire() {
    let (runner, basin) = floating_basin_board();
    let offered = offered_costed_tap(&runner, basin);

    let auto = serde_json::to_value(&offered).unwrap();
    assert_eq!(
        auto["data"].get("payment_mode"),
        None,
        "Auto is the default and is omitted: {auto}"
    );
    assert_eq!(
        serde_json::from_value::<GameAction>(auto).unwrap(),
        offered,
        "a payload without the key reads as Auto"
    );

    let manual = serde_json::to_value(stamped(&offered, CastPaymentMode::Manual)).unwrap();
    assert_eq!(
        manual["data"]["payment_mode"],
        json!({"type": "Manual"}),
        "Manual survives a round trip: {manual}"
    );
}

/// The presentation surfaces of every choice P0's interaction view offers for
/// exactly `action` (matched by its opaque action id): empty when it is not
/// offered.
fn offered_surfaces(
    runner: &GameRunner,
    action: &GameAction,
) -> Vec<Vec<engine::types::interaction::InteractionPresentationSurface>> {
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, interaction_action_id,
    };
    use engine::types::interaction::{
        InteractionOpportunityResponse, InteractionPresentationSurface, InteractionSessionId,
    };

    let mut bound = runner.state().clone();
    bind_interaction_authority(&mut bound, InteractionSessionId("viewer".to_string()))
        .expect("the interaction authority binds");
    let filtered = engine::game::visibility::filter_state_for_viewer(&bound, P0);
    let view = derive_viewer_interaction(&bound, &filtered, P0);
    let wanted = interaction_action_id(action);
    view.opportunities
        .iter()
        .flat_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::ExactChoices { choices } => choices.iter(),
            InteractionOpportunityResponse::Schema { candidates, .. } => candidates.iter(),
        })
        .filter(|choice| {
            choice.surfaces.iter().any(|surface| {
                matches!(
                    surface,
                    InteractionPresentationSurface::Action { action_id: Some(id), .. }
                        if *id == wanted
                )
            })
        })
        .map(|choice| choice.surfaces.clone())
        .collect()
}

/// The values of a choice's `PaymentMode` value surfaces, in order.
fn payment_modes(
    surfaces: &[engine::types::interaction::InteractionPresentationSurface],
) -> Vec<&str> {
    use engine::types::interaction::{InteractionPresentationSurface, InteractionRoleCode};
    surfaces
        .iter()
        .filter_map(|surface| match surface {
            InteractionPresentationSurface::Value {
                role: InteractionRoleCode::PaymentMode,
                value,
                ..
            } => Some(value.as_str()),
            _ => None,
        })
        .collect()
}

/// CR 605.3a: the interaction view offers a manual twin for a land tap that has
/// a mana payment to make (Overflowing Basin's `{1}`), told apart from the
/// automatic one by its payment mode, and none for a basic land, which has no
/// payment of its own to make.
#[test]
fn a_manual_sibling_is_offered_for_a_costed_land_and_not_for_a_basic() {
    let (runner, basin, plains) = basic_and_basin_board();
    let basin_tap = offered_costed_tap(&runner, basin);
    let plains_tap = offered_tap(&runner, plains);

    let auto = offered_surfaces(&runner, &basin_tap);
    let manual = offered_surfaces(&runner, &stamped(&basin_tap, CastPaymentMode::Manual));
    assert_eq!(auto.len(), 1, "the Basin's tap has an automatic candidate");
    assert_eq!(manual.len(), 1, "the Basin's tap has a manual sibling");
    assert_eq!(
        payment_modes(&auto[0]),
        ["auto"],
        "the automatic candidate shows its payment mode: {:?}",
        auto[0]
    );
    assert_eq!(
        payment_modes(&manual[0]),
        ["manual"],
        "the manual sibling shows its payment mode: {:?}",
        manual[0]
    );

    let plains = offered_surfaces(&runner, &plains_tap);
    assert_eq!(plains.len(), 1, "reach guard: the Plains' tap is offered");
    assert!(
        payment_modes(&plains[0]).is_empty(),
        "a basic land's lone tap carries no payment mode: {:?}",
        plains[0]
    );
    assert!(
        offered_surfaces(&runner, &stamped(&plains_tap, CastPaymentMode::Manual)).is_empty(),
        "a basic land's tap has no manual sibling"
    );
}

/// CR 605.3a: a land tap paid automatically in every mode (Sunken Ruins'
/// `{U/B}`, Arena of Glory's `{R}`) gets no manual sibling in the interaction
/// view, and its lone choice carries no payment mode. Overflowing Basin's `{1}`
/// on the same board keeps both, and the Ruins' "{T}: Add {C}." and a Plains,
/// with no mana in their costs, have neither.
#[test]
fn a_fenced_land_tap_has_no_manual_sibling() {
    let mut scenario = scenario_at_main();
    let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
    let ruins = add(&mut scenario, P0, "Sunken Ruins", Zone::Battlefield);
    let arena = add(&mut scenario, P0, "Arena of Glory", Zone::Battlefield);
    let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
    let floated =
        ["Island", "Swamp", "Mountain"].map(|name| add(&mut scenario, P0, name, Zone::Battlefield));
    let mut runner = build(scenario);
    // Arena of Glory enters tapped unless its controller controls a Mountain.
    runner.state_mut().objects.get_mut(&arena).unwrap().tapped = false;
    for land in floated {
        float(&mut runner, land);
    }
    assert_eq!(
        pool(&runner),
        mana(&[(U, 1), (B, 1), (R, 1)]),
        "reach guard"
    );

    let ruins_taps = offered_mana_paying_taps(&runner, ruins);
    assert!(
        ruins_taps.contains(&ruins_blue_blue_tap(&runner, ruins)),
        "reach guard: the Ruins' {{U/B}} rows are offered: {ruins_taps:?}"
    );
    let arena_taps = offered_mana_paying_taps(&runner, arena);
    assert_eq!(
        arena_taps.len(),
        1,
        "reach guard: the Arena offers {{R}}{{R}} (tapped: {}, rows: {:?})",
        tapped(&runner, arena),
        offered_taps(&runner, arena)
    );
    for tap in ruins_taps.iter().chain(&arena_taps) {
        let auto = offered_surfaces(&runner, tap);
        assert_eq!(auto.len(), 1, "the automatic tap is offered: {tap:?}");
        assert!(
            payment_modes(&auto[0]).is_empty(),
            "a land tap paid automatically in every mode carries no payment mode: {:?}",
            auto[0]
        );
        assert!(
            offered_surfaces(&runner, &stamped(tap, CastPaymentMode::Manual)).is_empty(),
            "no manual sibling: {tap:?}"
        );
    }

    let basin_tap = offered_costed_tap(&runner, basin);
    let auto = offered_surfaces(&runner, &basin_tap);
    let manual = offered_surfaces(&runner, &stamped(&basin_tap, CastPaymentMode::Manual));
    assert_eq!(auto.len(), 1, "the Basin's tap has an automatic candidate");
    assert_eq!(manual.len(), 1, "the Basin's tap has a manual sibling");
    assert_eq!(payment_modes(&auto[0]), ["auto"], "{:?}", auto[0]);
    assert_eq!(payment_modes(&manual[0]), ["manual"], "{:?}", manual[0]);

    let colorless_tap = offered_taps(&runner, ruins)
        .into_iter()
        .find(|tap| !ruins_taps.contains(tap))
        .expect("reach guard: the Ruins offer {T}: Add {C}");
    for tap in [colorless_tap, offered_tap(&runner, plains)] {
        let auto = offered_surfaces(&runner, &tap);
        assert_eq!(auto.len(), 1, "reach guard: the tap is offered: {tap:?}");
        assert!(payment_modes(&auto[0]).is_empty(), "{:?}", auto[0]);
        assert!(
            offered_surfaces(&runner, &stamped(&tap, CastPaymentMode::Manual)).is_empty(),
            "no manual sibling: {tap:?}"
        );
    }
}

/// CR 605.3a + CR 117.1d + CR 118.3a: a manual Overflowing Basin tapped inside a
/// manual Rakdos Signet's window ("{1}, {T}: Add {B}{R}.") opens its own window;
/// a Plains tapped there pays its `{1}`, and confirming returns to the Signet's
/// window with the Basin's {G}{U} added and the Signet's own pins untouched.
/// The Signet's pin alone then decides which of {G}/{U} pays its `{1}`.
#[test]
fn a_manual_basin_inside_a_manual_signets_window_opens_its_own_window_and_returns() {
    for (pinned, left) in [
        (G, mana(&[(U, 1), (B, 1), (R, 1)])),
        (U, mana(&[(G, 1), (B, 1), (R, 1)])),
    ] {
        let mut scenario = scenario_at_main();
        let signet = add(&mut scenario, P0, "Rakdos Signet", Zone::Battlefield);
        let basin = add(&mut scenario, P0, "Overflowing Basin", Zone::Battlefield);
        let plains = add(&mut scenario, P0, "Plains", Zone::Battlefield);
        let mut runner = build(scenario);
        let ability_index = runner.state().objects[&signet]
            .abilities
            .iter()
            .position(is_mana_ability)
            .expect("the Signet's mana ability");

        // (1) The Signet's own window.
        let waiting_for = act(
            &mut runner,
            GameAction::ActivateAbility {
                source_id: signet,
                ability_index,
                payment_mode: CastPaymentMode::Manual,
            },
        );
        assert_eq!(window_source(&waiting_for), Some(signet), "{waiting_for:?}");
        assert!(pool(&runner).is_empty());

        // (2) The Basin, stamped Manual, opens its own window inside it.
        let tap = offered_costed_tap(&runner, basin);
        let waiting_for = act(&mut runner, stamped(&tap, CastPaymentMode::Manual));
        assert_eq!(
            window_source(&waiting_for),
            Some(basin),
            "the Basin opens its own window inside the Signet's, got {waiting_for:?}"
        );
        assert!(!tapped(&runner, basin) && !tapped(&runner, plains));
        assert!(pool(&runner).is_empty());

        // (3) The Plains pays nothing and returns to the Basin's window.
        float(&mut runner, plains);
        let waiting_for = runner.state().waiting_for.clone();
        assert_eq!(window_source(&waiting_for), Some(basin), "{waiting_for:?}");
        assert!(tapped(&runner, plains));
        assert_eq!(pool(&runner), mana(&[(W, 1)]));

        // (4) Confirming the Basin returns to the Signet's window.
        let waiting_for = pass(&mut runner);
        assert_eq!(window_source(&waiting_for), Some(signet), "{waiting_for:?}");
        assert!(tapped(&runner, basin), "the Basin paid {{T}}");
        assert!(!tapped(&runner, signet), "the Signet is not paid yet");
        assert_eq!(pool(&runner), mana(&[(G, 1), (U, 1)]));
        let view = derive_views(runner.state(), Some(P0))
            .mana_ability_payment
            .expect("the Signet's payment view");
        assert_eq!(view.source_id, signet);
        assert!(
            view.pinned_pool_units.is_empty(),
            "the Basin's payment leaves the Signet's pins empty"
        );

        // (5) The Signet's pin decides its payer.
        let pip = pip_of(&runner, pinned);
        let waiting_for = pin(&mut runner, pip);
        assert_eq!(window_source(&waiting_for), Some(signet), "{waiting_for:?}");
        let waiting_for = pass(&mut runner);
        assert!(is_priority(&waiting_for), "{waiting_for:?}");
        assert!(tapped(&runner, signet), "the Signet paid {{T}}");
        assert_eq!(pool(&runner), left, "the pinned {pinned:?} paid the {{1}}");
    }
}

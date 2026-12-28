//! CR 602.1a + CR 107.5 + CR 605.3b: the engine's manual mana undo
//! (`GameAction::UntapLandForMana`) is a convenience, not a rules action. It
//! untaps the source and removes all of that source's mana from the pool. So an
//! activation is undoable only when every component of its activation cost is
//! {T} (deny-by-default) — mana paid (CR 118.3a), energy paid (CR 107.14),
//! another permanent tapped, counters removed and every other cost are not
//! refunded — and only while all of the source's floating mana is what that
//! activation made: Skyshroud Elf's paid "{1}: Add {R} or {W}." and Relic of
//! Legends' tap-a-legend ability, in either order with the {T} ability, and a
//! Mana Flare bonus made for another land, refuse the undo. Such an activation
//! is never offered for undo and an undo of it is refused.
//!
//! - #12750, Cabal Coffers: "{2}, {T}: Add {B} for each Swamp you control."
//!   Undo used to remove the {B} and untap Coffers while the lands that paid {2}
//!   stayed tapped.
//! - #10798, Sunken Ruins: "{T}: Add {C}.\n{U/B}, {T}: Add {U}{U}, {U}{B}, or
//!   {B}{B}." Undo used to drop the floating {U} that paid {U/B}.
//!
//! Other cards (verbatim Oracle text):
//! - Rakdos Signet: "{1}, {T}: Add {B}{R}."
//! - Llanowar Elves: "{T}: Add {G}."
//! - Aether Hub: "When this land enters, you get {E} (an energy counter).\n{T}:
//!   Add {C}.\n{T}, Pay {E}: Add one mana of any color."
//! - Survivors' Encampment: "{T}: Add {C}.\n{T}, Tap an untapped creature you
//!   control: Add one mana of any color."
//! - Basic lands: CR 305.6 intrinsic "{T}: Add [mana symbol]."
//! - Skyshroud Elf: "{T}: Add {G}.\n{1}: Add {R} or {W}."
//! - Relic of Legends: "{T}: Add one mana of any color.\nTap an untapped
//!   legendary creature you control: Add one mana of any color."
//! - Mana Flare: "Whenever a player taps a land for mana, that player adds one
//!   mana of any type that land produced."
//! - Isamaru, Hound of Konda: no rules text (a legendary creature for Relic of
//!   Legends to tap).
//! - Kinnan, Bonder Prodigy: "Whenever you tap a nonland permanent for mana,
//!   add one mana of any type that permanent produced.\n{5}{G}{U}: Look at the
//!   top five cards of your library. You may put a non-Human creature card from
//!   among them onto the battlefield. Put the rest on the bottom of your library
//!   in a random order."
//! - Cryptolith Rite: "Creatures you control have "{T}: Add one mana of any
//!   color.""
//! - Forsaken Monument: "Colorless creatures you control get +2/+2.\nWhenever
//!   you tap a permanent for {C}, add an additional {C}.\nWhenever you cast a
//!   colorless spell, you gain 2 life."
//! - Ultima, Origin of Oblivion: "Flying\nWhenever Ultima attacks, put a blight
//!   counter on target land. For as long as that land has a blight counter on
//!   it, it loses all land types and abilities and has "{T}: Add {C}."\nWhenever
//!   you tap a land for {C}, add an additional {C}."
//! - Regal Behemoth: "Trample\nWhen this creature enters, you become the
//!   monarch.\nWhenever you tap a land for mana while you're the monarch, add an
//!   additional one mana of any color."
//! - Wastes: "{T}: Add {C}."
//!
//! https://github.com/phase-rs/phase/issues/12750
//! https://github.com/phase-rs/phase/issues/10798
//! https://github.com/phase-rs/phase/pull/12992 (review: undo must never
//! remove mana another activation of the source made)

use std::collections::BTreeMap;

use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::printed_cards::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::AbilityCost;
use engine::types::actions::GameAction;
use engine::types::events::{BoundActivationCost, GameEvent};
use engine::types::game_state::{CastPaymentMode, ManaChoice, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const B: ManaType = ManaType::Black;
const C: ManaType = ManaType::Colorless;
const G: ManaType = ManaType::Green;
const R: ManaType = ManaType::Red;
const U: ManaType = ManaType::Blue;
const W: ManaType = ManaType::White;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Builds a main-phase board of real fixture cards on P0's battlefield and
/// returns the runner plus each card's id, in order. Creatures are marked as
/// having been controlled since the turn began (harness setup) so their {T}
/// abilities can be activated.
fn board(names: &[&str]) -> (GameRunner, Vec<ObjectId>) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ids: Vec<ObjectId> = names
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    for id in &ids {
        runner
            .state_mut()
            .objects
            .get_mut(id)
            .expect("the card is on the battlefield")
            .summoning_sick = false;
    }
    (runner, ids)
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

/// The only engine-offered land tap for `land`.
fn offered_tap(runner: &GameRunner, land: ObjectId) -> GameAction {
    let taps = offered_taps(runner, land);
    assert_eq!(taps.len(), 1, "one offered tap for the land: {taps:?}");
    taps.into_iter().next().unwrap()
}

/// The first engine-offered land tap for `land` whose printed mana ability's
/// cost satisfies `cost_matches`.
fn offered_tap_with_cost(
    runner: &GameRunner,
    land: ObjectId,
    cost_matches: impl Fn(&AbilityCost) -> bool,
) -> GameAction {
    let abilities = &runner.state().objects[&land].abilities;
    offered_taps(runner, land)
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection
                    .ability_index
                    .and_then(|index| abilities.get(index))
                    .and_then(|ability| ability.cost.as_ref())
                    .is_some_and(&cost_matches))
        })
        .expect("reach guard: the engine offers a tap of the wanted mana ability")
}

fn is_tap_only(cost: &AbilityCost) -> bool {
    matches!(cost, AbilityCost::Tap)
}

fn has_leaf(cost: &AbilityCost, leaf: fn(&AbilityCost) -> bool) -> bool {
    match cost {
        AbilityCost::Composite { costs } => costs.iter().any(|cost| has_leaf(cost, leaf)),
        other => leaf(other),
    }
}

/// The single `ActivateManaSource` row the engine offers for `source`.
fn activate_mana_source(runner: &GameRunner, source: ObjectId) -> GameAction {
    let rows: Vec<_> = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .filter(|selection| selection.source.object_id == source)
        .collect();
    assert_eq!(rows.len(), 1, "reach guard: one mana-source row: {rows:?}");
    GameAction::ActivateManaSource {
        selection: rows.into_iter().next().unwrap(),
    }
}

/// The single `ActivateManaSource` row the engine offers for `source`'s printed
/// mana ability at `ability_index`.
fn mana_source_row(runner: &GameRunner, source: ObjectId, ability_index: usize) -> GameAction {
    let rows: Vec<_> = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .filter(|selection| {
            selection.source.object_id == source && selection.ability_index == Some(ability_index)
        })
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "reach guard: one mana-source row for ability {ability_index}: {rows:?}"
    );
    GameAction::ActivateManaSource {
        selection: rows.into_iter().next().unwrap(),
    }
}

/// The index of `source`'s printed mana ability whose cost is exactly {T}
/// (`tap_only`) or is anything else.
fn mana_ability_index(runner: &GameRunner, source: ObjectId, tap_only: bool) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| {
            is_mana_ability(ability) && ability.cost.as_ref().is_some_and(is_tap_only) == tap_only
        })
        .expect("reach guard: the source has the wanted mana ability")
}

/// Answers the pending mana color prompt with `color`.
fn choose_color(runner: &mut GameRunner, color: ManaType) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseManaColor { player, .. } if player == P0),
        "reach guard: asks for a color, got {:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        },
    );
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    match runner.act(action.clone()) {
        Ok(result) => result.events,
        Err(error) => panic!(
            "{action:?} rejected at {:?}: {error:?}",
            runner.state().waiting_for
        ),
    }
}

/// Asserts the activation completed: priority is back with P0 and nothing is on
/// the stack (CR 605.3b: mana abilities don't use the stack).
fn assert_completed(runner: &GameRunner, context: &str) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "{context}: back at P0's priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty(), "{context}: empty stack");
}

fn undo(runner: &mut GameRunner, source: ObjectId) -> bool {
    runner
        .act(GameAction::UntapLandForMana { object_id: source })
        .is_ok()
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

/// P0's floating mana, counted per type.
fn pool(runner: &GameRunner) -> BTreeMap<ManaType, usize> {
    let mut counts = BTreeMap::new();
    for unit in runner.state().players[P0.0 as usize].mana_pool.units() {
        *counts.entry(unit.color).or_default() += 1;
    }
    counts
}

fn mana(counts: &[(ManaType, usize)]) -> BTreeMap<ManaType, usize> {
    counts.iter().copied().collect()
}

fn energy(runner: &GameRunner) -> u32 {
    runner.state().players[P0.0 as usize].energy
}

/// The sources recorded as undoable for P0.
fn tracked(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .lands_tapped_for_mana
        .get(&P0)
        .cloned()
        .unwrap_or_default()
}

/// The undo affordances the client is shown.
fn published_undos(runner: &GameRunner, viewer: PlayerId) -> Vec<ObjectId> {
    let state = runner.state();
    let filtered = engine::game::visibility::filter_state_for_viewer(state, viewer);
    engine::game::derived_views::derive_filtered_views(state, &filtered, Some(viewer))
        .undoable_mana_taps
}

/// The cost `source`'s mana activation bound in `events`.
fn bound_cost(events: &[GameEvent], source: ObjectId) -> BoundActivationCost {
    events
        .iter()
        .find_map(|event| match event {
            GameEvent::AbilityActivated {
                source_id,
                activation_cost,
                ..
            } if *source_id == source => Some(activation_cost.clone()),
            _ => None,
        })
        .expect("reach guard: the source's activation completed")
}

/// Asserts `source`'s activation is neither recorded nor offered for undo, an
/// undo of it is refused, and the refusal changed nothing.
fn assert_refused(runner: &mut GameRunner, source: ObjectId, context: &str) {
    // CR 602.1a + CR 605.3b: undo cannot refund a cost component other than {T}.
    assert!(
        !tracked(runner).contains(&source),
        "{context}: not recorded as undoable"
    );
    assert!(
        !published_undos(runner, P0).contains(&source),
        "{context}: undo not offered"
    );
    let before_pool = pool(runner);
    let before_energy = energy(runner);
    assert!(!undo(runner, source), "{context}: undo refused");
    assert_eq!(pool(runner), before_pool, "{context}: pool unchanged");
    assert_eq!(energy(runner), before_energy, "{context}: energy unchanged");
    assert!(tapped(runner, source), "{context}: source still tapped");
}

// ---------------------------------------------------------------------------
// Cabal Coffers (#12750)
// ---------------------------------------------------------------------------

/// Activates Cabal Coffers with `action` on Coffers + Swamp + Mountain +
/// Mountain, asserts the payment, and checks the undo refusal.
fn coffers_case(route: &str, action: impl Fn(&GameRunner, ObjectId) -> GameAction) {
    let (mut runner, ids) = board(&["Cabal Coffers", "Swamp", "Mountain", "Mountain"]);
    let [coffers, swamp, mountain_a, mountain_b] = ids[..] else {
        unreachable!()
    };
    let activation = action(&runner, coffers);
    let events = act(&mut runner, activation);
    assert_completed(&runner, route);

    // Reach: CR 118.3a, the {2} was paid by tapping the Swamp and one Mountain;
    // Coffers counts the one Swamp (still controlled while tapped).
    assert!(matches!(
        bound_cost(&events, coffers),
        BoundActivationCost::Cost(cost)
            if has_leaf(&cost, |c| matches!(c, AbilityCost::Mana { .. }))
    ));
    assert!(tapped(&runner, coffers), "{route}: Coffers tapped");
    assert!(tapped(&runner, swamp), "{route}: the Swamp paid {{2}}");
    assert_eq!(
        [mountain_a, mountain_b]
            .into_iter()
            .filter(|&m| tapped(&runner, m))
            .count(),
        1,
        "{route}: exactly one Mountain paid {{2}}"
    );
    assert_eq!(pool(&runner), mana(&[(B, 1)]), "{route}: one {{B}}");

    // CR 602.1a + CR 118.3a: undo cannot return the {2}, so it is refused and
    // the payers stay tapped.
    assert_refused(&mut runner, coffers, route);
    assert!(
        published_undos(&runner, P0).is_empty(),
        "{route}: no undo offered"
    );
    assert!(tapped(&runner, swamp), "{route}: the Swamp stays tapped");
    for payer in [swamp, mountain_a, mountain_b] {
        assert!(
            !undo(&mut runner, payer),
            "{route}: a payer cannot be undone"
        );
    }
    assert_eq!(pool(&runner), mana(&[(B, 1)]), "{route}: the {{B}} stays");
}

/// R1: the offered `TapLandForMana` row.
#[test]
fn cabal_coffers_tap_land_for_mana_is_not_undoable() {
    coffers_case("TapLandForMana", offered_tap);
}

/// R2: the `ActivateAbility` land arm, the record's second production caller.
#[test]
fn cabal_coffers_activate_ability_is_not_undoable() {
    coffers_case("ActivateAbility", |runner, coffers| {
        let ability_index = runner.state().objects[&coffers]
            .abilities
            .iter()
            .position(is_mana_ability)
            .expect("reach guard: Coffers has a mana ability");
        GameAction::ActivateAbility {
            source_id: coffers,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        }
    });
}

/// R3: `ActivateManaSource`.
#[test]
fn cabal_coffers_activate_mana_source_is_not_undoable() {
    coffers_case("ActivateManaSource", activate_mana_source);
}

/// R3b: a nonland mana rock, Rakdos Signet "{1}, {T}: Add {B}{R}.", is refused
/// the same way on `ActivateManaSource`.
#[test]
fn rakdos_signet_activate_mana_source_is_not_undoable() {
    let (mut runner, ids) = board(&["Rakdos Signet", "Swamp", "Mountain"]);
    let [signet, swamp, mountain] = ids[..] else {
        unreachable!()
    };
    let activation = activate_mana_source(&runner, signet);
    act(&mut runner, activation);
    assert_completed(&runner, "Signet");

    // Reach: CR 118.3a, one land paid {1}; the Signet added {B}{R}.
    assert!(tapped(&runner, signet));
    assert_eq!(
        [swamp, mountain]
            .into_iter()
            .filter(|&land| tapped(&runner, land))
            .count(),
        1,
        "one land paid {{1}}"
    );
    assert_eq!(pool(&runner), mana(&[(B, 1), (R, 1)]));

    assert_refused(&mut runner, signet, "Signet");
}

// ---------------------------------------------------------------------------
// Sunken Ruins (#10798)
// ---------------------------------------------------------------------------

/// Sunken Ruins and an Island, with the Island tapped for {U} through its
/// offered row first.
fn ruins_with_floating_blue() -> (GameRunner, ObjectId, ObjectId) {
    let (mut runner, ids) = board(&["Sunken Ruins", "Island"]);
    let [ruins, island] = ids[..] else {
        unreachable!()
    };
    let tap = offered_tap(&runner, island);
    act(&mut runner, tap);
    assert_eq!(
        published_undos(&runner, P0),
        vec![island],
        "reach: Island undoable"
    );
    assert_eq!(pool(&runner), mana(&[(U, 1)]));
    (runner, ruins, island)
}

/// R4: the hybrid {U/B} is a mana payment on either half (CR 118.3a); undo
/// must never drop the floating {U} that paid it.
#[test]
fn sunken_ruins_filter_ability_is_not_undoable() {
    let (mut runner, ruins, island) = ruins_with_floating_blue();
    let tap = offered_taps(&runner, ruins)
        .into_iter()
        .find(|action| {
            matches!(action, GameAction::TapLandForMana { selection, .. }
                if selection.atomic_combination.as_deref() == Some(&[U, U][..]))
        })
        .expect("reach guard: the Ruins offer {U}{U}");
    let events = act(&mut runner, tap);
    assert_completed(&runner, "Ruins {U}{U}");

    // Reach: the floating {U} paid {U/B}; the Ruins added {U}{U}.
    assert!(matches!(
        bound_cost(&events, ruins),
        BoundActivationCost::Cost(cost)
            if has_leaf(&cost, |c| matches!(c, AbilityCost::Mana { .. }))
    ));
    assert!(tapped(&runner, ruins));
    assert_eq!(pool(&runner), mana(&[(U, 2)]));

    // CR 602.1a + CR 118.3a: undo cannot return the {U} spent on {U/B}.
    assert_refused(&mut runner, ruins, "Ruins {U}{U}");
    assert!(published_undos(&runner, P0).is_empty(), "no undo offered");
    // The Island's {U} was spent, so its undo stays refused too.
    assert!(
        !undo(&mut runner, island),
        "the spent Island cannot be undone"
    );
    assert_eq!(pool(&runner), mana(&[(U, 2)]), "no mana lost");
}

/// R5b: the same Sunken Ruins object's "{T}: Add {C}" stays undoable. The
/// decision keys on the activation's bound cost, not on the object.
#[test]
fn sunken_ruins_tap_only_ability_stays_undoable() {
    let (mut runner, ruins, island) = ruins_with_floating_blue();
    let tap = offered_tap_with_cost(&runner, ruins, is_tap_only);
    act(&mut runner, tap);
    assert_completed(&runner, "Ruins {C}");
    assert_eq!(pool(&runner), mana(&[(U, 1), (C, 1)]));
    assert!(
        published_undos(&runner, P0).contains(&ruins),
        "undo offered"
    );

    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, ruins), "undo accepted");
    assert_eq!(pool(&runner), mana(&[(U, 1)]));
    assert!(!tapped(&runner, ruins));
    assert!(tapped(&runner, island), "the Island's own tap is untouched");
}

// ---------------------------------------------------------------------------
// Cost-free controls
// ---------------------------------------------------------------------------

/// R5: a basic Swamp's intrinsic "{T}: Add {B}" (CR 305.6) stays undoable.
#[test]
fn basic_land_tap_stays_undoable() {
    let (mut runner, ids) = board(&["Swamp"]);
    let swamp = ids[0];
    let tap = offered_tap(&runner, swamp);
    act(&mut runner, tap);
    assert_completed(&runner, "Swamp");
    assert_eq!(published_undos(&runner, P0), vec![swamp]);
    assert_eq!(pool(&runner), mana(&[(B, 1)]));

    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, swamp), "undo accepted");
    assert_eq!(pool(&runner), mana(&[]));
    assert!(!tapped(&runner, swamp));
    assert!(tracked(&runner).is_empty(), "record cleared");
}

/// R9: Llanowar Elves "{T}: Add {G}." through `ActivateManaSource` stays
/// undoable.
#[test]
fn llanowar_elves_activate_mana_source_stays_undoable() {
    let (mut runner, ids) = board(&["Llanowar Elves"]);
    let elves = ids[0];
    let activation = activate_mana_source(&runner, elves);
    act(&mut runner, activation);
    assert_completed(&runner, "Elves");
    assert!(tapped(&runner, elves));
    assert_eq!(pool(&runner), mana(&[(G, 1)]));
    assert!(
        published_undos(&runner, P0).contains(&elves),
        "undo offered"
    );

    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, elves), "undo accepted");
    assert_eq!(pool(&runner), mana(&[]));
    assert!(!tapped(&runner, elves));
}

/// R6: in the same turn, a cost-free tap keeps its undo after a refused Cabal
/// Coffers activation, and the Coffers refusal survives that undo.
#[test]
fn cost_free_tap_keeps_undo_beside_refused_coffers() {
    let (mut runner, ids) = board(&["Cabal Coffers", "Swamp", "Mountain", "Mountain", "Forest"]);
    let [coffers, _, _, _, forest] = ids[..] else {
        unreachable!()
    };
    let activation = offered_tap(&runner, coffers);
    act(&mut runner, activation);
    assert_completed(&runner, "Coffers");
    assert!(tapped(&runner, coffers));
    assert!(
        !tapped(&runner, forest),
        "reach: the Forest did not pay {{2}}"
    );
    assert_eq!(pool(&runner), mana(&[(B, 1)]));

    let tap = offered_tap(&runner, forest);
    act(&mut runner, tap);
    assert_completed(&runner, "Forest");
    let offered = published_undos(&runner, P0);
    assert!(offered.contains(&forest), "Forest undo offered");
    // CR 602.1a + CR 118.3a: Coffers' {2} is not refundable.
    assert!(!offered.contains(&coffers), "Coffers undo not offered");

    assert!(undo(&mut runner, forest), "Forest undo accepted");
    assert_eq!(pool(&runner), mana(&[(B, 1)]));
    assert!(!tapped(&runner, forest));
    assert!(!undo(&mut runner, coffers), "Coffers undo still refused");
    assert_eq!(pool(&runner), mana(&[(B, 1)]));
    assert!(tapped(&runner, coffers));
}

// ---------------------------------------------------------------------------
// Other non-{T} costs
// ---------------------------------------------------------------------------

/// R10: Aether Hub "{T}, Pay {E}: Add one mana of any color." CR 107.14: paying
/// {E} removes an energy counter, which undo cannot give back. Its "{T}: Add
/// {C}" stays undoable with energy unchanged.
#[test]
fn aether_hub_energy_ability_is_not_undoable() {
    let pays_energy =
        |cost: &AbilityCost| has_leaf(cost, |c| matches!(c, AbilityCost::PayEnergy { .. }));

    let (mut runner, ids) = board(&["Aether Hub"]);
    let hub = ids[0];
    runner.state_mut().players[P0.0 as usize].energy = 2;
    let tap = offered_tap_with_cost(&runner, hub, pays_energy);
    let events = act(&mut runner, tap);
    assert_completed(&runner, "Hub {E}");

    // Reach: the {E} was paid and one mana added.
    assert!(matches!(
        bound_cost(&events, hub),
        BoundActivationCost::Cost(cost) if pays_energy(&cost)
    ));
    assert!(tapped(&runner, hub));
    assert_eq!(pool(&runner).values().sum::<usize>(), 1);
    assert_eq!(energy(&runner), 1);

    // CR 107.14 + CR 602.1a: the energy is not refunded, so undo is refused.
    assert_refused(&mut runner, hub, "Hub {E}");
    assert!(published_undos(&runner, P0).is_empty(), "no undo offered");
    assert_eq!(energy(&runner), 1);

    // Identity sibling: the same Hub's "{T}: Add {C}" stays undoable.
    let (mut runner, ids) = board(&["Aether Hub"]);
    let hub = ids[0];
    runner.state_mut().players[P0.0 as usize].energy = 2;
    let tap = offered_tap_with_cost(&runner, hub, is_tap_only);
    act(&mut runner, tap);
    assert_completed(&runner, "Hub {C}");
    assert_eq!(pool(&runner), mana(&[(C, 1)]));
    assert!(published_undos(&runner, P0).contains(&hub), "undo offered");
    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, hub), "undo accepted");
    assert_eq!(pool(&runner), mana(&[]));
    assert_eq!(energy(&runner), 2);
    assert!(!tapped(&runner, hub));
}

/// R11: Survivors' Encampment "{T}, Tap an untapped creature you control: Add
/// one mana of any color." Tapping the creature doesn't use {T}; undo would
/// leave it tapped, so it is never undoable. Its "{T}: Add {C}" stays undoable.
#[test]
fn survivors_encampment_tap_creature_ability_is_not_undoable() {
    let taps_creature =
        |cost: &AbilityCost| has_leaf(cost, |c| matches!(c, AbilityCost::TapCreatures { .. }));

    let (mut runner, ids) = board(&["Survivors' Encampment", "Llanowar Elves"]);
    let [encampment, elves] = ids[..] else {
        unreachable!()
    };
    let tap = offered_tap_with_cost(&runner, encampment, taps_creature);
    act(&mut runner, tap);
    // The tap-a-creature cost is chosen by the player.
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { kind: PayCostKind::TapCreatures { .. }, choices, .. }
                if choices.contains(&elves)
        ),
        "asks which creature to tap, got {:?}",
        runner.state().waiting_for
    );
    let events = act(&mut runner, GameAction::SelectCards { cards: vec![elves] });
    assert_completed(&runner, "Encampment");

    // Reach: the creature was tapped for the cost and one mana added.
    assert!(matches!(
        bound_cost(&events, encampment),
        BoundActivationCost::Cost(cost) if taps_creature(&cost)
    ));
    assert!(tapped(&runner, encampment));
    assert!(tapped(&runner, elves));
    assert_eq!(pool(&runner).values().sum::<usize>(), 1);

    // CR 602.1a: undo would leave the Elves tapped, so it is refused. The
    // activation paused on the tap-creature prompt, so no undo was recorded
    // (as at base); the cost-axis gate backs it, pinned by the
    // `TapCreatures` row of `undo_refunds_only_activation_costs_whose_every_leaf_is_tap`.
    assert_refused(&mut runner, encampment, "Encampment");
    assert!(tapped(&runner, elves), "the Elves stay tapped");

    // Identity sibling: the same Encampment's "{T}: Add {C}" stays undoable.
    let (mut runner, ids) = board(&["Survivors' Encampment", "Llanowar Elves"]);
    let encampment = ids[0];
    let tap = offered_tap_with_cost(&runner, encampment, is_tap_only);
    act(&mut runner, tap);
    assert_completed(&runner, "Encampment {C}");
    assert!(
        published_undos(&runner, P0).contains(&encampment),
        "undo offered"
    );
    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, encampment), "undo accepted");
    assert_eq!(pool(&runner), mana(&[]));
    assert!(!tapped(&runner, encampment));
}

// ---------------------------------------------------------------------------
// Another activation of the same source (PR #12992 F1)
// ---------------------------------------------------------------------------

/// Asserts `source`'s undo is withdrawn and refused with P0's pool unchanged
/// at `expected` and `source` still tapped. CR 106.4 + CR 605.3b: undo would
/// remove all of the source's mana, including mana another activation made.
fn assert_undo_withdrawn(
    runner: &mut GameRunner,
    source: ObjectId,
    expected: &BTreeMap<ManaType, usize>,
    context: &str,
) {
    assert_eq!(
        &pool(runner),
        expected,
        "{context}: reach, pool before undo"
    );
    assert!(
        !tracked(runner).contains(&source),
        "{context}: not recorded as undoable"
    );
    assert!(
        !published_undos(runner, P0).contains(&source),
        "{context}: undo not offered"
    );
    assert!(!undo(runner, source), "{context}: undo refused");
    assert_eq!(&pool(runner), expected, "{context}: pool unchanged");
    assert!(tapped(runner, source), "{context}: source still tapped");
}

/// Skyshroud Elf "{1}: Add {R} or {W}." through `ActivateManaSource`, paying
/// {1} with the floating {R}, answering White.
fn elf_paid_ability(runner: &mut GameRunner, elf: ObjectId) {
    let paid = mana_ability_index(runner, elf, false);
    let activation = mana_source_row(runner, elf, paid);
    act(runner, activation);
    choose_color(runner, W);
    assert_completed(runner, "Elf {1}");
}

/// Skyshroud Elf "{T}: Add {G}." through `ActivateManaSource`.
fn elf_tap_ability(runner: &mut GameRunner, elf: ObjectId) {
    let tap = mana_ability_index(runner, elf, true);
    let activation = mana_source_row(runner, elf, tap);
    act(runner, activation);
    assert_completed(runner, "Elf {T}");
}

/// R1 (F1): Skyshroud Elf, paid ability first. CR 118.3a: the Mountain's {R}
/// paid "{1}: Add {R} or {W}.", which undo can't refund; a later "{T}: Add
/// {G}." must not be undoable while the {W} floats, since undo would remove it.
#[test]
fn skyshroud_elf_paid_then_tap_undo_never_removes_paid_mana() {
    let (mut runner, ids) = board(&["Skyshroud Elf", "Mountain"]);
    let [elf, mountain] = ids[..] else {
        unreachable!()
    };
    let tap = offered_tap(&runner, mountain);
    act(&mut runner, tap);
    elf_paid_ability(&mut runner, elf);
    assert!(
        tapped(&runner, mountain),
        "reach: the Mountain's {{R}} paid"
    );
    assert!(!tapped(&runner, elf), "reach: {{1}} does not tap the Elf");
    assert_eq!(pool(&runner), mana(&[(W, 1)]));

    elf_tap_ability(&mut runner, elf);
    assert!(tapped(&runner, elf));
    assert_undo_withdrawn(&mut runner, elf, &mana(&[(G, 1), (W, 1)]), "Elf paid first");
}

/// R2 (F1): Skyshroud Elf, {T} ability first, then the paid ability through
/// `ActivateManaSource` (`via_activate_ability == false`) or through
/// `ActivateAbility`, the route that never calls the record. The paid
/// activation's boundary withdraws the {T} undo.
fn elf_tap_then_paid(via_activate_ability: bool) {
    let route = if via_activate_ability {
        "ActivateAbility"
    } else {
        "ActivateManaSource"
    };
    let (mut runner, ids) = board(&["Skyshroud Elf", "Mountain"]);
    let [elf, mountain] = ids[..] else {
        unreachable!()
    };
    elf_tap_ability(&mut runner, elf);
    // Reach: the {T} activation alone is undoable, so the later refusal is the
    // withdrawal, not a tap that was never recorded.
    assert!(
        published_undos(&runner, P0).contains(&elf),
        "{route}: the Elf's {{T}} alone is undoable"
    );
    let tap = offered_tap(&runner, mountain);
    act(&mut runner, tap);
    assert_eq!(pool(&runner), mana(&[(G, 1), (R, 1)]));

    if via_activate_ability {
        let ability_index = mana_ability_index(&runner, elf, false);
        act(
            &mut runner,
            GameAction::ActivateAbility {
                source_id: elf,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        choose_color(&mut runner, W);
        assert_completed(&runner, "Elf {1} via ActivateAbility");
    } else {
        elf_paid_ability(&mut runner, elf);
    }
    assert!(tapped(&runner, mountain));
    assert_undo_withdrawn(&mut runner, elf, &mana(&[(G, 1), (W, 1)]), route);
}

#[test]
fn skyshroud_elf_tap_then_paid_activate_mana_source_withdraws_undo() {
    elf_tap_then_paid(false);
}

#[test]
fn skyshroud_elf_tap_then_paid_activate_ability_withdraws_undo() {
    elf_tap_then_paid(true);
}

/// Relic of Legends "Tap an untapped legendary creature you control: Add one
/// mana of any color." through `ActivateManaSource`, tapping Isamaru on the
/// `PayCost` prompt, answering White.
fn relic_tap_legend_ability(runner: &mut GameRunner, relic: ObjectId, isamaru: ObjectId) {
    let paid = mana_ability_index(runner, relic, false);
    let activation = mana_source_row(runner, relic, paid);
    act(runner, activation);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::PayCost { choices, .. } if choices.contains(&isamaru)
        ),
        "reach guard: asks which legend to tap, got {:?}",
        runner.state().waiting_for
    );
    act(
        runner,
        GameAction::SelectCards {
            cards: vec![isamaru],
        },
    );
    choose_color(runner, W);
    assert_completed(runner, "Relic tap-legend");
    assert!(tapped(runner, isamaru), "reach: Isamaru paid the cost");
}

/// Relic of Legends "{T}: Add one mana of any color.", answering Green. It asks
/// for a color, so it is recorded before it produces mana.
fn relic_tap_ability(runner: &mut GameRunner, relic: ObjectId) {
    let tap = mana_ability_index(runner, relic, true);
    let activation = mana_source_row(runner, relic, tap);
    act(runner, activation);
    choose_color(runner, G);
    assert_completed(runner, "Relic {T}");
    assert!(tapped(runner, relic));
}

/// R3 (F1): Relic of Legends, tap-a-legend first. Undo can't untap Isamaru, so
/// a later "{T}" activation must not be undoable while the {W} floats.
#[test]
fn relic_of_legends_tap_legend_then_tap_undo_never_removes_paid_mana() {
    let (mut runner, ids) = board(&["Relic of Legends", "Isamaru, Hound of Konda"]);
    let [relic, isamaru] = ids[..] else {
        unreachable!()
    };
    relic_tap_legend_ability(&mut runner, relic, isamaru);
    assert!(
        !tapped(&runner, relic),
        "reach: tap-a-legend leaves Relic untapped"
    );
    relic_tap_ability(&mut runner, relic);
    assert_undo_withdrawn(
        &mut runner,
        relic,
        &mana(&[(G, 1), (W, 1)]),
        "Relic paid first",
    );
    assert!(tapped(&runner, isamaru), "Isamaru stays tapped");
}

/// R4 (F1): Relic of Legends, {T} first. Its color-prompt route records before
/// production; the tap-a-legend activation's boundary (reached on the `PayCost`
/// resume) withdraws it.
#[test]
fn relic_of_legends_tap_then_tap_legend_withdraws_undo() {
    let (mut runner, ids) = board(&["Relic of Legends", "Isamaru, Hound of Konda"]);
    let [relic, isamaru] = ids[..] else {
        unreachable!()
    };
    relic_tap_ability(&mut runner, relic);
    assert!(
        published_undos(&runner, P0).contains(&relic),
        "reach: Relic's {{T}} alone is undoable"
    );
    relic_tap_legend_ability(&mut runner, relic, isamaru);
    assert_undo_withdrawn(
        &mut runner,
        relic,
        &mana(&[(G, 1), (W, 1)]),
        "Relic {T} first",
    );
    assert!(tapped(&runner, isamaru), "Isamaru stays tapped");
}

/// R5: Mana Flare "Whenever a player taps a land for mana, that player adds one
/// mana of any type that land produced." CR 605.1b: undoing a Forest also
/// removes Mana Flare's mana, so once a second Forest's tap adds a Flare {G},
/// neither Forest is undoable. Control: the first Forest alone is.
#[test]
fn mana_flare_second_land_withdraws_shared_undo() {
    // Control: one Forest under Mana Flare stays undoable, Flare's {G} with it.
    let (mut runner, ids) = board(&["Mana Flare", "Forest", "Forest"]);
    let [_, forest_a, forest_b] = ids[..] else {
        unreachable!()
    };
    let tap = offered_tap(&runner, forest_a);
    act(&mut runner, tap);
    assert_completed(&runner, "Forest A");
    assert_eq!(pool(&runner), mana(&[(G, 2)]), "reach: Flare added a {{G}}");
    assert!(
        published_undos(&runner, P0).contains(&forest_a),
        "Forest A alone undoable"
    );
    let mut control = GameRunner::from_state(runner.state().clone());
    assert!(undo(&mut control, forest_a), "control: undo accepted");
    assert_eq!(pool(&control), mana(&[]), "control: both {{G}} removed");
    assert!(!tapped(&control, forest_a));

    let tap = offered_tap(&runner, forest_b);
    act(&mut runner, tap);
    assert_completed(&runner, "Forest B");
    let both = mana(&[(G, 4)]);
    for forest in [forest_a, forest_b] {
        assert_undo_withdrawn(&mut runner, forest, &both, "two Forests under Flare");
    }
}

/// R6: identity sibling. Skyshroud Elf's "{T}: Add {G}." alone stays undoable.
#[test]
fn skyshroud_elf_tap_alone_stays_undoable() {
    let (mut runner, ids) = board(&["Skyshroud Elf"]);
    let elf = ids[0];
    elf_tap_ability(&mut runner, elf);
    assert_eq!(pool(&runner), mana(&[(G, 1)]));
    assert!(published_undos(&runner, P0).contains(&elf), "undo offered");
    // CR 107.5: {T} is the whole cost, so untapping reverses it.
    assert!(undo(&mut runner, elf), "undo accepted");
    assert_eq!(pool(&runner), mana(&[]));
    assert!(!tapped(&runner, elf));
}

/// The first `ActivateManaSource` row the engine offers for `source`'s mana
/// ability at `ability_index` (Cryptolith Rite's granted ability is offered once
/// per color it can make; each asks for the color on activation).
fn first_mana_source_row(
    runner: &GameRunner,
    source: ObjectId,
    ability_index: usize,
) -> GameAction {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| {
            selection.source.object_id == source && selection.ability_index == Some(ability_index)
        })
        .unwrap_or_else(|| panic!("reach guard: a mana-source row for ability {ability_index}"));
    GameAction::ActivateManaSource { selection }
}

/// Kinnan, Bonder Prodigy taps for Cryptolith Rite's granted "{T}: Add one mana
/// of any color.", answering Blue. Its own trigger adds a {U} too.
fn kinnan_rite_tap(runner: &mut GameRunner, kinnan: ObjectId) {
    let granted = mana_ability_index(runner, kinnan, true);
    let activation = first_mana_source_row(runner, kinnan, granted);
    act(runner, activation);
    choose_color(runner, U);
    assert_completed(runner, "Kinnan {T}");
    assert!(tapped(runner, kinnan));
}

/// Llanowar Elves' printed "{T}: Add {G}."; Kinnan's trigger adds a {G} whose
/// source is Kinnan.
fn elves_printed_tap(runner: &mut GameRunner, elves: ObjectId) {
    let row = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == elves && selection.mana_type == G)
        .expect("reach guard: Llanowar Elves' printed {T}: Add {G}.");
    act(runner, GameAction::ActivateManaSource { selection: row });
    assert_completed(runner, "Elves {T}");
    assert!(tapped(runner, elves));
}

/// R8 (F1): Kinnan, Bonder Prodigy under Cryptolith Rite, with Llanowar
/// Elves. CR 605.1b + CR 106.4: undoing either permanent removes all of
/// Kinnan's mana, and Kinnan is the trigger source coupled to both taps, so
/// once the second tap adds its Kinnan bonus neither tap is undoable: undo
/// never removes mana the other permanent's activation made. Control: the
/// first tap alone is undoable.
fn kinnan_shared_trigger_source(kinnan_first: bool) {
    let order = if kinnan_first {
        "Kinnan first"
    } else {
        "Elves first"
    };
    let (mut runner, ids) = board(&[
        "Cryptolith Rite",
        "Kinnan, Bonder Prodigy",
        "Llanowar Elves",
    ]);
    let [_, kinnan, elves] = ids[..] else {
        unreachable!()
    };
    let (first, alone) = if kinnan_first {
        kinnan_rite_tap(&mut runner, kinnan);
        (kinnan, mana(&[(U, 2)]))
    } else {
        elves_printed_tap(&mut runner, elves);
        (elves, mana(&[(G, 2)]))
    };
    assert_eq!(pool(&runner), alone, "{order}: reach, Kinnan's bonus added");
    assert!(
        published_undos(&runner, P0).contains(&first),
        "{order}: the first tap alone is undoable"
    );

    if kinnan_first {
        elves_printed_tap(&mut runner, elves);
    } else {
        kinnan_rite_tap(&mut runner, kinnan);
    }
    let both = mana(&[(G, 2), (U, 2)]);
    for source in [kinnan, elves] {
        assert_undo_withdrawn(&mut runner, source, &both, order);
    }
}

#[test]
fn kinnan_bonus_for_elves_withdraws_kinnan_undo() {
    kinnan_shared_trigger_source(true);
}

#[test]
fn kinnan_tap_withdraws_elves_undo() {
    kinnan_shared_trigger_source(false);
}

// ---------------------------------------------------------------------------
// A coupled trigger source that doesn't fire (PR #12992 review round 2)
// ---------------------------------------------------------------------------

/// Forsaken Monument's verbatim Oracle text (it is not in the integration
/// fixture, so the parser builds it from this text).
const FORSAKEN_MONUMENT: &str = "Colorless creatures you control get +2/+2.\nWhenever you tap a permanent for {C}, add an additional {C}.\nWhenever you cast a colorless spell, you gain 2 life.";

/// Like [`board`], with Forsaken Monument (built from its Oracle text) first.
fn board_with_monument(names: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let monument = scenario
        .add_artifact_from_oracle(P0, "Forsaken Monument", FORSAKEN_MONUMENT)
        .id();
    let ids: Vec<ObjectId> = names
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db);
    (runner, monument, ids)
}

/// Taps `land` through its first offered `TapLandForMana` row (Regal
/// Behemoth's bonus adds a row per color, offered even while no one is the
/// monarch).
fn tap_land(runner: &mut GameRunner, land: ObjectId, context: &str) {
    let tap = offered_taps(runner, land)
        .into_iter()
        .next()
        .unwrap_or_else(|| panic!("{context}: reach guard, a tap of the land is offered"));
    act(runner, tap);
    assert_completed(runner, context);
    assert!(tapped(runner, land), "{context}: tapped");
}

/// Two Forests under a coupled trigger source whose trigger fires for neither
/// tap. CR 605.1b + CR 106.4: the second tap adds no mana from that source, so
/// the first Forest's undo still removes only its own {G}.
fn untriggered_source_keeps_first_undo(
    mut runner: GameRunner,
    forest_a: ObjectId,
    forest_b: ObjectId,
    context: &str,
) {
    tap_land(&mut runner, forest_a, context);
    assert_eq!(pool(&runner), mana(&[(G, 1)]), "{context}: reach, no bonus");
    tap_land(&mut runner, forest_b, context);
    assert_eq!(pool(&runner), mana(&[(G, 2)]), "{context}: reach, no bonus");
    let offered = published_undos(&runner, P0);
    assert!(
        offered.contains(&forest_a) && offered.contains(&forest_b),
        "{context}: both Forests stay undoable: {offered:?}"
    );
    assert!(undo(&mut runner, forest_a), "{context}: undo A accepted");
    assert!(!tapped(&runner, forest_a), "{context}: A untapped");
    assert!(tapped(&runner, forest_b), "{context}: B stays tapped");
    assert_eq!(pool(&runner), mana(&[(G, 1)]), "{context}: B's {{G}} stays");
}

/// R9 (review round 2): Forsaken Monument "Whenever you tap a permanent for
/// {C}, add an additional {C}." doesn't trigger for a Forest's {G}, so tapping
/// a second Forest leaves the first Forest's undo offered and exact.
#[test]
fn forsaken_monument_untriggered_second_forest_keeps_first_undo() {
    let (runner, _, ids) = board_with_monument(&["Forest", "Forest"]);
    let [forest_a, forest_b] = ids[..] else {
        unreachable!()
    };
    untriggered_source_keeps_first_undo(runner, forest_a, forest_b, "Monument");
}

/// R9 siblings: Ultima, Origin of Oblivion's "Whenever you tap a land for {C},
/// add an additional {C}." and Regal Behemoth's "Whenever you tap a land for
/// mana while you're the monarch, add an additional one mana of any color."
/// (no one is the monarch) don't trigger for a Forest either.
#[test]
fn untriggered_land_bonus_sources_keep_first_forest_undo() {
    for source in ["Ultima, Origin of Oblivion", "Regal Behemoth"] {
        let (runner, ids) = board(&[source, "Forest", "Forest"]);
        assert_eq!(runner.state().monarch, None, "{source}: no monarch");
        let [_, forest_a, forest_b] = ids[..] else {
            unreachable!()
        };
        untriggered_source_keeps_first_undo(runner, forest_a, forest_b, source);
    }
}

/// R10 (review round 2): Forsaken Monument does trigger for Wastes' {C}. CR
/// 605.1b + CR 106.4: undoing the Forest would also remove Monument's {C} made
/// for Wastes, so the Forest's undo is withdrawn, in either order. The Wastes
/// undo stays exact (its {C} and Monument's {C}) when the Forest's {G} is all
/// that is left.
fn monument_colorless_tap_case(forest_first: bool) {
    let order = if forest_first {
        "Forest first"
    } else {
        "Wastes first"
    };
    let (mut runner, _, ids) = board_with_monument(&["Forest", "Wastes"]);
    let [forest, wastes] = ids[..] else {
        unreachable!()
    };
    if forest_first {
        tap_land(&mut runner, forest, order);
        assert!(
            published_undos(&runner, P0).contains(&forest),
            "{order}: the Forest alone is undoable"
        );
        tap_land(&mut runner, wastes, order);
    } else {
        tap_land(&mut runner, wastes, order);
        assert_eq!(
            pool(&runner),
            mana(&[(C, 2)]),
            "{order}: reach, bonus {{C}}"
        );
        tap_land(&mut runner, forest, order);
    }
    let all = mana(&[(C, 2), (G, 1)]);
    assert_undo_withdrawn(&mut runner, forest, &all, order);
    assert!(
        published_undos(&runner, P0).contains(&wastes),
        "{order}: the Wastes tap is undoable"
    );
    assert!(undo(&mut runner, wastes), "{order}: undo Wastes accepted");
    assert_eq!(
        pool(&runner),
        mana(&[(G, 1)]),
        "{order}: the Forest's {{G}} stays"
    );
    assert!(!tapped(&runner, wastes), "{order}: Wastes untapped");
}

#[test]
fn forsaken_monument_colorless_tap_withdraws_forest_undo() {
    monument_colorless_tap_case(true);
}

#[test]
fn forsaken_monument_bonus_floating_refuses_forest_undo() {
    monument_colorless_tap_case(false);
}

//! Control-change census: a Horde creature taken by the printed Control Magic
//! leaves the Horde census (controller-scoped) while its owner stays the Horde
//! seat. The Horde library stays stocked throughout, so the census drop is a
//! controller effect, not decking. Every card is the exported `CardDatabase`
//! face loaded through `add_real_card` and driven through public `GameRunner`
//! actions; the only synthetic setup is a mana pool, one named textless filler
//! card, and re-seating the active player for the sorcery-speed cast.

use engine::game::derived_views::derive_views;
use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn card(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

// CR 106.4: seed a pool sufficient for the printed cost before the cast.
fn fund(scenario: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        mana.iter()
            .map(|&kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn library(runner: &GameRunner, seat: PlayerId) -> Vec<ObjectId> {
    runner.state().library_of(seat).iter().copied().collect()
}

// Seat `seat` as the active player with priority so the next sorcery-speed cast has a legal
// window. Control Magic itself is still announced, targeted, and resolved through the public
// `GameRunner` cast pipeline.
fn give_turn(runner: &mut GameRunner, seat: PlayerId) {
    let state = runner.state_mut();
    state.active_player = seat;
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
}

/// CR 613.1b: the survivor's Control Magic changes the Horde creature's
/// controller in layer 2 without changing its owner, so the Horde census —
/// controller-scoped — drops the seat while the library stays stocked.
///
/// Revert guard: scoping the census to owners instead of controllers keeps
/// `{horde: 1}` after the theft — the post-cast emptiness assertions flip.
#[test]
fn control_magic_drops_horde_census_without_changing_ownership() {
    let config = FormatConfig::horde(ChallengeDeck::CybermanHorde.default_ruleset());
    let horde = config
        .archenemy_player()
        .expect("the Horde config names its archenemy seat");
    let survivor = if horde == PlayerId(0) {
        PlayerId(1)
    } else {
        PlayerId(0)
    };

    let mut scenario = GameScenario::new_with_format(config, 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // Control Magic is {2}{U}{U}; keep surplus so auto-payment cannot strand the cast.
    fund(
        &mut scenario,
        survivor,
        &[
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    // The Horde library stays non-empty throughout: the census drop below is a
    // controller effect, not decking.
    scenario.add_card_to_library_top(horde, "Horde Filler");
    let victim = card(&mut scenario, horde, "Grizzly Bears", Zone::Battlefield);
    // Control Magic: "Enchant creature
    // You control enchanted creature."
    let control = card(&mut scenario, survivor, "Control Magic", Zone::Hand);
    assert_eq!(
        shared_card_db()
            .expect("printed fixture")
            .get_face_by_name("Control Magic")
            .expect("Control Magic face")
            .oracle_text
            .as_deref(),
        Some("Enchant creature\nYou control enchanted creature.")
    );

    let mut runner = scenario.build();
    assert!(
        runner.state().seat_order.contains(&horde) && runner.state().seat_order.contains(&survivor),
        "both derived seats must be seated, got {:?}",
        runner.state().seat_order
    );

    // Pre-cast: the bear is a phased-in Horde-controlled creature, so it censuses.
    assert_eq!(
        runner.state().objects[&victim].zone,
        Zone::Battlefield,
        "the Horde bear must start on the battlefield"
    );
    let census_before = derive_views(runner.state(), None)
        .horde
        .expect("Horde games project a Horde view")
        .creature_counts;
    assert_eq!(
        census_before.get(&horde),
        Some(&1),
        "one Horde-controlled creature censuses as {{horde: 1}}"
    );
    assert_eq!(census_before.len(), 1, "nothing else may census");
    assert!(
        !library(&runner, horde).is_empty(),
        "the Horde library must start stocked"
    );

    give_turn(&mut runner, survivor);
    runner.cast(control).target_object(victim).resolve();

    // Post-cast: the spell resolved cleanly and the bear stayed put.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the cast must resolve back to priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty after the Control Magic resolves"
    );
    let bear = &runner.state().objects[&victim];
    assert_eq!(
        bear.zone,
        Zone::Battlefield,
        "the stolen bear stays on the battlefield"
    );
    assert_eq!(
        bear.owner, horde,
        "the layer-2 control change keeps ownership"
    );
    assert_eq!(
        bear.controller, survivor,
        "Control Magic took control of the bear"
    );

    // ...but the Horde census lost the seat: it is controller-scoped.
    let census_after = derive_views(runner.state(), None)
        .horde
        .expect("Horde games project a Horde view")
        .creature_counts;
    assert!(
        !census_after.contains_key(&horde),
        "the stolen bear must leave the Horde census, got {census_after:?}"
    );
    assert!(
        census_after.is_empty(),
        "no Horde seat controls a creature, got {census_after:?}"
    );
    assert!(
        !library(&runner, horde).is_empty(),
        "the Horde library stayed stocked: the census drop is a controller effect, not decking"
    );
}

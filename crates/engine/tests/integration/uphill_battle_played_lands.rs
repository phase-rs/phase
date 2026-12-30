//! Uphill Battle: "Creatures played by your opponents enter tapped."
//!
//! CR 614.12: whether a land is a creature "played by" an opponent is read as it would exist on
//! the battlefield. Its land play (CR 305.1) counts, and so do effects that make it a creature.

use crate::support::shared_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const UPHILL_BATTLE: &str = "Creatures played by your opponents enter tapped.";

/// P0's main phase with `enchantments` on the battlefield, `hero` controlling Uphill Battle, and
/// `name` in P0's `zone`.
fn game(
    hero: PlayerId,
    enchantments: &[&str],
    name: &str,
    zone: Zone,
    spell: Option<&str>,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = shared_card_db().expect("card fixtures");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        [ManaType::Black, ManaType::Colorless]
            .into_iter()
            .flat_map(|kind| (0..6).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
            .collect(),
    );
    scenario.add_enchantment_from_oracle(hero, "Uphill Battle", UPHILL_BATTLE);
    for enchantment in enchantments {
        scenario.add_real_card(P0, enchantment, Zone::Battlefield, db);
    }
    let card = scenario.add_real_card(P0, name, zone, db);
    let spell = spell.map(|spell| scenario.add_real_card(P0, spell, Zone::Hand, db));
    (scenario.build(), card, spell)
}

/// P0 plays the land `name`; the answer is whether it entered tapped.
fn played_land_enters_tapped(hero: PlayerId, enchantments: &[&str], name: &str) -> bool {
    let (mut runner, land, _) = game(hero, enchantments, name, Zone::Hand, None);
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land is playable");
    let land = &runner.state().objects[&land];
    assert_eq!(land.zone, Zone::Battlefield, "{name} was played");
    land.tapped
}

/// CR 305.1 + CR 614.12: a land creature an opponent plays enters tapped, whether it is printed as
/// a creature or Living Plane makes it one. A plain land and the enchantment's own controller's
/// land creature don't.
#[test]
fn creature_lands_played_by_an_opponent_enter_tapped() {
    assert!(played_land_enters_tapped(P1, &[], "Dryad Arbor"));
    assert!(played_land_enters_tapped(P1, &["Living Plane"], "Forest"));
    assert!(!played_land_enters_tapped(P1, &[], "Forest"));
    assert!(!played_land_enters_tapped(P0, &[], "Dryad Arbor"));
}

/// CR 305.4: a land creature that an effect puts onto the battlefield wasn't played.
#[test]
fn a_reanimated_creature_land_enters_untapped() {
    let (mut runner, arbor, reanimate) =
        game(P1, &[], "Dryad Arbor", Zone::Graveyard, Some("Reanimate"));
    runner
        .cast(reanimate.expect("Reanimate is in hand"))
        .target_object(arbor)
        .resolve();
    let arbor = &runner.state().objects[&arbor];
    assert_eq!(arbor.zone, Zone::Battlefield, "Reanimate returned it");
    assert!(!arbor.tapped);
}

//! Uphill Battle: "Creatures played by your opponents enter tapped."
//!
//! CR 614.12: whether a land is a creature "played by" an opponent is read as it would exist on
//! the battlefield. Its land play (CR 305.1) counts, and so do effects that make it a creature.

use crate::support::shared_card_db;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use flate2::read::GzDecoder;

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
        [ManaType::Black, ManaType::Red, ManaType::Colorless]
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

/// CR 601.2a + CR 616.1b: P0 casts Xantcha, so P0 played it, although it enters under P1.
#[test]
fn xantcha_is_played_by_its_caster_not_by_its_controller() {
    for (hero, tapped) in [(P0, false), (P1, true)] {
        let (mut runner, xantcha, _) = game(hero, &[], "Xantcha, Sleeper Agent", Zone::Hand, None);
        runner.cast(xantcha).resolve();
        let xantcha = &runner.state().objects[&xantcha];
        assert_eq!((xantcha.zone, xantcha.controller), (Zone::Battlefield, P1));
        assert_eq!(xantcha.tapped, tapped, "Uphill Battle of {hero:?}");
    }
}

fn play_land(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("the land is playable");
}

/// P0 plays the land `name`; the answer is whether it entered tapped.
fn played_land_enters_tapped(hero: PlayerId, enchantments: &[&str], name: &str) -> bool {
    let (mut runner, land, _) = game(hero, enchantments, name, Zone::Hand, None);
    play_land(&mut runner, land);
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

/// CR 305.9: playing a land isn't casting it, so Containment Priest exiles a played Dryad Arbor.
/// In a v0.153.0 save (`fixtures/legacy_saves/v0_153_0_containment_priest.provenance`), its token
/// copies made by Saw in Half still hold "wasn't cast" as that version stored it.
#[test]
fn containment_priest_tokens_in_a_v0_153_0_save_exile_a_played_dryad_arbor() {
    let db = shared_card_db().expect("card fixtures");
    let saved: PersistedGameState = serde_json::from_reader(GzDecoder::new(
        &include_bytes!(
            "../fixtures/legacy_saves/v0_153_0_containment_priest/containment_priest_tokens.json.gz"
        )[..],
    ))
    .expect("the released save decodes");
    let state = saved
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .and_then(|prepared| {
            prepared.finalize_after_rehydration(|state| {
                rehydrate_game_from_card_db_with_finalization(
                    state,
                    db,
                    CardDbRehydrationFinalization::Defer,
                );
                Ok(())
            })
        })
        .expect("the released save restores");
    let mut runner = GameRunner::from_state(state);
    let [arbor] = runner.state().players[0]
        .hand
        .iter()
        .copied()
        .collect::<Vec<_>>()[..]
    else {
        panic!("only Dryad Arbor is in hand");
    };
    play_land(&mut runner, arbor);
    // CR 616.1: each token has a replacement, and either one exiles the land.
    if let WaitingFor::ReplacementChoice { .. } = runner.state().waiting_for {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("the replacement choice is answered");
    }
    assert_eq!(runner.state().objects[&arbor].zone, Zone::Exile);
}

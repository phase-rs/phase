//! Layer-7c dynamic additive power/toughness saturates at the engine's `i32`
//! limit instead of overflowing.
//!
//! Verbatim Oracle text, as the committed integration fixture stores it:
//!   Serra Avatar: "Serra Avatar's power and toughness are each equal to your
//!     life total.\nWhen Serra Avatar is put into a graveyard from anywhere,
//!     shuffle it into its owner's library."
//!   Light from Within: "Chroma — Each creature you control gets +1/+1 for each
//!     white mana symbol in its mana cost."
//!   Beacon of Immortality: "Double target player's life total. Shuffle Beacon
//!     of Immortality into its owner's library."
//!
//! Bearing rulings:
//!   Light from Within: "Light from Within affects each creature individually.
//!     For example, if you control a creature with mana cost {1}{W}{W} and a
//!     creature with mana cost {W/B}{W/B}{W/B}{W/B}{W/B}, the first creature
//!     gets +2/+2 and the second creature gets +5/+5." Serra Avatar's
//!     {4}{W}{W}{W} gives it +3/+3.
//!   Beacon of Immortality: "Beacon of Immortality's effect counts as life gain
//!     (or life loss, if the life total was negative) for effects that trigger
//!     on or replace life gain (or life loss)."
//!
//! **The reach.** P0 starts at 20 life and casts Beacon of Immortality on
//! itself 27 times. After 26 doublings life is 20·2^26 = 1,342,177,280. The
//! 27th asks for 2,684,354,560, which the engine's life saturation stops at
//! `i32::MAX`. Layer 7a then sets Serra Avatar to `i32::MAX`/`i32::MAX`, and
//! Light from Within's +3 in layer 7c used to overflow there.
//!
//! The 27 copies in hand stand in for redrawing and recasting the one
//! self-shuffling Beacon (CR 100.2a: at most four copies in a constructed
//! deck). Each resolution takes the same path either way.

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Doublings from 20 life: the 27th is the first to pass `i32::MAX`.
const BEACON_CASTS: usize = 27;

/// Beacon of Immortality's mana value ({5}{W}).
const BEACON_MANA: usize = 6;

/// Light from Within's bonus for Serra Avatar's three white mana symbols.
const CHROMA_BONUS: i32 = 3;

fn power_and_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (object.power, object.toughness)
}

#[test]
fn beacon_doublings_saturate_serra_avatar_under_light_from_within() {
    let db = shared_card_db().expect("committed integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Light from Within", Zone::Battlefield, db);
    let beacons: Vec<_> = (0..BEACON_CASTS)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db))
        .collect();
    scenario.with_mana_pool(
        P0,
        (0..BEACON_CASTS * BEACON_MANA)
            .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();

    // Scenario setup places the permanents without running the layer system;
    // settle it once so the initial guard reads the layered board.
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    // CR 613.4a + CR 613.4c: the CDA sets 20/20 in layer 7a, and Light from
    // Within adds +3/+3 in layer 7c.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(20 + CHROMA_BONUS), Some(20 + CHROMA_BONUS))
    );

    let (last, doublings) = beacons.split_last().expect("at least one Beacon");
    for (k, &beacon) in (1_u32..).zip(doublings) {
        runner.cast(beacon).target_player(P0).resolve();
        // CR 701.10d: each Beacon doubles P0's life total.
        let life = 20_i32 << k;
        assert_eq!(runner.life(P0), life, "life after doubling {k}");
        // CR 611.3a: the static abilities are live, so Serra Avatar follows
        // the new life total, plus Light from Within's +3.
        assert_eq!(
            power_and_toughness(&runner, avatar),
            (Some(life + CHROMA_BONUS), Some(life + CHROMA_BONUS)),
            "Serra Avatar after doubling {k}"
        );
    }

    let outcome = runner.cast(*last).target_player(P0).resolve();
    // CR 701.10d: the 27th doubling asks for 2,684,354,560 life, which the
    // engine's life total saturates at `i32::MAX`.
    assert_eq!(runner.life(P0), i32::MAX);
    // CR 613.4c + CR 704.5f: layer 7a sets i32::MAX and layer 7c's +3
    // saturates there instead of wrapping to a negative toughness, so Serra
    // Avatar stays on the battlefield.
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Battlefield);
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(i32::MAX), Some(i32::MAX))
    );
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

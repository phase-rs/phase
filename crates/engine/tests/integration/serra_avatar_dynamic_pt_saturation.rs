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
//!
//! **The exact total.** The later tests cover a layer-7c total that passes the
//! `i32` limit and is brought back by another modifier of the same layer: the
//! engine keeps the real total, so the later modifier starts from it and not
//! from the limit. Verbatim Oracle text of the cards they add:
//!   Quag Sickness: "Enchant creature\nEnchanted creature gets -1/-1 for each
//!     Swamp you control."
//!   Mana Confluence: "{T}, Pay 1 life: Add one mana of any color."
//!   Glorious Anthem: "Creatures you control get +1/+1."
//!
//! Bearing rulings:
//!   Quag Sickness: "This ability counts the number of Swamps controlled by
//!     Quag Sickness's controller, not the enchanted creature's controller (in
//!     case they're different players)."
//!   Endling: "If Endling's last ability gives it -1/+1 enough times, it may
//!     have negative power. Use that negative value if its power is further
//!     modified. For example, if Endling's last ability gives it -1/+1 five
//!     times, it's -2/8. Giving it +1/-1 twice after that makes it 0/6, not
//!     2/6."
//!
//! Quag Sickness is built from its Oracle text because the committed fixture
//! does not hold it and `add_real_card` cannot put an Aura onto the
//! battlefield. Every other card comes from the fixture.

use engine::game::effects::attach::attach_to;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, ManaChoice, WaitingFor};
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

const QUAG_SICKNESS: &str =
    "Enchant creature\nEnchanted creature gets -1/-1 for each Swamp you control.";

/// Swamps P1 controls, so Quag Sickness gives Serra Avatar -5/-5.
const SWAMPS: usize = 5;
const QUAG_PENALTY: i32 = 5;

/// Mana Confluence activations on the route to 2,147,483,646 life: four before
/// the first Beacon (20 -> 16) and one before the last.
const CONFLUENCE_TAPS: usize = 5;

/// P0's life before the last Beacon on that route: 16 * 2^26 - 1.
const LIFE_BEFORE_LAST_BEACON: i32 = 1_073_741_823;

/// Twice `LIFE_BEFORE_LAST_BEACON`: one below `i32::MAX`.
const LIFE_AFTER_LAST_BEACON: i32 = 2_147_483_646;

fn white_mana(count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]))
        .collect()
}

/// CR 605.3b + CR 119.4: activate one Mana Confluence for white. The life is
/// paid as a cost, then the color is chosen.
fn tap_confluence_for_white(runner: &mut GameRunner, confluence: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: confluence,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Mana Confluence");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseManaColor { player, .. } if player == P0
        ),
        "Mana Confluence must ask P0 for a color, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::White),
            count: 1,
        })
        .expect("choose white");
}

fn assert_back_at_priority(runner: &GameRunner, waiting_for: &WaitingFor) {
    assert!(matches!(waiting_for, WaitingFor::Priority { .. }));
    assert!(runner.state().stack.is_empty());
}

/// The maintainer's board. Light from Within's +3 takes Serra Avatar past
/// `i32::MAX`; Quag Sickness, attached later, takes 5 back off the real total.
///
/// Five Mana Confluences stand in for one Confluence used on five turns, as
/// the 27 Beacons stand in for one (CR 100.2a).
#[test]
fn quag_sickness_after_light_from_within_keeps_the_exact_layer_7c_total() {
    let db = shared_card_db().expect("committed integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db);
    let light = scenario.add_real_card(P0, "Light from Within", Zone::Battlefield, db);
    let confluences: Vec<_> = (0..CONFLUENCE_TAPS)
        .map(|_| scenario.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db))
        .collect();
    for _ in 0..SWAMPS {
        scenario.add_real_card(P1, "Swamp", Zone::Battlefield, db);
    }
    let quag = scenario
        .add_enchantment_from_oracle(P1, "Quag Sickness", QUAG_SICKNESS)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["enchant"], QUAG_SICKNESS)
        .id();
    let beacons: Vec<_> = (0..BEACON_CASTS)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db))
        .collect();
    // The five Confluence activations add the rest of the mana.
    scenario.with_mana_pool(P0, white_mana(BEACON_CASTS * BEACON_MANA - CONFLUENCE_TAPS));
    let mut runner = scenario.build();

    // CR 701.3c + CR 613.7e: becoming attached gives Quag Sickness a new
    // timestamp, later than Light from Within's.
    attach_to(runner.state_mut(), quag, avatar);
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&light].timestamp < runner.state().objects[&quag].timestamp,
        "Light from Within must apply before Quag Sickness (CR 613.7)"
    );
    // CR 613.4a + CR 613.4c: 20 from the CDA, +3 from Light from Within, -5
    // from Quag Sickness for P1's five Swamps.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (
            Some(20 + CHROMA_BONUS - QUAG_PENALTY),
            Some(20 + CHROMA_BONUS - QUAG_PENALTY)
        )
    );

    let (last_confluence, first_confluences) =
        confluences.split_last().expect("at least one Confluence");
    for (paid, &confluence) in (1_i32..).zip(first_confluences) {
        tap_confluence_for_white(&mut runner, confluence);
        assert_eq!(runner.life(P0), 20 - paid, "life after payment {paid}");
    }

    let (last, doublings) = beacons.split_last().expect("at least one Beacon");
    for (k, &beacon) in (1_u32..).zip(doublings) {
        runner.cast(beacon).target_player(P0).resolve();
        // CR 701.10d: each Beacon doubles P0's life total.
        let life = 16_i32 << k;
        assert_eq!(runner.life(P0), life, "life after doubling {k}");
        assert_eq!(
            power_and_toughness(&runner, avatar),
            (
                Some(life + CHROMA_BONUS - QUAG_PENALTY),
                Some(life + CHROMA_BONUS - QUAG_PENALTY)
            ),
            "Serra Avatar after doubling {k}"
        );
    }

    tap_confluence_for_white(&mut runner, *last_confluence);
    assert_eq!(runner.life(P0), LIFE_BEFORE_LAST_BEACON);

    let outcome = runner.cast(*last).target_player(P0).resolve();
    // The life total fits `i32`, so nothing here is life saturation.
    assert_eq!(runner.life(P0), LIFE_AFTER_LAST_BEACON);
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Battlefield);
    // CR 613.4c + CR 613.7: 2,147,483,646 + 3 is 2,147,483,649, past the
    // limit; Quag Sickness then subtracts 5 from that, not from `i32::MAX`.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(2_147_483_644), Some(2_147_483_644))
    );
    assert_back_at_priority(&runner, outcome.final_waiting_for());
}

/// Counters share the total too (CR 613.4c applies "effects and counters").
/// Two Glorious Anthems take Serra Avatar one past `i32::MAX`; its two -1/-1
/// counters take 2 back off. P0 starts at the life that
/// `quag_sickness_after_light_from_within_keeps_the_exact_layer_7c_total`
/// reaches through game actions before its last Beacon, and two -1/-1 counters
/// on a creature are an ordinary board.
#[test]
fn minus_counters_cancel_two_glorious_anthems_past_the_i32_limit() {
    let db = shared_card_db().expect("committed integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, LIFE_BEFORE_LAST_BEACON);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
    }
    let beacon = scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db);
    scenario.with_mana_pool(P0, white_mana(BEACON_MANA));
    let mut runner = scenario.build();

    runner
        .state_mut()
        .objects
        .get_mut(&avatar)
        .expect("Serra Avatar")
        .counters
        .insert(CounterType::Minus1Minus1, 2);
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    // CR 613.4c + CR 122.1a: +1 and +1 from the Anthems, -2 from the counters.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(LIFE_BEFORE_LAST_BEACON), Some(LIFE_BEFORE_LAST_BEACON))
    );

    let outcome = runner.cast(beacon).target_player(P0).resolve();
    assert_eq!(runner.life(P0), LIFE_AFTER_LAST_BEACON);
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Battlefield);
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(LIFE_AFTER_LAST_BEACON), Some(LIFE_AFTER_LAST_BEACON))
    );
    assert_back_at_priority(&runner, outcome.final_waiting_for());
}

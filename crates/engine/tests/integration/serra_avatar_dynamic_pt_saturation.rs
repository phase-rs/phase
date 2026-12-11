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
//! Every card comes from the committed fixture.

use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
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

/// CR 117.3d: P1, the active player, holds priority with an empty stack and
/// passes; P0 receives priority and acts at instant speed (CR 117.1a,
/// CR 605.3a). P0 has not passed since, so the players have not all passed
/// in succession and the step does not end (CR 117.4).
fn p1_passes_priority_to_p0(runner: &mut GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must receive priority, got {:?}",
        runner.state().waiting_for
    );
}

/// The maintainer's board. Light from Within's +3 takes Serra Avatar past
/// `i32::MAX`; Quag Sickness, cast later, takes 5 back off the real total.
///
/// Five Mana Confluences stand in for one Confluence used on five turns, as
/// the 27 Beacons stand in for one (CR 100.2a). Everything happens in P1's
/// precombat main phase: P1 casts Quag Sickness there (CR 117.1a), and P0
/// activates Mana Confluence and casts each Beacon after P1 passes priority
/// to it (CR 117.3d).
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
    let quag = scenario.add_real_card(P1, "Quag Sickness", Zone::Hand, db);
    let beacons: Vec<_> = (0..BEACON_CASTS)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db))
        .collect();
    // The five Confluence activations add the rest of the mana.
    scenario.with_mana_pool(P0, white_mana(BEACON_CASTS * BEACON_MANA - CONFLUENCE_TAPS));
    let mut runner = scenario.build();

    // Setup, not under test: `GameScenario::at_phase` gives this main phase to
    // P0. It is P1's turn here (CR 102.1), so P1 can cast its Aura
    // (CR 117.1a). P1's cast below is the reach guard.
    {
        let state = runner.state_mut();
        state.active_player = P1;
        state.priority_player = P1;
        state.waiting_for = WaitingFor::Priority { player: P1 };
    }
    // Scenario setup places the permanents without running the layer system;
    // settle it once so the guard below reads the layered board.
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    // CR 613.4a + CR 613.4c: 20 from the CDA, +3 from Light from Within.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(20 + CHROMA_BONUS), Some(20 + CHROMA_BONUS))
    );

    // CR 303.4a + CR 608.3c: P1 casts Quag Sickness targeting Serra Avatar,
    // paying {2}{B} with its Swamps, and it enters attached to it.
    let cast = runner.cast(quag).target_object(avatar).resolve();
    assert_back_at_priority(&runner, cast.final_waiting_for());
    assert_eq!(runner.state().objects[&quag].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&quag].attached_to,
        Some(avatar.into())
    );
    // CR 613.7d: Quag Sickness entered after Light from Within, so its effect
    // has the later timestamp.
    assert!(
        runner.state().objects[&light].timestamp < runner.state().objects[&quag].timestamp,
        "Light from Within must apply before Quag Sickness (CR 613.7)"
    );
    // CR 613.4c: -5 from Quag Sickness for P1's five Swamps.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (
            Some(20 + CHROMA_BONUS - QUAG_PENALTY),
            Some(20 + CHROMA_BONUS - QUAG_PENALTY)
        )
    );

    let (last_confluence, first_confluences) =
        confluences.split_last().expect("at least one Confluence");
    p1_passes_priority_to_p0(&mut runner);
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
        // CR 117.3b: P1, the active player, receives priority after the
        // Beacon resolves.
        p1_passes_priority_to_p0(&mut runner);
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

/// Vorel of the Hull Clade doublings before the last Beacon: Serrated Arrows'
/// one -1/-1 counter becomes 2^30.
const DOUBLINGS_BEFORE_LAST_BEACON: u32 = 30;

fn minus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters
        .get(&CounterType::Minus1Minus1)
        .copied()
        .unwrap_or(0)
}

/// CR 701.10e: one real Vorel of the Hull Clade activation on `target`.
///
/// Scaffolding (not under test): Vorel is untapped and {G}{U} is added to
/// P0's pool first, standing in for its controller's untap steps (CR 502.3)
/// and two lands. The activation itself goes through the production path.
fn double_counters_with_vorel(
    runner: &mut GameRunner,
    vorel: ObjectId,
    target: ObjectId,
) -> Outcome {
    {
        let state = runner.state_mut();
        state.objects.get_mut(&vorel).expect("Vorel").tapped = false;
        for mana in [ManaType::Green, ManaType::Blue] {
            state
                .add_mana_to_pool(P0, ManaUnit::new(mana, ObjectId(0), false, vec![]))
                .expect("add {G}{U} to P0's pool");
        }
    }
    let outcome = runner.activate(vorel, 0).target_object(target).resolve();
    assert!(
        runner.state().objects[&vorel].tapped,
        "Vorel paid its {{T}} cost"
    );
    outcome
}

/// Counters past the `i32` limit cancel the whole layer-7c total too
/// (CR 613.4c, CR 122.1a). Verbatim Oracle text of the cards this test adds:
///   Serrated Arrows: "This artifact enters with three arrowhead counters on
///     it.\nAt the beginning of your upkeep, if there are no arrowhead counters
///     on this artifact, sacrifice it.\n{T}, Remove an arrowhead counter from
///     this artifact: Put a -1/-1 counter on target creature."
///   Vorel of the Hull Clade: "{G}{U}, {T}: Double the number of each kind of
///     counter on target artifact, creature, or land."
///
/// Bearing ruling, Vorel of the Hull Clade: "The effect of Vorel's ability
/// will essentially double the counters on the target artifact, creature, or
/// land. For example, if a creature has three +1/+1 counters and a divinity
/// counter on it before the ability resolves, it will have six +1/+1 counters
/// and two divinity counters on it after the ability resolves."
///
/// P0 reaches 1,073,741,823 life through game actions, on the Quag Sickness
/// test's route: it pays 1 life with Mana Confluence four times, casts Beacon
/// of Immortality on itself 26 times, and pays 1 life once more. Serrated
/// Arrows then puts one -1/-1 counter on Serra Avatar and Vorel doubles it 30
/// times: 1,073,741,823 + 2 - 2^30 is 1. The last Beacon makes P0's life
/// 2,147,483,646, and the 31st doubling makes the counters 2^31:
/// 2,147,483,646 + 2 - 2,147,483,648 is 0.
#[test]
fn doubled_minus_counters_past_the_i32_limit_leave_serra_avatar_at_zero_toughness() {
    let db = shared_card_db().expect("committed integration fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P0, 20);
    let avatar = scenario.add_real_card(P0, "Serra Avatar", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
    }
    let arrows = scenario.add_real_card(P0, "Serrated Arrows", Zone::Battlefield, db);
    let vorel = scenario.add_real_card(P0, "Vorel of the Hull Clade", Zone::Battlefield, db);
    let confluences: Vec<_> = (0..CONFLUENCE_TAPS)
        .map(|_| scenario.add_real_card(P0, "Mana Confluence", Zone::Battlefield, db))
        .collect();
    let beacons: Vec<_> = (0..BEACON_CASTS)
        .map(|_| scenario.add_real_card(P0, "Beacon of Immortality", Zone::Hand, db))
        .collect();
    // The five Confluence activations add the rest of the mana.
    scenario.with_mana_pool(P0, white_mana(BEACON_CASTS * BEACON_MANA - CONFLUENCE_TAPS));
    let mut runner = scenario.build();

    // Scenario setup places the permanents without running the layer system;
    // settle it once so the guard below reads the layered board.
    mark_layers_full(runner.state_mut());
    flush_layers(runner.state_mut());
    // CR 613.4a + CR 613.4c: 20 from the CDA; each Anthem adds +1.
    assert_eq!(power_and_toughness(&runner, avatar), (Some(22), Some(22)));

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
            (Some(life + 2), Some(life + 2)),
            "Serra Avatar after doubling {k}"
        );
    }

    tap_confluence_for_white(&mut runner, *last_confluence);
    assert_eq!(runner.life(P0), LIFE_BEFORE_LAST_BEACON);

    // CR 602.2: Serrated Arrows puts the first -1/-1 counter on Serra Avatar.
    let arrow = runner.activate(arrows, 0).target_object(avatar).resolve();
    assert_back_at_priority(&runner, arrow.final_waiting_for());
    assert!(
        runner.state().objects[&arrows].tapped,
        "Serrated Arrows paid its {{T}} cost"
    );
    assert_eq!(minus_counters(&runner, avatar), 1);
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (
            Some(LIFE_BEFORE_LAST_BEACON + 1),
            Some(LIFE_BEFORE_LAST_BEACON + 1)
        )
    );

    for k in 1..=DOUBLINGS_BEFORE_LAST_BEACON {
        let outcome = double_counters_with_vorel(&mut runner, vorel, avatar);
        assert_back_at_priority(&runner, outcome.final_waiting_for());
        // CR 701.10e: each activation doubles the -1/-1 counters.
        assert_eq!(
            minus_counters(&runner, avatar),
            1_u32 << k,
            "after doubling {k}"
        );
        // CR 613.4c + CR 122.1a: +2 from the Anthems, -2^k from the counters.
        let shown = LIFE_BEFORE_LAST_BEACON + 2 - (1_i32 << k);
        assert_eq!(
            power_and_toughness(&runner, avatar),
            (Some(shown), Some(shown)),
            "Serra Avatar after doubling {k}"
        );
    }
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Battlefield);

    let outcome = runner.cast(*last).target_player(P0).resolve();
    assert_back_at_priority(&runner, outcome.final_waiting_for());
    // CR 701.10d: 1,073,741,823 doubled; it fits `i32`.
    assert_eq!(runner.life(P0), LIFE_AFTER_LAST_BEACON);
    // CR 613.4c: 2,147,483,646 + 2 is past `i32::MAX`; minus 2^30 counters
    // it is 1,073,741,824.
    assert_eq!(
        power_and_toughness(&runner, avatar),
        (Some(1_073_741_824), Some(1_073_741_824))
    );

    // The 31st doubling: 2^31 -1/-1 counters.
    let outcome = double_counters_with_vorel(&mut runner, vorel, avatar);
    // CR 613.4c + CR 122.1a + CR 704.5f: 2,147,483,648 - 2,147,483,648 is 0,
    // so Serra Avatar is put into its owner's graveyard.
    assert_ne!(
        runner.state().objects[&avatar].zone,
        Zone::Battlefield,
        "Serra Avatar must leave the battlefield; it shows {:?}",
        power_and_toughness(&runner, avatar)
    );
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: Zone::Graveyard,
                record,
            } if *object_id == avatar && (record.power, record.toughness) == (Some(0), Some(0))
        )),
        "Serra Avatar must die as a 0/0"
    );
    // CR 603.2 + CR 603.3: its own trigger then shuffles it into its owner's
    // library.
    assert_eq!(runner.state().objects[&avatar].zone, Zone::Library);
    assert_back_at_priority(&runner, outcome.final_waiting_for());
}

//! Kefka, Court Mage forced one-card-hand tracked-set draw regression.
//!
//! Oracle (verbatim MTGJSON 5.3.0+20261217): "Whenever Kefka enters or attacks,
//! each player discards a card. Then you draw a card for each card type among
//! cards discarded this way.\n{8}: Each opponent sacrifices a permanent of
//! their choice. Transform Kefka. Activate only as a sorcery."
//!
//! CR 101.4 + CR 608.2c + CR 701.9a + CR 701.9b: a mandatory scoped discard
//! with a global tracked-set tail (`Draw` target Controller, `player_scope:
//! None`) stays on the generic per-seat driver route and its clause-level
//! tracked-set publication (`publish_player_scope_clause_results` ->
//! `publish_tracked_set_for_resolution`) under the narrowed player-scope
//! discard collector gate. The two forced one-card-hand discards move a land
//! and a creature card to the graveyards (reach guard), so P0 draws two cards
//! for the two distinct card types. A dropped-gate collector route skips that
//! clause publication and draws zero or one card.

use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const KEFKA_ORACLE: &str = "Whenever Kefka enters or attacks, each player discards a card. Then you draw a card for each card type among cards discarded this way.\n{8}: Each opponent sacrifices a permanent of their choice. Transform Kefka. Activate only as a sorcery.";

/// CR 608.2c + CR 101.4 + CR 701.9a: forced one-card hands discard a land and a
/// creature card, and the global tracked-set tail draws two cards for the two
/// distinct card types.
#[test]
fn kefka_court_mage_forced_one_card_hand_draws_for_distinct_discarded_card_types() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for i in 0..6 {
        scenario.add_card_to_library_top(P0, &format!("P0 Library {i}"));
    }
    let kefka = scenario
        .add_creature_to_hand_from_oracle(P0, "Kefka, Court Mage", 4, 5, KEFKA_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Blue,
                ManaCostShard::Black,
                ManaCostShard::Red,
            ],
            generic: 2,
        })
        .id();
    let forest = scenario.add_land_to_hand(P0, "Forest").id();
    let bears = scenario
        .add_creature_to_hand(P1, "Grizzly Bears", 2, 2)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]),
        ],
    );
    let mut runner = scenario.build();
    let p0_library_before = runner.state().players[P0.0 as usize].library.len();
    assert_eq!(
        p0_library_before, 6,
        "reach guard: P0's six-card library was staged"
    );

    let outcome = runner.cast(kefka).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Kefka's cast and ETB trigger must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
    assert!(
        outcome.state().stack.is_empty(),
        "resolution must leave an empty stack, got {:?}",
        outcome.state().stack
    );
    let kefka_object = &outcome.state().objects[&kefka];
    assert_eq!(
        kefka_object.zone,
        Zone::Battlefield,
        "Kefka must resolve onto the battlefield"
    );
    assert_eq!(kefka_object.controller, P0, "P0 controls Kefka");
    assert_eq!(
        outcome.state().objects[&forest].zone,
        Zone::Graveyard,
        "reach guard: P0's forced one-card discard moved the land to the graveyard"
    );
    assert_eq!(
        outcome.state().objects[&bears].zone,
        Zone::Graveyard,
        "reach guard: P1's forced one-card discard moved the creature to the graveyard"
    );
    assert_eq!(
        outcome.state().players[P0.0 as usize].hand.len(),
        2,
        "P0 draws two cards for the distinct discarded card types (Land + Creature)"
    );
    assert_eq!(
        outcome.state().players[P0.0 as usize].library.len(),
        p0_library_before - 2,
        "reach guard: P0 drew exactly two cards from the library"
    );
    assert_eq!(
        outcome.state().players[P1.0 as usize].hand.len(),
        0,
        "P1's only hand card was discarded"
    );
}

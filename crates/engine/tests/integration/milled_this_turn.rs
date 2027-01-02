//! "That was milled this turn" (CR 701.17a): The Master, Transcendent and Tato
//! Farmer as a target restriction, Raul, Trouble Shooter as a cast permission.
//!
//! Official ruling (2024-03-08, all three cards): a card put into a graveyard from
//! a library without the word "mill" doesn't count.

use engine::game::casting::spell_objects_available_to_cast;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::targeting::find_legal_targets;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerCounterKind;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const THE_MASTER: &str = "When The Master enters, target player gets two rad counters.\n{T}: Put target creature card in a graveyard that was milled this turn onto the battlefield under your control. It's a green Mutant with base power and toughness 3/3. (It loses its other colors and creature types.)";
const TATO_FARMER: &str = "Landfall — Whenever a land you control enters, you may get two rad counters.\n{T}: Put target land card in a graveyard that was milled this turn onto the battlefield tapped under your control.";

/// A scenario in P0's precombat main with `library` as the top of P0's library, `hand` in
/// P0's hand and four lands to pay with.
fn board(library: &[&str], hand: &[&str]) -> (GameScenario, Vec<ObjectId>, Vec<ObjectId>) {
    let db = shared_card_db().expect("the card fixture");
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let library = library
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Library, db))
        .collect();
    let hand = hand
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    for color in [
        ManaColor::Blue,
        ManaColor::Blue,
        ManaColor::Black,
        ManaColor::White,
    ] {
        s.add_basic_land(P0, color);
    }
    (s, library, hand)
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

/// The cards `source`'s {T} ability may target now.
fn legal(r: &GameRunner, source: ObjectId) -> Vec<ObjectId> {
    let state = r.state();
    let filter = state.objects[&source].abilities[0]
        .effect
        .target_filter()
        .expect("the ability targets");
    find_legal_targets(state, filter, P0, source)
        .into_iter()
        .map(|target| match target {
            TargetRef::Object(id) => id,
            other => panic!("unexpected target {other:?}"),
        })
        .collect()
}

fn assert_activation_refused(r: &mut GameRunner, source: ObjectId) {
    let refused = r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(refused.is_err(), "{refused:?}");
    assert!(!r.state().objects[&source].tapped);
}

/// Casts Consider and puts the card it looks at into the graveyard.
fn surveil_into_graveyard(r: &mut GameRunner, consider: ObjectId, card: ObjectId) {
    drop(r.cast(consider).commit());
    for _ in 0..10 {
        if matches!(r.state().waiting_for, WaitingFor::SurveilChoice { .. }) {
            break;
        }
        r.act(GameAction::PassPriority).expect("priority passes");
    }
    r.act(GameAction::SelectCards { cards: vec![] })
        .expect("surveil puts the card into the graveyard");
    r.advance_until_stack_empty();
    assert_eq!(zone(r, card), Zone::Graveyard);
}

/// Passes priority (declaring no attackers or blockers) until `player`'s next precombat main.
fn pass_to_main_of(r: &mut GameRunner, player: engine::types::player::PlayerId) {
    let start = r.state().turn_number;
    for _ in 0..600 {
        let st = r.state();
        if st.turn_number > start
            && st.active_player == player
            && st.phase == Phase::PreCombatMain
            && st.stack.is_empty()
        {
            return;
        }
        let action = match st.waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt {other:?}"),
        };
        r.act(action).expect("the turn cycle advances");
    }
    panic!("did not reach the main phase");
}

#[test]
fn the_master_revives_a_milled_creature_and_not_one_already_there() {
    let (mut s, library, hand) = board(&["Grizzly Bears", "Shock", "Forest"], &["Dream Twist"]);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let old = s.add_creature_to_graveyard(P0, "Old Bear", 2, 2).id();
    let mut r = s.build();
    // "It's a green Mutant" removes the other creature types, which the game reads from this list.
    r.state_mut().all_creature_types = shared_card_db()
        .expect("the card fixture")
        .creature_type_vocabulary()
        .to_vec();
    assert_activation_refused(&mut r, master);

    r.cast(hand[0]).target_player(P0).resolve();
    assert_eq!(zone(&r, library[0]), Zone::Graveyard);
    assert_eq!(legal(&r, master), [library[0]]);

    r.activate(master, 0).target_object(library[0]).resolve();
    let bears = &r.state().objects[&library[0]];
    assert_eq!(bears.zone, Zone::Battlefield);
    assert_eq!(bears.controller, P0);
    assert_eq!(
        (
            bears.power(Reader::Outside),
            bears.toughness(Reader::Outside),
        ),
        (Some(3), Some(3))
    );
    assert_eq!(bears.color, [ManaColor::Green]);
    assert_eq!(bears.card_types.subtypes, ["Mutant"]);
    assert_eq!(zone(&r, old), Zone::Graveyard);
}

/// The ability reads any graveyard, so an opponent's milled creature is legal too.
#[test]
fn the_master_revives_a_creature_an_opponent_milled() {
    let (mut s, _, hand) = board(&[], &["Dream Twist"]);
    let db = shared_card_db().expect("the card fixture");
    let theirs = s.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
    s.add_real_card(P1, "Forest", Zone::Library, db);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    r.cast(hand[0]).target_player(P1).resolve();

    r.activate(master, 0).target_object(theirs).resolve();
    let bears = &r.state().objects[&theirs];
    assert_eq!((bears.zone, bears.controller), (Zone::Battlefield, P0));
}

/// Ruling: put into the graveyard from the library without the word "mill".
#[test]
fn a_surveilled_card_was_not_milled() {
    let (mut s, library, hand) = board(&["Grizzly Bears", "Shock"], &["Consider"]);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    surveil_into_graveyard(&mut r, hand[0], library[0]);

    assert_eq!(legal(&r, master), []);
    assert_activation_refused(&mut r, master);
}

#[test]
fn a_card_milled_last_turn_no_longer_counts() {
    let (mut s, library, hand) = board(
        &["Grizzly Bears", "Forest", "Forest", "Forest", "Forest"],
        &["Dream Twist"],
    );
    s.with_library_top(P1, &["Card A", "Card B"]);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    r.cast(hand[0]).target_player(P0).resolve();
    assert_eq!(legal(&r, master), [library[0]]);

    pass_to_main_of(&mut r, P1);
    assert_eq!(zone(&r, library[0]), Zone::Graveyard);
    assert_eq!(legal(&r, master), []);
}

/// CR 400.7: a milled card that left the graveyard and came back is a new object.
#[test]
fn a_milled_card_that_left_and_came_back_no_longer_counts() {
    let (mut s, library, hand) = board(
        &["Ornithopter", "Shock", "Shock"],
        &["Dream Twist", "Raise Dead"],
    );
    let db = shared_card_db().expect("the card fixture");
    let altar = s.add_real_card(P0, "Ashnod's Altar", Zone::Battlefield, db);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    let thopter = library[0];
    r.cast(hand[0]).target_player(P0).resolve();
    assert_eq!(legal(&r, master), [thopter]);

    r.cast(hand[1]).target_object(thopter).resolve();
    r.cast(thopter).resolve();
    assert_eq!(zone(&r, thopter), Zone::Battlefield);
    r.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("Ashnod's Altar activates");
    r.act(GameAction::SelectCards {
        cards: vec![thopter],
    })
    .expect("Ornithopter is sacrificed");
    assert_eq!(zone(&r, thopter), Zone::Graveyard);
    assert_eq!(legal(&r, master), []);
}

/// CR 400.7: The Master's effect ends when the creature leaves the battlefield.
#[test]
fn a_revived_creature_that_is_blinked_is_itself_again() {
    let (mut s, library, hand) = board(
        &["Grizzly Bears", "Shock", "Shock"],
        &["Dream Twist", "Cloudshift"],
    );
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    r.cast(hand[0]).target_player(P0).resolve();
    r.activate(master, 0).target_object(library[0]).resolve();
    r.cast(hand[1]).target_object(library[0]).resolve();

    let bears = &r.state().objects[&library[0]];
    assert_eq!(bears.zone, Zone::Battlefield);
    assert_eq!(
        (
            bears.power(Reader::Outside),
            bears.toughness(Reader::Outside),
        ),
        (Some(2), Some(2))
    );
    assert_eq!(bears.card_types.subtypes, ["Bear"]);
}

/// Rad counters say "mills", so what they put into the graveyard counts.
#[test]
fn cards_milled_by_rad_counters_count() {
    let (mut s, library, _) = board(&["Grizzly Bears", "Forest", "Shock"], &[]);
    // Past the draw, so the trigger mills the top two cards above.
    s.at_phase(Phase::Draw);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let farmer = s
        .add_creature_from_oracle(P0, "Tato Farmer", 1, 4, TATO_FARMER)
        .id();
    let mut r = s.build();
    r.state_mut().players[0].add_player_counters(&PlayerCounterKind::Rad, 2);
    for _ in 0..40 {
        if r.state().phase == Phase::PreCombatMain && r.state().stack.is_empty() {
            break;
        }
        r.act(GameAction::PassPriority).expect("priority passes");
    }
    assert_eq!(zone(&r, library[0]), Zone::Graveyard);
    assert_eq!(zone(&r, library[1]), Zone::Graveyard);
    assert_eq!(legal(&r, master), [library[0]]);
    assert_eq!(legal(&r, farmer), [library[1]]);
}

/// CR 701.17a + CR 701.17b: a mill paid as a cost is a mill (Millikin: "{T}, Mill a card: Add {C}.").
#[test]
fn cards_milled_to_pay_a_cost_count() {
    let (mut s, library, _) = board(&["Grizzly Bears", "Shock"], &[]);
    let db = shared_card_db().expect("the card fixture");
    let millikin = s.add_real_card(P0, "Millikin", Zone::Battlefield, db);
    let master = s
        .add_creature_from_oracle(P0, "The Master, Transcendent", 2, 4, THE_MASTER)
        .id();
    let mut r = s.build();
    r.activate(millikin, 0).resolve();
    assert_eq!(zone(&r, library[0]), Zone::Graveyard);
    assert_eq!(legal(&r, master), [library[0]]);
}

#[test]
fn tato_farmer_returns_only_a_milled_land_tapped() {
    let (mut s, library, hand) = board(&["Forest", "Grizzly Bears", "Shock"], &["Dream Twist"]);
    let farmer = s
        .add_creature_from_oracle(P0, "Tato Farmer", 1, 4, TATO_FARMER)
        .id();
    s.add_land_to_graveyard(P0, "Old Land");
    let mut r = s.build();
    assert_activation_refused(&mut r, farmer);

    r.cast(hand[0]).target_player(P0).resolve();
    assert_eq!(legal(&r, farmer), [library[0]]);
    r.activate(farmer, 0).target_object(library[0]).resolve();
    let forest = &r.state().objects[&library[0]];
    assert_eq!((forest.zone, forest.controller), (Zone::Battlefield, P0));
    assert!(forest.tapped);
}

/// The cards of `cards` P0 may cast from their graveyard now.
fn castable(r: &GameRunner, cards: &[ObjectId]) -> Vec<ObjectId> {
    let available = spell_objects_available_to_cast(r.state(), P0);
    cards
        .iter()
        .copied()
        .filter(|id| available.contains(id))
        .collect()
}

#[test]
fn raul_casts_one_milled_card_each_of_your_turns() {
    let (mut s, library, hand) = board(
        &["Ornithopter", "Memnite", "Forest"],
        &["Dream Twist", "Cloudshift"],
    );
    let db = shared_card_db().expect("the card fixture");
    let raul = s.add_real_card(P0, "Raul, Trouble Shooter", Zone::Battlefield, db);
    let old = s.add_real_card(P0, "Shock", Zone::Graveyard, db);
    let mut r = s.build();
    let (thopter, memnite) = (library[0], library[1]);
    assert_eq!(castable(&r, &[old]), []);

    r.cast(hand[0]).target_player(P0).resolve();
    // Only what was milled; a land isn't cast.
    assert_eq!(
        castable(&r, &[old, library[2], thopter, memnite]),
        [thopter, memnite]
    );

    r.cast(thopter).resolve();
    assert_eq!(zone(&r, thopter), Zone::Battlefield);
    assert_eq!(castable(&r, &[memnite]), [], "once each turn");

    // Ruling: a new Raul, Trouble Shooter allows another cast.
    r.cast(hand[1]).target_object(raul).resolve();
    assert_eq!(castable(&r, &[memnite]), [memnite]);
    r.cast(memnite).resolve();
    assert_eq!(zone(&r, memnite), Zone::Battlefield);
}

/// Raul's own ability mills a card from each library; only the one in your graveyard is yours
/// to cast, and only on your turn.
#[test]
fn raul_reads_your_graveyard_on_your_turn() {
    let (mut s, library, _) = board(&["Ornithopter", "Forest", "Forest"], &[]);
    let db = shared_card_db().expect("the card fixture");
    let theirs = s.add_real_card(P1, "Memnite", Zone::Library, db);
    let more: Vec<_> = ["Forest", "Forest", "Forest"]
        .iter()
        .map(|name| s.add_real_card(P1, name, Zone::Library, db))
        .collect();
    let raul = s.add_real_card(P0, "Raul, Trouble Shooter", Zone::Battlefield, db);
    let mut r = s.build();
    r.activate(raul, 0).resolve();
    assert_eq!(zone(&r, library[0]), Zone::Graveyard);
    assert_eq!(zone(&r, theirs), Zone::Graveyard);
    assert_eq!(castable(&r, &[library[0], theirs]), [library[0]]);

    pass_to_main_of(&mut r, P1);
    assert_ne!(zone(&r, more[0]), Zone::Library, "P1 drew for the turn");
    assert_eq!(castable(&r, &[library[0]]), []);
}

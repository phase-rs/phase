//! Runtime witnesses for the `confirmed-misparses.toml` rows released in batch 4, and for The
//! Theorist, Jace Beleren, released later in the same class: the per-opponent target-slot class,
//! "for each opponent, <verb> up to one target <object> that player controls".
//! Every released card is the printed card (printed cost, type line, P/T and verbatim Oracle text,
//! loaded from the card database through `add_real_card`) and is driven through the public
//! cast / activate / pass-priority / choose-target actions of `GameRunner` on a three-player table,
//! so that the "for each opponent" fan-out has two opponents to serve and a caster whose own
//! permanents must never be offered. One copy test uses a two-player table and one a four-player
//! free-for-all. The Two-Headed Giant tests use a four-player table, where the caster also has a
//! teammate, who is no opponent (CR 102.3). Only textless fillers (vanilla creatures, one with a
//! Knight subtype, textless artifacts and enchantments) and plain lands are synthetic; every
//! support card that carries an ability is a printed card, and so are the Grizzly Bears of the
//! copy and new-target tests.
//!
//! Each shape asserts the announced slot structure first (CR 601.2c, CR 603.3d: one player slot and
//! one object slot per opponent, the object slot offering exactly that opponent's eligible
//! permanents and nothing of the caster's or of the other opponent), then the resolved effect for
//! each opponent (CR 608.2c), then the printed duration or the rider that follows the fan-out.
use engine::ai_support::legal_actions;
use engine::game::ability_utils::declared_targets_in_chain;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, RetargetScope, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// Pool mana for every printed cost used below (CR 106.4), so that a cast pays exactly its printed
/// cost and never taps a land the test needs untapped.
fn pool() -> Vec<ManaUnit> {
    let mut kinds = Vec::new();
    for kind in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        kinds.extend([kind; 6]);
    }
    kinds.extend([ManaType::Colorless; 4]);
    kinds
        .into_iter()
        .enumerate()
        .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
        .collect()
}

/// Three players (P0 caster, P1 and P2 opponents), set up by `table_of`.
fn table<T>(setup: impl FnOnce(&mut GameScenario) -> T) -> (GameRunner, T) {
    table_of(GameScenario::new_n_player(3, 42), &[P0, P1, P2], setup)
}

/// Two teams of two (CR 810.1), set up by `table_of`: P0 (the caster) and its teammate P1 against
/// the opponents P2 and P3.
fn two_headed_giant_table<T>(setup: impl FnOnce(&mut GameScenario) -> T) -> (GameRunner, T) {
    table_of(
        GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42),
        &[P0, P1, P2, P3],
        setup,
    )
}

/// `players` seated at `scenario`, P0 in its precombat main phase with `pool()`; `setup` adds the
/// released card and the permanents around it and returns the ids it created.
fn table_of<T>(
    mut scenario: GameScenario,
    players: &[PlayerId],
    setup: impl FnOnce(&mut GameScenario) -> T,
) -> (GameRunner, T) {
    scenario.at_phase(Phase::PreCombatMain);
    for player in players {
        scenario.with_library_top(
            *player,
            &[
                "Draw 1", "Draw 2", "Draw 3", "Draw 4", "Draw 5", "Draw 6", "Draw 7", "Draw 8",
            ],
        );
    }
    scenario.with_mana_pool(P0, pool());
    let made = setup(&mut scenario);
    (scenario.build(), made)
}

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// One announced target slot as the engine showed it: whether it is optional and what it offered.
type Slot = (bool, Vec<TargetRef>);

/// Answer the target prompt the engine is showing, choosing from each object slot the first of
/// `picks` it offers (and nothing when none is offered, which an "up to one" slot allows). Records
/// the slot structure of the first prompt in `offered`.
fn answer_prompt(
    r: &mut GameRunner,
    picks: &[ObjectId],
    offered: &mut Option<Vec<Slot>>,
    target_slots: Vec<engine::types::game_state::TargetSelectionSlot>,
    current_legal_targets: Vec<TargetRef>,
) {
    offered.get_or_insert_with(|| {
        target_slots
            .iter()
            .map(|s| (s.optional, s.legal_targets.clone()))
            .collect::<Vec<Slot>>()
    });
    let target = if current_legal_targets
        .iter()
        .all(|t| matches!(t, TargetRef::Player(_)))
    {
        current_legal_targets.first().cloned()
    } else {
        current_legal_targets
            .iter()
            .find(|t| matches!(t, TargetRef::Object(o) if picks.contains(o)))
            .cloned()
    };
    r.act(GameAction::ChooseTarget { target }).expect("choose");
}

/// Answer the target prompts of a spell cast or an ability activated just now until the engine next
/// gives a player priority (CR 601.2c, CR 602.2b: targets are announced as the spell is cast or the
/// ability is activated). Returns the slot structure of the first prompt, `None` when no targets
/// were announced.
fn announce(r: &mut GameRunner, picks: &[ObjectId]) -> Option<Vec<Slot>> {
    let mut offered = None;
    for _ in 0..40 {
        match r.state().waiting_for.clone() {
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => answer_prompt(
                r,
                picks,
                &mut offered,
                target_slots,
                selection.current_legal_targets,
            ),
            WaitingFor::Priority { .. } => return offered,
            o => panic!("announce: unexpected prompt {o:?}"),
        }
    }
    panic!("announce: never reached priority");
}

/// Pass priority until the stack is empty (every player passing in turn resolves the top object; a
/// team passes together, CR 805.5b), answering any target prompt a triggered ability puts up on the
/// way (CR 603.3d: a trigger's targets are chosen as it is put on the stack, after the event).
/// Returns the first target prompt's slot structure, if there was one.
fn settle(r: &mut GameRunner, picks: &[ObjectId]) -> Option<Vec<Slot>> {
    let mut offered = None;
    for _ in 0..80 {
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => return offered,
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => answer_prompt(
                r,
                picks,
                &mut offered,
                target_slots,
                selection.current_legal_targets,
            ),
            o => panic!("settle: unexpected prompt {o:?}"),
        }
    }
    panic!("settle: the stack never emptied");
}

/// Cast `spell` from P0's hand at its printed cost, announce its targets from `picks` (at the cast
/// for a spell's own targets, as the trigger goes on the stack for a trigger's), and resolve
/// everything that is put on the stack. Returns the first target prompt's slot structure.
fn cast_and_resolve(r: &mut GameRunner, spell: ObjectId, picks: &[ObjectId]) -> Option<Vec<Slot>> {
    let at_cast = cast_and_announce(r, spell, picks);
    let later = settle(r, picks);
    at_cast.or(later)
}

fn cast_and_announce(r: &mut GameRunner, spell: ObjectId, picks: &[ObjectId]) -> Option<Vec<Slot>> {
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("cast");
    announce(r, picks)
}

/// Play on with every default answer (pass priority, no attackers, no blockers) until `done`.
fn drive_until(r: &mut GameRunner, label: &str, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..600 {
        if done(r) {
            return;
        }
        let action = match r.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            ref o => panic!("{label}: unexpected prompt {o:?}"),
        };
        r.act(action).expect(label);
    }
    panic!("{label}: never reached");
}

/// The next precombat main phase of `player`, at the point where that player first has priority.
fn to_next_main_of(r: &mut GameRunner, player: PlayerId) {
    let turn = r.state().turn_number;
    drive_until(r, "next main phase", |r| {
        let s = r.state();
        s.turn_number > turn
            && s.active_player == player
            && s.phase == Phase::PreCombatMain
            && matches!(s.waiting_for, WaitingFor::Priority { .. })
    });
}

/// Assert the announced structure of a per-player fan-out: one player slot and one object slot per
/// listed seat, and no other seat. For each `(seat, eligible)` the player slot is not optional and
/// holds exactly that seat, and the object slot is optional ("up to one") and offers exactly
/// `eligible`.
fn assert_offers(card: &str, offered: &[Slot], seats: &[(PlayerId, Vec<ObjectId>)]) {
    assert_eq!(
        offered.len(),
        seats.len() * 2,
        "{card}: one player slot and one object slot per listed seat, and no other seat"
    );
    for (i, (seat, eligible)) in seats.iter().enumerate() {
        let (header_optional, header) = &offered[2 * i];
        assert!(!header_optional, "{card}: the player slot is not optional");
        assert_eq!(
            header,
            &vec![TargetRef::Player(*seat)],
            "{card}: slot {} pins the seat",
            2 * i
        );
        let (optional, objects) = &offered[2 * i + 1];
        assert!(
            optional,
            "{card}: \"up to one\" slot {} is optional",
            2 * i + 1
        );
        let mut got: Vec<u64> = objects
            .iter()
            .map(|t| match t {
                TargetRef::Object(o) => o.0,
                TargetRef::Player(p) => panic!("{card}: an object slot offered player {p:?}"),
            })
            .collect();
        let mut want: Vec<u64> = eligible.iter().map(|o| o.0).collect();
        got.sort_unstable();
        want.sort_unstable();
        assert_eq!(
            got, want,
            "{card}: seat {seat:?}'s slot offers exactly that seat's eligible permanents"
        );
    }
}

fn controller(r: &GameRunner, id: ObjectId) -> PlayerId {
    r.state().objects[&id].controller
}

fn zone_of(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn power_toughness(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let o = &r.state().objects[&id];
    (
        o.power(Reader::Outside).unwrap_or(0),
        o.toughness(Reader::Outside).unwrap_or(0),
    )
}

/// The exact keyword (variant and payload), not merely its kind: `Annihilator(1)` is not
/// `Annihilator(2)` and protection from Assassins is not protection from red.
fn has(r: &GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    r.state().objects[&id].keywords.contains(keyword)
}

/// Every object on the battlefield with `name` (copies and tokens included), in id order.
fn on_battlefield(r: &GameRunner, name: &str) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = r
        .state()
        .objects
        .values()
        .filter(|o| o.name == name && o.zone == Zone::Battlefield)
        .map(|o| o.id)
        .collect();
    ids.sort_by_key(|o| o.0);
    ids
}

fn is_a_creature(r: &GameRunner, id: ObjectId) -> bool {
    r.state().objects[&id]
        .card_types
        .core_types
        .contains(&CoreType::Creature)
}

/// The shared board of the steal / exile / copy shapes: each opponent has two eligible creatures, an
/// artifact creature, a plain artifact and an enchantment; the caster has creatures of its own.
struct Seats {
    mine: ObjectId,
    p1_a: ObjectId,
    p1_b: ObjectId,
    p2_a: ObjectId,
    p2_b: ObjectId,
}

fn seats(s: &mut GameScenario) -> Seats {
    Seats {
        mine: s.add_creature(P0, "My Bear", 2, 2).id(),
        p1_a: s.add_creature(P1, "P1 Bear A", 2, 2).id(),
        p1_b: s.add_creature(P1, "P1 Bear B", 3, 3).id(),
        p2_a: s.add_creature(P2, "P2 Bear A", 4, 4).id(),
        p2_b: s.add_creature(P2, "P2 Bear B", 5, 5).id(),
    }
}

// ---- Shape 1: a one-shot spell, "For each opponent, gain control of up to one target artifact that
// player controls." (Bilbo's Burglaring). The control change has no duration (CR 611.2a). ----
#[test]
fn bilbos_burglaring_takes_one_artifact_from_each_opponent() {
    let card = "Bilbo's Burglaring";
    let (mut r, (spell, mine, p1_trinket, p1_gadget, p1_bear, p2_trinket, p2_bear)) = table(|s| {
        (
            s.add_real_card(P0, card, Zone::Hand, db()),
            s.add_artifact_from_oracle(P0, "My Trinket", "").id(),
            s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
            s.add_creature(P1, "P1 Gadget", 3, 3)
                .as_artifact_creature()
                .id(),
            s.add_creature(P1, "P1 Bear", 2, 2).id(),
            s.add_artifact_from_oracle(P2, "P2 Trinket", "").id(),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
        )
    });
    // The artifact creature is an artifact (eligible); the nonartifact creatures, the caster's own
    // artifact and the other opponent's artifact are not.
    let offered = cast_and_resolve(&mut r, spell, &[p1_gadget, p2_trinket]).expect("targets");
    assert_offers(
        card,
        &offered,
        &[(P1, vec![p1_trinket, p1_gadget]), (P2, vec![p2_trinket])],
    );
    assert_eq!(
        controller(&r, p1_gadget),
        P0,
        "P1's chosen artifact is now P0's"
    );
    assert_eq!(
        controller(&r, p2_trinket),
        P0,
        "P2's chosen artifact is now P0's"
    );
    assert_eq!(controller(&r, p1_trinket), P1, "P1's other artifact stays");
    assert_eq!(controller(&r, p1_bear), P1);
    assert_eq!(controller(&r, p2_bear), P2);
    assert_eq!(controller(&r, mine), P0);
    assert_eq!(zone_of(&r, spell), Zone::Graveyard, "the sorcery is spent");
    // No duration: the artifacts are still P0's on P0's next turn (CR 611.2a).
    to_next_main_of(&mut r, P0);
    assert_eq!(controller(&r, p1_gadget), P0);
    assert_eq!(controller(&r, p2_trinket), P0);
}

/// "Up to one": an opponent whose slot is left empty loses nothing; the other still does.
#[test]
fn bilbos_burglaring_may_skip_an_opponent() {
    let (mut r, (spell, p1_trinket, p2_trinket)) = table(|s| {
        (
            s.add_real_card(P0, "Bilbo's Burglaring", Zone::Hand, db()),
            s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
            s.add_artifact_from_oracle(P2, "P2 Trinket", "").id(),
        )
    });
    cast_and_resolve(&mut r, spell, &[p2_trinket]);
    assert_eq!(controller(&r, p1_trinket), P1, "P1's slot was left empty");
    assert_eq!(controller(&r, p2_trinket), P0);
}

// ---- Shape 2: "For each opponent, you create a token that's a copy of up to one target creature that
// player controls." (Elminster's Simulacrum). The copies are P0's; the originals are untouched. ----
#[test]
fn elminsters_simulacrum_copies_one_creature_of_each_opponent() {
    let card = "Elminster's Simulacrum";
    let (mut r, (spell, seat)) = table(|s| (s.add_real_card(P0, card, Zone::Hand, db()), seats(s)));
    let offered = cast_and_resolve(&mut r, spell, &[seat.p1_b, seat.p2_a]).expect("targets");
    assert_offers(
        card,
        &offered,
        &[
            (P1, vec![seat.p1_a, seat.p1_b]),
            (P2, vec![seat.p2_a, seat.p2_b]),
        ],
    );
    let tokens: Vec<_> = r
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| {
            (
                o.name.clone(),
                o.controller,
                o.power(Reader::Outside),
                o.toughness(Reader::Outside),
            )
        })
        .collect();
    let mut tokens = tokens;
    tokens.sort();
    assert_eq!(
        tokens,
        vec![
            ("P1 Bear B".to_string(), P0, Some(3), Some(3)),
            ("P2 Bear A".to_string(), P0, Some(4), Some(4)),
        ],
        "exactly one copy per chosen creature, under P0, copying name and P/T"
    );
    for original in [seat.p1_a, seat.p1_b, seat.p2_a, seat.p2_b] {
        assert_ne!(controller(&r, original), P0, "the originals are not stolen");
        assert_eq!(zone_of(&r, original), Zone::Battlefield);
    }
    assert_eq!(
        on_battlefield(&r, "My Bear").len(),
        1,
        "nothing of P0's was copied"
    );
}

#[test]
fn elminsters_simulacrum_may_skip_an_opponent() {
    let (mut r, (spell, seat)) = table(|s| {
        (
            s.add_real_card(P0, "Elminster's Simulacrum", Zone::Hand, db()),
            seats(s),
        )
    });
    cast_and_resolve(&mut r, spell, &[seat.p2_b]);
    let tokens = r
        .state()
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| o.name.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        tokens,
        vec!["P2 Bear B".to_string()],
        "only P2's slot was filled"
    );
}

// ---- Shape 3: an enters trigger, "When ~ enters, for each opponent, tap up to one target nonland
// permanent that opponent controls. Put X stun counters on each of those permanents and you gain X
// life, where X is the number of nonbasic lands you control." (Omega, Heartless Evolution). ----
struct OmegaTable {
    omega: ObjectId,
    p1_bear: ObjectId,
    p1_charm: ObjectId,
    p1_land: ObjectId,
    p2_bear: ObjectId,
    p2_trinket: ObjectId,
    my_bear: ObjectId,
}

fn omega_table() -> (GameRunner, OmegaTable) {
    table(omega_cards)
}

fn omega_cards(s: &mut GameScenario) -> OmegaTable {
    // X counts P0's nonbasic lands only: two Tropical Islands for P0, one for P1 (not counted),
    // and a basic Forest for P0 (not counted).
    s.add_real_card(P0, "Tropical Island", Zone::Battlefield, db());
    s.add_real_card(P0, "Tropical Island", Zone::Battlefield, db());
    s.add_real_card(P1, "Tropical Island", Zone::Battlefield, db());
    s.add_basic_land(P0, ManaColor::Green);
    OmegaTable {
        omega: s.add_real_card(P0, "Omega, Heartless Evolution", Zone::Hand, db()),
        p1_bear: s.add_creature(P1, "P1 Bear", 2, 2).id(),
        p1_charm: s.add_enchantment_from_oracle(P1, "P1 Charm", "").id(),
        p1_land: s.add_basic_land(P1, ManaColor::Red),
        p2_bear: s.add_creature(P2, "P2 Bear", 2, 2).id(),
        p2_trinket: s.add_artifact_from_oracle(P2, "P2 Trinket", "").id(),
        my_bear: s.add_creature(P0, "My Bear", 2, 2).id(),
    }
}

#[test]
fn omega_taps_and_stuns_one_nonland_permanent_of_each_opponent_and_gains_x_once() {
    let card = "Omega, Heartless Evolution";
    let (mut r, t) = omega_table();
    let offered = cast_and_resolve(&mut r, t.omega, &[t.p1_bear, t.p2_trinket]).expect("targets");
    // Nonland only: the lands are not offered; the caster's own Bear is not offered.
    assert_offers(
        card,
        &offered,
        &[
            (P1, vec![t.p1_bear, t.p1_charm]),
            (P2, vec![t.p2_bear, t.p2_trinket]),
        ],
    );
    for chosen in [t.p1_bear, t.p2_trinket] {
        let o = &r.state().objects[&chosen];
        assert!(o.tapped, "{}: tapped", o.name);
        assert_eq!(
            o.counters(Reader::Outside).get(&CounterType::Stun).copied(),
            Some(2),
            "{}: X = 2 stun counters (two nonbasic lands)",
            o.name
        );
    }
    for untouched in [t.p1_charm, t.p1_land, t.p2_bear, t.my_bear] {
        let o = &r.state().objects[&untouched];
        assert!(
            !o.counters(Reader::Outside).contains_key(&CounterType::Stun),
            "{}",
            o.name
        );
    }
    assert!(!r.state().objects[&t.p2_bear].tapped);
    assert!(!r.state().objects[&t.my_bear].tapped);
    // X life exactly once for the whole trigger, not once per opponent (the printed text computes
    // X once and says "you gain X life" once).
    assert_eq!(r.state().players[0].life, 22, "P0 gains X = 2 once");
    assert_eq!(r.state().players[1].life, 20);
    assert_eq!(r.state().players[2].life, 20);
    assert_eq!(zone_of(&r, t.omega), Zone::Battlefield);
    assert_eq!(power_toughness(&r, t.omega), (8, 8));
}

/// "Up to one" again, and "each of those permanents": with P2's slot left empty only P1's permanent
/// is tapped and stunned, while the life gain does not depend on how many permanents were chosen.
#[test]
fn omega_stuns_only_the_chosen_permanents_and_still_gains_life() {
    let (mut r, t) = omega_table();
    cast_and_resolve(&mut r, t.omega, &[t.p1_charm]);
    assert_eq!(
        r.state().objects[&t.p1_charm]
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied(),
        Some(2)
    );
    for untouched in [t.p1_bear, t.p2_bear, t.p2_trinket] {
        let o = &r.state().objects[&untouched];
        assert!(
            !o.tapped && !o.counters(Reader::Outside).contains_key(&CounterType::Stun),
            "{}",
            o.name
        );
    }
    assert_eq!(r.state().players[0].life, 22);
}

/// A stun counter replaces the untap with its removal (CR 122.1d): each stunned permanent stays
/// tapped through its controller's next untap step, one counter lighter.
#[test]
fn omega_stun_counters_hold_the_permanents_through_the_next_untap_step() {
    let (mut r, t) = omega_table();
    cast_and_resolve(&mut r, t.omega, &[t.p1_bear, t.p2_trinket]);
    to_next_main_of(&mut r, P1);
    let bear = &r.state().objects[&t.p1_bear];
    assert!(
        bear.tapped,
        "P1's Bear stays tapped through P1's untap step"
    );
    assert_eq!(
        bear.counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied(),
        Some(1)
    );
    to_next_main_of(&mut r, P2);
    let trinket = &r.state().objects[&t.p2_trinket];
    assert!(
        trinket.tapped,
        "P2's Trinket stays tapped through P2's untap step"
    );
    assert_eq!(
        trinket
            .counters(Reader::Outside)
            .get(&CounterType::Stun)
            .copied(),
        Some(1)
    );
}

// ---- Shape 4: an enters trigger with a duration that ends with the source, "When Haytham Kenway
// enters, for each opponent, exile up to one target creature that player controls until Haytham
// Kenway leaves the battlefield." ----
#[test]
fn haytham_exiles_one_creature_per_opponent_until_he_leaves_the_battlefield() {
    let card = "Haytham Kenway";
    let (mut r, (haytham, seat, murder, p1_charm)) = table(|s| {
        // Lands, not pool mana, pay for Murder on a later turn (the pool empties between steps,
        // CR 106.4); they untap with P0's untap step.
        for _ in 0..3 {
            s.add_basic_land(P0, ManaColor::Black);
        }
        (
            s.add_real_card(P0, card, Zone::Hand, db()),
            seats(s),
            s.add_real_card(P0, "Murder", Zone::Hand, db()),
            s.add_enchantment_from_oracle(P1, "P1 Charm", "").id(),
        )
    });
    let offered = cast_and_resolve(&mut r, haytham, &[seat.p1_a, seat.p2_b]).expect("targets");
    // Creatures only, and only each opponent's own.
    assert_offers(
        card,
        &offered,
        &[
            (P1, vec![seat.p1_a, seat.p1_b]),
            (P2, vec![seat.p2_a, seat.p2_b]),
        ],
    );
    assert_eq!(zone_of(&r, haytham), Zone::Battlefield);
    assert_eq!(
        zone_of(&r, seat.p1_a),
        Zone::Exile,
        "P1's chosen creature is exiled"
    );
    assert_eq!(
        zone_of(&r, seat.p2_b),
        Zone::Exile,
        "P2's chosen creature is exiled"
    );
    assert_eq!(zone_of(&r, seat.p1_b), Zone::Battlefield);
    assert_eq!(zone_of(&r, seat.p2_a), Zone::Battlefield);
    assert_eq!(zone_of(&r, seat.mine), Zone::Battlefield);
    assert_eq!(zone_of(&r, p1_charm), Zone::Battlefield);

    let incarnations: Vec<u64> = [seat.p1_a, seat.p2_b]
        .iter()
        .map(|id| r.state().objects[id].incarnation)
        .collect();
    // The exile lasts while Haytham stays: a full turn cycle later they are still exiled.
    to_next_main_of(&mut r, P0);
    assert_eq!(zone_of(&r, seat.p1_a), Zone::Exile);
    assert_eq!(zone_of(&r, seat.p2_b), Zone::Exile);

    // Haytham leaves the battlefield (Murder, a printed instant): both creatures come back under
    // their owners' control (CR 610.3c) as new objects (CR 400.7).
    cast_and_resolve(&mut r, murder, &[haytham]);
    assert_eq!(zone_of(&r, haytham), Zone::Graveyard);
    for (i, (name, owner)) in [("P1 Bear A", P1), ("P2 Bear B", P2)]
        .into_iter()
        .enumerate()
    {
        let back = on_battlefield(&r, name);
        assert_eq!(back.len(), 1, "{name} returns to the battlefield");
        assert_ne!(
            r.state().objects[&back[0]].incarnation,
            incarnations[i],
            "{name} returns as a new object"
        );
        assert_eq!(
            controller(&r, back[0]),
            owner,
            "{name} returns under its owner"
        );
        assert!(is_a_creature(&r, back[0]));
    }
}

/// The other printed sentences of the card: "Other Knights you control get +2/+2 and have
/// protection from Assassins", and Haytham's own protection from Assassins.
#[test]
fn haytham_static_ability_pumps_only_other_knights_you_control() {
    let (mut r, (haytham, my_knight, their_knight, my_bear)) = table(|s| {
        (
            s.add_real_card(P0, "Haytham Kenway", Zone::Hand, db()),
            s.add_creature(P0, "My Knight", 2, 2)
                .with_subtypes(vec!["Knight"])
                .id(),
            s.add_creature(P1, "Their Knight", 2, 2)
                .with_subtypes(vec!["Knight"])
                .id(),
            s.add_creature(P0, "My Bear", 2, 2).id(),
        )
    });
    cast_and_resolve(&mut r, haytham, &[]);
    let protection = Keyword::Protection(ProtectionTarget::CardType("assassins".to_string()));
    assert_eq!(
        power_toughness(&r, haytham),
        (3, 3),
        "Haytham is not an \"other\" Knight"
    );
    assert!(
        has(&r, haytham, &protection),
        "Haytham has protection from Assassins"
    );
    assert_eq!(power_toughness(&r, my_knight), (4, 4));
    assert!(has(&r, my_knight, &protection));
    assert_eq!(
        power_toughness(&r, their_knight),
        (2, 2),
        "only Knights you control"
    );
    assert!(!has(&r, their_knight, &protection));
    assert_eq!(power_toughness(&r, my_bear), (2, 2), "only Knights");
}

// ---- Shape 5: a gain-control trigger with a duration and a rider, "gain control of up to one target
// creature that player controls until end of turn. Untap those creatures. They gain haste until
// end of turn." (Molten Primordial; the same sentence on an enters trigger). ----
fn tap(r: &mut GameRunner, ids: &[ObjectId]) {
    for id in ids {
        r.state_mut().objects.get_mut(id).unwrap().tapped = true;
    }
}

#[test]
fn molten_primordial_steals_untaps_and_hastes_one_creature_per_opponent_until_end_of_turn() {
    let card = "Molten Primordial";
    let (mut r, (primordial, seat, p1_artifact)) = table(|s| {
        (
            s.add_real_card(P0, card, Zone::Hand, db()),
            seats(s),
            s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
        )
    });
    tap(&mut r, &[seat.p1_b, seat.p2_a]);
    let offered = cast_and_resolve(&mut r, primordial, &[seat.p1_b, seat.p2_a]).expect("targets");
    // Creatures only: the artifact that is not a creature is not offered.
    assert_offers(
        card,
        &offered,
        &[
            (P1, vec![seat.p1_a, seat.p1_b]),
            (P2, vec![seat.p2_a, seat.p2_b]),
        ],
    );
    for stolen in [seat.p1_b, seat.p2_a] {
        assert_eq!(controller(&r, stolen), P0, "stolen");
        assert!(
            !r.state().objects[&stolen].tapped,
            "untapped by the second sentence"
        );
        assert!(
            has(&r, stolen, &Keyword::Haste),
            "haste from the third sentence"
        );
    }
    for kept in [seat.p1_a, seat.p2_b] {
        assert_ne!(controller(&r, kept), P0, "not chosen, not stolen");
    }
    assert_eq!(controller(&r, p1_artifact), P1);
    assert!(
        has(&r, primordial, &Keyword::Haste),
        "Molten Primordial has haste itself"
    );
    assert_eq!(power_toughness(&r, primordial), (6, 4));

    // "Until end of turn": at cleanup the creatures go home (CR 514.2), losing the haste.
    let turn = r.state().turn_number;
    drive_until(&mut r, "next turn", |r| r.state().turn_number > turn);
    for (stolen, owner) in [(seat.p1_b, P1), (seat.p2_a, P2)] {
        assert_eq!(
            controller(&r, stolen),
            owner,
            "control returns at end of turn"
        );
        assert!(!has(&r, stolen, &Keyword::Haste));
    }
}

// ---- Shape 6: the same sentence on a "when you cast this spell" trigger, with a longer rider:
// "...gain control of up to one target creature that player controls until end of turn. Untap
// those creatures. They gain trample, haste, and annihilator 1 until end of turn." (Hideous
// Taskmaster). The trigger resolves before the creature spell does (CR 603.3, CR 608.1). ----
#[test]
fn hideous_taskmaster_cast_trigger_steals_and_empowers_one_creature_per_opponent() {
    let card = "Hideous Taskmaster";
    let (mut r, (taskmaster, seat, p1_artifact)) = table(|s| {
        (
            s.add_real_card(P0, card, Zone::Hand, db()),
            seats(s),
            s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
        )
    });
    tap(&mut r, &[seat.p1_a, seat.p2_b]);
    let offered = cast_and_announce(&mut r, taskmaster, &[seat.p1_a, seat.p2_b]).expect("targets");
    assert_offers(
        card,
        &offered,
        &[
            (P1, vec![seat.p1_a, seat.p1_b]),
            (P2, vec![seat.p2_a, seat.p2_b]),
        ],
    );
    // The creature spell is on the stack under its own cast trigger.
    assert_eq!(
        r.state().stack.len(),
        2,
        "the creature spell and its cast trigger"
    );
    assert_eq!(zone_of(&r, taskmaster), Zone::Stack);
    for chosen in [seat.p1_a, seat.p2_b] {
        assert_ne!(
            controller(&r, chosen),
            P0,
            "nothing happens before the trigger resolves"
        );
    }
    // One resolution: the trigger. The creature spell is still on the stack afterwards.
    while r.state().stack.len() == 2 {
        r.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(
        zone_of(&r, taskmaster),
        Zone::Stack,
        "the trigger resolved first"
    );
    let annihilator = Keyword::Annihilator(1);
    for stolen in [seat.p1_a, seat.p2_b] {
        assert_eq!(controller(&r, stolen), P0, "stolen");
        assert!(!r.state().objects[&stolen].tapped, "untapped");
        assert!(has(&r, stolen, &Keyword::Trample), "trample");
        assert!(has(&r, stolen, &Keyword::Haste), "haste");
        assert!(has(&r, stolen, &annihilator), "annihilator 1");
    }
    for kept in [seat.p1_b, seat.p2_a] {
        assert_ne!(controller(&r, kept), P0);
        assert!(!has(&r, kept, &Keyword::Trample));
    }
    assert_eq!(controller(&r, p1_artifact), P1);
    settle(&mut r, &[]);
    assert_eq!(zone_of(&r, taskmaster), Zone::Battlefield);
    assert_eq!(power_toughness(&r, taskmaster), (7, 2));
    assert!(
        r.state().objects[&taskmaster].color.is_empty(),
        "Devoid: colorless"
    );
    for printed in [Keyword::Trample, Keyword::Haste, annihilator.clone()] {
        assert!(
            has(&r, taskmaster, &printed),
            "Hideous Taskmaster has {printed:?} itself"
        );
    }

    // Until end of turn.
    let turn = r.state().turn_number;
    drive_until(&mut r, "next turn", |r| r.state().turn_number > turn);
    for (stolen, owner) in [(seat.p1_a, P1), (seat.p2_b, P2)] {
        assert_eq!(
            controller(&r, stolen),
            owner,
            "control returns at end of turn"
        );
        assert!(!has(&r, stolen, &Keyword::Trample));
        assert!(!has(&r, stolen, &Keyword::Haste));
        assert!(!has(&r, stolen, &annihilator));
    }
}

// ---- Shape 7: a loyalty ability over a union of types, "[-2]: For each opponent, return up to one
// target artifact or creature that player controls to its owner's hand." (The Theorist, Jace
// Beleren). Its targets are announced as the ability is activated (CR 602.2b + CR 601.2c). ----
const THEORIST: &str = "The Theorist, Jace Beleren";

/// Activate the loyalty ability of `planeswalker` whose printed cost is `amount` and announce its
/// targets from `picks`. Returns the first target prompt's slot structure.
fn activate_loyalty(
    r: &mut GameRunner,
    planeswalker: ObjectId,
    amount: i32,
    picks: &[ObjectId],
) -> Option<Vec<Slot>> {
    let ability_index = r.state().objects[&planeswalker]
        .abilities
        .iter()
        .position(
            |a| matches!(a.cost, Some(AbilityCost::Loyalty { amount: cost }) if cost == amount),
        )
        .unwrap_or_else(|| panic!("no loyalty ability costing {amount:+}"));
    r.act(GameAction::ActivateAbility {
        source_id: planeswalker,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate");
    announce(r, picks)
}

/// CR 306.5c: a planeswalker's loyalty on the battlefield is its number of loyalty counters.
fn loyalty(r: &GameRunner, id: ObjectId) -> Option<u32> {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Loyalty)
        .copied()
}

/// Both halves of "artifact or creature" are offered, each only from the opponent it belongs to,
/// and "that player controls" is read apart from "its owner's hand": the creature P1 controls but
/// P2 owns is offered in P1's slot and goes to P2's hand (CR 108.3, CR 108.4).
#[test]
fn theorist_returns_one_artifact_or_creature_of_each_opponent_to_its_owners_hand() {
    let (mut r, (theorist, seat, p1_trinket, borrowed, p2_trinket, untouched)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            seats(s),
            s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
            s.add_creature(P2, "Borrowed Bear", 2, 2)
                .controlled_by(P1)
                .id(),
            s.add_artifact_from_oracle(P2, "P2 Trinket", "").id(),
            [
                s.add_artifact_from_oracle(P0, "My Trinket", "").id(),
                s.add_enchantment_from_oracle(P1, "P1 Charm", "").id(),
                s.add_basic_land(P2, ManaColor::Red),
            ],
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    assert_eq!(loyalty(&r, theorist), Some(3), "printed loyalty");

    let offered = activate_loyalty(&mut r, theorist, -2, &[borrowed, p2_trinket]).expect("targets");
    assert_offers(
        THEORIST,
        &offered,
        &[
            (P1, vec![seat.p1_a, seat.p1_b, p1_trinket, borrowed]),
            (P2, vec![seat.p2_a, seat.p2_b, p2_trinket]),
        ],
    );
    assert_eq!(loyalty(&r, theorist), Some(1), "the cost is two loyalty");
    settle(&mut r, &[]);

    for returned in [borrowed, p2_trinket] {
        assert_eq!(zone_of(&r, returned), Zone::Hand);
        assert!(
            r.state().players[2].hand.contains(&returned),
            "both returned cards are P2's, whoever controlled them"
        );
    }
    for kept in [
        seat.mine, seat.p1_a, seat.p1_b, seat.p2_a, seat.p2_b, p1_trinket,
    ]
    .into_iter()
    .chain(untouched)
    {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
}

/// "Up to one": P1's slot is left empty and only P2's creature goes back.
#[test]
fn theorist_may_skip_an_opponent() {
    let (mut r, (theorist, seat)) =
        table(|s| (s.add_real_card(P0, THEORIST, Zone::Hand, db()), seats(s)));
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[seat.p2_b]);
    settle(&mut r, &[]);
    assert_eq!(zone_of(&r, seat.p2_b), Zone::Hand);
    for kept in [seat.mine, seat.p1_a, seat.p1_b, seat.p2_a] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
}

/// CR 102.3: a teammate is not an opponent, so in Two-Headed Giant "for each opponent" announces a
/// slot for P2 and one for P3 and none for P1, whose creature stays although it was picked.
#[test]
fn theorist_offers_no_slot_for_a_teammate_in_two_headed_giant() {
    let (mut r, (theorist, mine, [p1, p2, p3])) = two_headed_giant_table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            s.add_creature(P0, "My Bear", 2, 2).id(),
            [(P1, "P1"), (P2, "P2"), (P3, "P3")].map(|(player, name)| {
                (
                    s.add_creature(player, &format!("{name} Bear"), 2, 2).id(),
                    s.add_artifact_from_oracle(player, &format!("{name} Trinket"), "")
                        .id(),
                )
            }),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    let offered = activate_loyalty(&mut r, theorist, -2, &[p1.0, p2.0, p3.1]).expect("targets");
    assert_offers(
        THEORIST,
        &offered,
        &[(P2, vec![p2.0, p2.1]), (P3, vec![p3.0, p3.1])],
    );
    settle(&mut r, &[]);
    for returned in [p2.0, p3.1] {
        assert_eq!(zone_of(&r, returned), Zone::Hand);
    }
    for kept in [mine, p1.0, p1.1, p2.1, p3.0] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
}

/// Gives `copier` Return the Favor ("Copy target instant spell, sorcery spell, activated ability, or
/// triggered ability. You may choose new targets for the copy.") and the {R}{R} plus Spree {1} that
/// its copy mode costs.
fn add_favor(s: &mut GameScenario, copier: PlayerId) -> ObjectId {
    s.with_mana_pool(
        copier,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 3],
    );
    s.add_real_card(copier, "Return the Favor", Zone::Hand, db())
}

/// Pass priority until `player` has it, with nothing resolving on the way.
fn pass_to(r: &mut GameRunner, player: PlayerId) {
    let stack = r.state().stack.len();
    for _ in 0..4 {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            assert_eq!(r.state().stack.len(), stack, "nothing has resolved");
            return;
        }
        r.pass_holding_team().expect("pass");
    }
    panic!("{player:?} never got priority: {:?}", r.state().waiting_for);
}

/// With one ability of P0's on the stack, `copier` copies it with `favor`, up to the choice of the
/// copy's new targets. Returns the original's stack id.
fn copy_to_target_choice(r: &mut GameRunner, copier: PlayerId, favor: ObjectId) -> ObjectId {
    assert_eq!(
        r.state().stack.len(),
        1,
        "only the original is on the stack"
    );
    let entry = &r.state().stack[0];
    assert_eq!(entry.controller, P0);
    let original = entry.id;

    pass_to(r, copier);
    r.cast(favor).modes(&[0]).target_object(original).commit();

    for _ in 0..20 {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        r.pass_holding_team().expect("pass");
    }
    match &r.state().waiting_for {
        WaitingFor::CopyRetarget {
            player,
            can_keep_rest,
            ..
        } => {
            assert_eq!(*player, copier, "the copy's controller chooses");
            assert!(
                *can_keep_rest,
                "CR 707.10c: the targets may be left unchanged even if they would be illegal"
            );
        }
        o => panic!("expected the copy's target choice, got {o:?}"),
    }
    original
}

/// `targets` in one order, so that offers compare as sets.
fn sorted(targets: impl IntoIterator<Item = TargetRef>) -> Vec<TargetRef> {
    let mut targets: Vec<TargetRef> = targets.into_iter().collect();
    targets.sort_by_key(|target| match target {
        TargetRef::Object(id) => (0, id.0),
        TargetRef::Player(player) => (1, u64::from(player.0)),
    });
    targets
}

/// The new targets offered for the copy's target now being chosen.
fn offered_now(r: &GameRunner) -> Vec<TargetRef> {
    match &r.state().waiting_for {
        WaitingFor::CopyRetarget {
            target_slots,
            current_slot,
            ..
        } => sorted(target_slots[*current_slot].legal_alternatives.clone()),
        o => panic!("expected the copy's target choice, got {o:?}"),
    }
}

fn choose_target(r: &mut GameRunner, id: ObjectId) {
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(id)),
    })
    .expect("a legal new target");
}

/// Choosing `id` for the copy's current target is refused and leaves the choice open.
fn assert_target_refused(r: &mut GameRunner, id: ObjectId) {
    let before = r.state().waiting_for.clone();
    assert!(
        r.act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(id)),
        })
        .is_err(),
        "{id:?} is not a legal new target"
    );
    assert_eq!(r.state().waiting_for, before, "the choice is still open");
}

/// The targets of the stack object `id`, player seats included.
fn targets_of(r: &GameRunner, id: ObjectId) -> Vec<TargetRef> {
    let entry = r.state().stack.iter().find(|entry| entry.id == id);
    entry
        .and_then(|entry| entry.ability())
        .expect("an ability on the stack")
        .targets
        .clone()
}

/// The copy above `original`, once its targets are chosen: `copier` controls it (CR 707.10).
fn copy_above(r: &GameRunner, original: ObjectId, copier: PlayerId) -> ObjectId {
    let stack = &r.state().stack;
    assert_eq!(stack.len(), 2, "the copy is above the original");
    assert_eq!(stack[0].id, original);
    assert_ne!(stack[1].id, original);
    assert_eq!(
        stack[1].controller, copier,
        "CR 707.10: the copy is the copier's"
    );
    stack[1].id
}

/// `copier` copies P0's ability with `favor` and leaves every target unchanged. Returns the stack
/// ids of the original and of the copy above it.
fn copy_keeping_targets(
    r: &mut GameRunner,
    copier: PlayerId,
    favor: ObjectId,
) -> (ObjectId, ObjectId) {
    let original = copy_to_target_choice(r, copier, favor);
    (original, keep_copy_targets(r, original, copier))
}

/// Answer the copy's target choice by leaving every target unchanged. Returns the copy's stack id.
fn keep_copy_targets(r: &mut GameRunner, original: ObjectId, copier: PlayerId) -> ObjectId {
    let announced = targets_of(r, original);
    r.act(GameAction::KeepAllCopyTargets)
        .expect("keep every target");
    let copy = copy_above(r, original, copier);
    assert_eq!(
        targets_of(r, copy),
        announced,
        "the copy kept the original's targets"
    );
    copy
}

/// Pass priority until the stack object `id` leaves the stack; returns how it left.
fn resolve_top_entry(r: &mut GameRunner, id: ObjectId) -> StackResolutionOutcome {
    for _ in 0..20 {
        for event in r.pass_holding_team().expect("pass") {
            if let GameEvent::StackResolved { object_id, outcome } = event {
                assert_eq!(object_id, id, "the top object resolves first");
                return outcome;
            }
        }
    }
    panic!("resolve_top_entry: {id:?} never left the stack");
}

/// P0 targets one of P3's two Grizzly Bears, and P2 copies the ability. The copy is P2's
/// (CR 707.10), so its "each opponent" is read from P2 (CR 109.5) and P2's teammate P3 is not among
/// them (CR 102.3): the new targets offered are P0's and P1's creatures, and P3's other Bears is
/// refused (CR 707.10c). P2 keeps the target. It is the copy's only target and is illegal, so the
/// copy does not resolve (CR 608.2b). The original is P0's and still returns it.
#[test]
fn theorist_copy_cannot_return_a_teammates_creature_in_two_headed_giant() {
    let (mut r, (theorist, favor, bears, other_bears, p0_bear, p1_bear)) =
        two_headed_giant_table(|s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                add_favor(s, P2),
                s.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db()),
                s.add_real_card(P3, "Grizzly Bears", Zone::Battlefield, db()),
                s.add_creature(P0, "P0 Bear", 2, 2).id(),
                s.add_creature(P1, "P1 Bear", 2, 2).id(),
            )
        });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[bears]);
    let objects: Vec<TargetRef> = r.state().stack[0]
        .ability()
        .expect("an ability")
        .targets
        .iter()
        .filter(|t| matches!(t, TargetRef::Object(_)))
        .cloned()
        .collect();
    assert_eq!(objects, vec![TargetRef::Object(bears)]);

    let original = copy_to_target_choice(&mut r, P2, favor);
    assert_eq!(
        offered_now(&r),
        sorted([p0_bear, p1_bear].map(TargetRef::Object)),
        "one creature of each of P2's opponents, and nothing of its teammate's"
    );
    assert_target_refused(&mut r, other_bears);
    let copy = keep_copy_targets(&mut r, original, P2);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::AllTargetsIllegal,
        "the copy's only target belongs to its controller's teammate"
    );
    for kept in [bears, other_bears, p0_bear, p1_bear] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(r.state().stack[0].id, original);

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, bears), Zone::Hand);
    assert!(r.state().players[3].hand.contains(&bears));
    for kept in [other_bears, p0_bear, p1_bear] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
    assert!(r.state().stack.is_empty());
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
}

/// P0 targets one creature of P1 and one of P2, and P1 copies the ability and keeps both targets.
/// P1 is not its own opponent, so its creature is an illegal target for the copy; P2 is still an
/// opponent of P1, so the copy resolves and returns P2's creature alone (CR 608.2b). The original
/// then returns P1's.
#[test]
fn theorist_copy_returns_only_its_own_controllers_opponents_creature() {
    let (mut r, (theorist, favor, p1_bears, p2_bears)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_favor(s, P1),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p1_bears, p2_bears]);

    let (original, copy) = copy_keeping_targets(&mut r, P1, favor);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p2_bears), Zone::Hand);
    assert_eq!(
        zone_of(&r, p1_bears),
        Zone::Battlefield,
        "the copy's controller is not its own opponent"
    );

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p1_bears), Zone::Hand);
}

/// P0 targets a creature of P2 and one of P3, and P2 copies the ability and moves both targets to
/// its own opponents (CR 707.10c). "For each opponent, ... up to one target" gives each of them one:
/// once P0's first creature is chosen, P0's second is no longer legal and P1's is.
#[test]
fn theorist_copy_may_target_each_of_its_own_controllers_opponents_once() {
    let (mut r, (theorist, favor, [p0_a, p0_b, p1_bear, p2_bear, p3_bear])) =
        two_headed_giant_table(|s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                add_favor(s, P2),
                [
                    (P0, "P0 Bear A"),
                    (P0, "P0 Bear B"),
                    (P1, "P1 Bear"),
                    (P2, "P2 Bear"),
                    (P3, "P3 Bear"),
                ]
                .map(|(player, name)| s.add_creature(player, name, 2, 2).id()),
            )
        });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bear, p3_bear]);

    let original = copy_to_target_choice(&mut r, P2, favor);
    assert_eq!(
        offered_now(&r),
        sorted([p0_a, p0_b, p1_bear].map(TargetRef::Object))
    );
    choose_target(&mut r, p0_a);
    assert_eq!(
        offered_now(&r),
        vec![TargetRef::Object(p1_bear)],
        "P0 already has its one target"
    );
    assert_target_refused(&mut r, p0_b);
    choose_target(&mut r, p1_bear);

    let copy = copy_above(&r, original, P2);
    assert_eq!(
        targets_of(&r, copy),
        vec![
            TargetRef::Player(P0),
            TargetRef::Object(p0_a),
            TargetRef::Player(P1),
            TargetRef::Object(p1_bear),
        ]
    );
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    for returned in [p0_a, p1_bear] {
        assert_eq!(zone_of(&r, returned), Zone::Hand);
    }
    for kept in [p0_b, p2_bear, p3_bear] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    for returned in [p2_bear, p3_bear] {
        assert_eq!(zone_of(&r, returned), Zone::Hand);
    }
    assert_eq!(zone_of(&r, p0_b), Zone::Battlefield);
}

/// In a two-player game P1's copy of an ability that targets P1's creature can only be moved to a
/// creature of P1's one opponent, P0, who controls the original (CR 102.2, CR 707.10c).
#[test]
fn theorist_copy_may_target_the_original_controllers_creature() {
    let (mut r, (theorist, favor, p0_bear, p1_bear, p1_other)) =
        table_of(GameScenario::new_n_player(2, 42), &[P0, P1], |s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                add_favor(s, P1),
                s.add_creature(P0, "P0 Bear", 2, 2).id(),
                s.add_creature(P1, "P1 Bear", 2, 2).id(),
                s.add_creature(P1, "P1 Other Bear", 2, 2).id(),
            )
        });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p1_bear]);

    let original = copy_to_target_choice(&mut r, P1, favor);
    assert_eq!(offered_now(&r), vec![TargetRef::Object(p0_bear)]);
    choose_target(&mut r, p0_bear);
    let copy = copy_above(&r, original, P1);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p0_bear), Zone::Hand);
    assert_eq!(zone_of(&r, p1_bear), Zone::Battlefield);

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p1_bear), Zone::Hand);
    assert_eq!(zone_of(&r, p1_other), Zone::Battlefield);
}

/// Free-for-all: P0 targets only P2's Grizzly Bears, and P1 copies the ability. P2 is still an
/// opponent of P1, and so is P0 (CR 806.1), so the copy's one target may move to a creature of
/// either of them (CR 707.10c). P1 chooses P0's Grizzly Bears: the copy returns those, and the
/// original still returns P2's.
#[test]
fn theorist_copy_may_move_a_target_between_its_controllers_opponents() {
    let (mut r, (theorist, favor, p0_bears, p1_bear, p2_bears, p2_other)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_favor(s, P1),
            s.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_creature(P1, "P1 Bear", 2, 2).id(),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_creature(P2, "P2 Other Bear", 2, 2).id(),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bears]);

    let original = copy_to_target_choice(&mut r, P1, favor);
    assert_eq!(
        offered_now(&r),
        sorted([p0_bears, p2_other].map(TargetRef::Object))
    );
    assert_target_refused(&mut r, p1_bear);
    choose_target(&mut r, p0_bears);
    let copy = copy_above(&r, original, P1);
    assert_eq!(object_targets(&r, copy), vec![p0_bears]);
    assert_eq!(object_targets(&r, original), vec![p2_bears]);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p0_bears), Zone::Hand);
    assert!(r.state().players[0].hand.contains(&p0_bears));
    assert_eq!(zone_of(&r, p2_bears), Zone::Battlefield);

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p2_bears), Zone::Hand);
    for kept in [p1_bear, p2_other] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
}

/// In Two-Headed Giant P0 copies its own ability, whose one target is P2's creature. The copy may
/// take a creature of the other opponent, P3, and none of P0's or its teammate's (CR 102.3).
#[test]
fn theorist_copy_may_move_a_target_to_the_other_opponent_in_two_headed_giant() {
    let (mut r, (theorist, favor, [p0_bear, p1_bear, p2_bear, p2_other, p3_bear])) =
        two_headed_giant_table(|s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                add_favor(s, P0),
                [
                    (P0, "P0 Bear"),
                    (P1, "P1 Bear"),
                    (P2, "P2 Bear"),
                    (P2, "P2 Other Bear"),
                    (P3, "P3 Bear"),
                ]
                .map(|(player, name)| s.add_creature(player, name, 2, 2).id()),
            )
        });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bear]);

    let original = copy_to_target_choice(&mut r, P0, favor);
    assert_eq!(
        offered_now(&r),
        sorted([p2_other, p3_bear].map(TargetRef::Object))
    );
    for illegal in [p0_bear, p1_bear] {
        assert_target_refused(&mut r, illegal);
    }
    choose_target(&mut r, p3_bear);
    let copy = copy_above(&r, original, P0);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p3_bear), Zone::Hand);
    assert_eq!(zone_of(&r, p2_bear), Zone::Battlefield);
}

/// Four players: P0 targets a creature of P1 and one of P2, and P3 copies the ability. Every other
/// player is P3's opponent, and only the copy's final targets have to be at most one for each of
/// them (CR 115.7e, CR 707.10c). P3 may give the first target to P2's side although the second is still
/// P2's, and then the second has to move: it can't be kept, and what it may become is a creature of
/// P0 or P1. If P3 keeps the first target, the second may not become another creature of P1's.
#[test]
fn theorist_copy_checks_one_target_per_opponent_on_the_final_targets() {
    let board = || {
        let (mut r, (theorist, favor, bears)) =
            table_of(GameScenario::new_n_player(4, 42), &[P0, P1, P2, P3], |s| {
                (
                    s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                    add_favor(s, P3),
                    [
                        (P0, "P0 Bear"),
                        (P1, "P1 Bear"),
                        (P1, "P1 Other Bear"),
                        (P2, "P2 Bear"),
                        (P2, "P2 Other Bear"),
                    ]
                    .map(|(player, name)| s.add_creature(player, name, 2, 2).id()),
                )
            });
        cast_and_resolve(&mut r, theorist, &[]);
        activate_loyalty(&mut r, theorist, -2, &[bears[1], bears[3]]);
        let original = copy_to_target_choice(&mut r, P3, favor);
        (r, original, bears)
    };

    let (mut r, original, [p0_bear, p1_bear, p1_other, p2_bear, p2_other]) = board();
    assert_eq!(
        offered_now(&r),
        sorted([p0_bear, p1_other, p2_bear, p2_other].map(TargetRef::Object))
    );
    choose_target(&mut r, p2_other);
    assert_eq!(
        offered_now(&r),
        sorted([p0_bear, p1_bear, p1_other].map(TargetRef::Object)),
        "P2 already has its one target"
    );
    for keep in [
        GameAction::KeepAllCopyTargets,
        GameAction::ChooseTarget { target: None },
    ] {
        assert!(r.act(keep).is_err(), "P2 can't have two targets");
    }
    choose_target(&mut r, p1_bear);
    let copy = copy_above(&r, original, P3);
    assert_eq!(object_targets(&r, copy), vec![p2_other, p1_bear]);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    for returned in [p2_other, p1_bear] {
        assert_eq!(zone_of(&r, returned), Zone::Hand);
    }
    for kept in [p0_bear, p1_other, p2_bear] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p2_bear), Zone::Hand);

    let (mut r, _, [p0_bear, _, p1_other, _, p2_other]) = board();
    r.act(GameAction::ChooseTarget { target: None })
        .expect("keep the first target");
    assert_eq!(
        offered_now(&r),
        sorted([p0_bear, p2_other].map(TargetRef::Object)),
        "P1 already has its one target"
    );
    assert_target_refused(&mut r, p1_other);
}

/// Gives `player` the printed `name` in hand and `red` red mana to cast it with.
fn add_answer(s: &mut GameScenario, player: PlayerId, name: &str, red: usize) -> ObjectId {
    s.with_mana_pool(
        player,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); red],
    );
    s.add_real_card(player, name, Zone::Hand, db())
}

/// `player` casts `answer` at the stack object `entry` and passes until it asks for the new targets.
fn answer_to_target_choice(
    r: &mut GameRunner,
    player: PlayerId,
    answer: ObjectId,
    entry: ObjectId,
) {
    pass_to(r, player);
    r.cast(answer).target_object(entry).commit();
    for _ in 0..20 {
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::OptionalEffectChoice { player: asked, .. } => {
                assert_eq!(asked, player);
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("choose new targets");
            }
            _ => break,
        }
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::RetargetChoice { player: asked, .. } if asked == player),
        "expected {player:?}'s choice of new targets, got {:?}",
        r.state().waiting_for
    );
}

/// What the open choice of new targets offers for each target.
fn offered_new_targets(r: &GameRunner) -> Vec<Vec<TargetRef>> {
    match &r.state().waiting_for {
        WaitingFor::RetargetChoice { slot_pools, .. } => {
            slot_pools.iter().cloned().map(sorted).collect()
        }
        o => panic!("expected the choice of new targets, got {o:?}"),
    }
}

/// The source named by each finished instruction to change targets or choose new ones in `events`.
fn retarget_sources(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved {
                kind: EffectKind::ChangeTargets,
                source_id,
                ..
            } => Some(*source_id),
            _ => None,
        })
        .collect()
}

/// The objects the stack object `id` targets.
fn object_targets(r: &GameRunner, id: ObjectId) -> Vec<ObjectId> {
    targets_of(r, id)
        .into_iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(id),
            TargetRef::Player(_) => None,
        })
        .collect()
}

/// P0 targets a creature of P1 and one of P2, and P1 casts Deflecting Swat ("You may choose new
/// targets for target spell or ability.") at the ability. All new targets are chosen at once and
/// only the final set counts (CR 115.7e): a set with two creatures of one opponent is refused, the
/// two targets may trade opponents, and either may take the other's creature.
#[test]
fn deflecting_swat_checks_the_theorists_final_targets() {
    for (trade, label) in [(false, "the two targets swap"), (true, "two new targets")] {
        let (mut r, (theorist, swat, [p0_bear, p1_bear, p1_other, p2_bear, p2_other])) =
            table(|s| {
                (
                    s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                    add_answer(s, P1, "Deflecting Swat", 3),
                    [
                        (P0, "P0 Bear"),
                        (P1, "P1 Bear"),
                        (P1, "P1 Other Bear"),
                        (P2, "P2 Bear"),
                        (P2, "P2 Other Bear"),
                    ]
                    .map(|(player, name)| s.add_creature(player, name, 2, 2).id()),
                )
            });
        cast_and_resolve(&mut r, theorist, &[]);
        activate_loyalty(&mut r, theorist, -2, &[p1_bear, p2_bear]);
        let ability = r.state().stack[0].id;
        answer_to_target_choice(&mut r, P1, swat, ability);
        let every_opponents = sorted([p1_bear, p1_other, p2_bear, p2_other].map(TargetRef::Object));
        assert_eq!(
            offered_new_targets(&r),
            vec![every_opponents.clone(), every_opponents]
        );

        for refused in [
            [None, Some(p1_other)],
            [Some(p2_other), None],
            [Some(p2_other), Some(p2_bear)],
            [Some(p0_bear), None],
        ] {
            let before = r.state().waiting_for.clone();
            assert!(
                r.act(GameAction::RetargetSpell {
                    new_targets: refused.map(|pick| pick.map(TargetRef::Object)).to_vec(),
                })
                .is_err(),
                "{refused:?} gives one opponent two targets or P0 one"
            );
            assert_eq!(r.state().waiting_for, before, "the choice is still open");
        }
        let chosen = if trade {
            [p2_other, p1_other]
        } else {
            [p2_bear, p1_bear]
        };
        r.act(GameAction::RetargetSpell {
            new_targets: chosen.map(|id| Some(TargetRef::Object(id))).to_vec(),
        })
        .expect(label);
        assert_eq!(object_targets(&r, ability), chosen.to_vec(), "{label}");
        assert_eq!(
            resolve_top_entry(&mut r, ability),
            StackResolutionOutcome::Resolved
        );
        for bear in [p0_bear, p1_bear, p1_other, p2_bear, p2_other] {
            let expected = if chosen.contains(&bear) {
                Zone::Hand
            } else {
                Zone::Battlefield
            };
            assert_eq!(zone_of(&r, bear), expected, "{label}");
        }
    }
}

/// `player` pays 2 life for Spellskite's ability, "{U/P}: Change a target of target spell or ability
/// to this creature.", and targets the stack object `entry`. Returns the ability's stack id.
fn activate_spellskite(
    r: &mut GameRunner,
    player: PlayerId,
    spellskite: ObjectId,
    entry: ObjectId,
) -> ObjectId {
    pass_to(r, player);
    let below = r.state().stack.len();
    r.act(GameAction::ActivateAbility {
        source_id: spellskite,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate Spellskite");
    for _ in 0..4 {
        match r.state().waiting_for {
            WaitingFor::PhyrexianPayment { .. } => {
                r.act(GameAction::SubmitPhyrexianChoices {
                    choices: vec![engine::types::game_state::ShardChoice::PayLife],
                })
                .expect("pay 2 life");
            }
            WaitingFor::TargetSelection { .. } => {
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(entry)),
                })
                .expect("target the spell or ability");
            }
            _ => break,
        }
    }
    let stack = &r.state().stack;
    assert_eq!(stack.len(), below + 1, "Spellskite's ability is on top");
    stack[below].id
}

/// Pass priority until `player` is asked which target changes to `spellskite`.
fn to_replacement_choice(r: &mut GameRunner, player: PlayerId, spellskite: ObjectId) {
    for _ in 0..8 {
        if !matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        r.pass_holding_team().expect("pass");
    }
    match &r.state().waiting_for {
        WaitingFor::RetargetChoice {
            player: asked,
            scope,
            ..
        } => {
            assert_eq!(*asked, player);
            assert_eq!(
                *scope,
                RetargetScope::ForcedTo(TargetRef::Object(spellskite))
            );
        }
        o => panic!("expected the choice of the target to change, got {o:?}"),
    }
}

/// The answer that changes the target at each of `positions` out of `count` to `new_target`.
fn change_to(new_target: ObjectId, positions: &[usize], count: usize) -> GameAction {
    GameAction::RetargetSpell {
        new_targets: (0..count)
            .map(|i| {
                positions
                    .contains(&i)
                    .then_some(TargetRef::Object(new_target))
            })
            .collect(),
    }
}

/// `r`'s game, saved and loaded.
fn reloaded(r: &GameRunner) -> GameRunner {
    loaded(serde_json::to_value(PersistedGameState::capture(r.state().clone())).expect("save"))
}

/// The game in the save file `saved`.
fn loaded(saved: serde_json::Value) -> GameRunner {
    GameRunner::from_state(
        serde_json::from_value::<PersistedGameState>(saved)
            .expect("decode")
            .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
            .expect("admit")
            .finalize_after_rehydration(|_| Ok(()))
            .expect("restore"),
    )
}

/// "{U/P}: Change a target of target spell or ability to this creature." P2 activates Spellskite at
/// P0's ability. When P0 targets a creature of each opponent, only P2's own target may become
/// Spellskite (CR 115.7b, CR 115.7e: P1's would leave P2 with two targets). When P0 targets only
/// P1's creature, that target may.
#[test]
fn spellskite_takes_the_one_target_its_controllers_seat_leaves_open() {
    for both in [true, false] {
        let (mut r, (theorist, spellskite, p1_bear, p2_bear)) = table(|s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                s.add_real_card(P2, "Spellskite", Zone::Battlefield, db()),
                s.add_creature(P1, "P1 Bear", 2, 2).id(),
                s.add_creature(P2, "P2 Bear", 2, 2).id(),
            )
        });
        cast_and_resolve(&mut r, theorist, &[]);
        let picks: &[ObjectId] = if both {
            &[p1_bear, p2_bear]
        } else {
            &[p1_bear]
        };
        activate_loyalty(&mut r, theorist, -2, picks);
        let ability = r.state().stack[0].id;
        assert_eq!(object_targets(&r, ability), picks);

        let change = activate_spellskite(&mut r, P2, spellskite, ability);
        assert_eq!(
            resolve_top_entry(&mut r, change),
            StackResolutionOutcome::Resolved
        );
        let expected: &[ObjectId] = if both {
            &[p1_bear, spellskite]
        } else {
            &[spellskite]
        };
        assert_eq!(object_targets(&r, ability), expected);
        assert_eq!(
            resolve_top_entry(&mut r, ability),
            StackResolutionOutcome::Resolved
        );
        assert_eq!(zone_of(&r, spellskite), Zone::Hand);
        assert_eq!(zone_of(&r, p2_bear), Zone::Battlefield);
        assert_eq!(
            zone_of(&r, p1_bear),
            if both { Zone::Hand } else { Zone::Battlefield }
        );
    }
}

/// Four players. P0 attacks with Marching Duodrone ("Whenever this creature attacks, each player
/// creates a Treasure token."), and in the second main phase The Theorist's ability targets P1's and
/// P2's Treasures and nothing of P3's. P3 answers with Spellskite and is asked which target changes.
/// Returns the runner, the ability, Spellskite, and P1's and P2's Treasures.
fn spellskite_between_two_treasures() -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
    let (mut r, (theorist, duodrone, spellskite)) =
        table_of(GameScenario::new_n_player(4, 42), &[P0, P1, P2, P3], |s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                s.add_real_card(P0, "Marching Duodrone", Zone::Battlefield, db()),
                s.add_real_card(P3, "Spellskite", Zone::Battlefield, db()),
            )
        });
    cast_and_resolve(&mut r, theorist, &[]);
    drive_until(&mut r, "declare attackers", |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 } if r.state().phase != Phase::PreCombatMain
        ) || matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    r.act(GameAction::DeclareAttackers {
        attacks: vec![(duodrone, AttackTarget::Player(P1))],
        bands: vec![],
    })
    .expect("attack P1");
    drive_until(&mut r, "second main phase", |r| {
        r.state().phase == Phase::PostCombatMain
            && matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 })
    });
    let treasures = on_battlefield(&r, "Treasure Token");
    assert_eq!(treasures.len(), 4, "one Treasure for each player");
    let of = |player| {
        *treasures
            .iter()
            .find(|&&id| controller(&r, id) == player)
            .expect("the player's Treasure")
    };
    let [p1_treasure, p2_treasure] = [of(P1), of(P2)];

    activate_loyalty(&mut r, theorist, -2, &[p1_treasure, p2_treasure]);
    let ability = r.state().stack[0].id;
    assert_eq!(object_targets(&r, ability), [p1_treasure, p2_treasure]);
    activate_spellskite(&mut r, P3, spellskite, ability);
    to_replacement_choice(&mut r, P3, spellskite);
    (r, ability, spellskite, [p1_treasure, p2_treasure])
}

/// "Change a target of target spell or ability to this creature": P3 has no target of the ability
/// yet, so either Treasure can become Spellskite with one target left for each opponent. P3 chooses
/// which one as the ability resolves (CR 115.7b, CR 608.2d), also after the game was saved and
/// loaded. The Theorist returns Spellskite and the other Treasure, and the chosen one stays.
#[test]
fn spellskites_controller_chooses_which_treasure_it_replaces() {
    for load in [false, true] {
        for chosen in [0, 1] {
            let (mut r, ability, spellskite, treasures) = spellskite_between_two_treasures();
            if load {
                r = reloaded(&r);
            }
            assert_eq!(
                offered_new_targets(&r),
                vec![vec![TargetRef::Object(spellskite)]; 2],
                "either target can change to Spellskite"
            );
            r.act(change_to(spellskite, &[chosen], 2))
                .expect("P3 may choose either Treasure");
            let mut expected = treasures;
            expected[chosen] = spellskite;
            assert_eq!(object_targets(&r, ability), expected);
            assert_eq!(
                resolve_top_entry(&mut r, ability),
                StackResolutionOutcome::Resolved
            );
            assert_eq!(zone_of(&r, spellskite), Zone::Hand);
            let left = on_battlefield(&r, "Treasure Token");
            assert!(left.contains(&treasures[chosen]), "P3 chose to replace it");
            assert!(
                !left.contains(&treasures[1 - chosen]),
                "still the ability's target"
            );
            assert_eq!(left.len(), 3);
        }
    }
}

/// Older versions saved Spellskite's "Change a target of" with the scope of "Change the target of"
/// (CR 115.7a). A game they saved with the ability already on the stack loads with Spellskite's own
/// wording: P1 is asked which one of the three targets changes.
#[test]
fn spellskites_ability_saved_by_an_older_version_still_changes_one_target() {
    let (mut r, (crow, seeds, spellskite)) = table(|s| {
        (
            s.add_real_card(P0, "Storm Crow", Zone::Battlefield, db()),
            s.add_real_card(P0, "Seeds of Strength", Zone::Hand, db()),
            s.add_real_card(P1, "Spellskite", Zone::Battlefield, db()),
        )
    });
    cast_and_announce(&mut r, seeds, &[crow]);
    activate_spellskite(&mut r, P1, spellskite, seeds);
    let saved = serde_json::to_string(&PersistedGameState::capture(r.state().clone()));
    let saved = saved.expect("save");
    let older = saved.replace(
        r#""scope":{"type":"OneOf"}"#,
        r#""scope":{"type":"Single"}"#,
    );
    assert_ne!(older, saved, "the saved ability has a scope to age");
    let mut r = loaded(serde_json::from_str(&older).expect("the saved game is JSON"));

    to_replacement_choice(&mut r, P1, spellskite);
    r.act(change_to(spellskite, &[1], 3))
        .expect("one of the three targets");
    let seeds_entry = r.state().stack.iter().find(|entry| entry.id == seeds);
    assert_eq!(
        declared_targets_in_chain(
            seeds_entry
                .and_then(|entry| entry.ability())
                .expect("Seeds")
        ),
        [crow, spellskite, crow].map(TargetRef::Object)
    );
}

/// Exactly one target changes to Spellskite (CR 115.7b), so P3 can't keep both Treasures, replace
/// both, choose something else or leave a target out. The two answers left are the ones the AI is
/// given.
#[test]
fn spellskite_replaces_exactly_one_treasure() {
    let (mut r, _, spellskite, treasures) = spellskite_between_two_treasures();
    for refused in [
        change_to(spellskite, &[], 2),
        change_to(spellskite, &[0, 1], 2),
        change_to(spellskite, &[0], 1),
        change_to(treasures[1], &[0], 2),
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(spellskite)),
        },
    ] {
        let before = r.state().waiting_for.clone();
        assert!(r.act(refused.clone()).is_err(), "{refused:?}");
        assert_eq!(r.state().waiting_for, before, "the choice is still open");
    }
    let answers: Vec<GameAction> = legal_actions(r.state())
        .into_iter()
        .filter(|action| matches!(action, GameAction::RetargetSpell { .. }))
        .collect();
    assert_eq!(answers.len(), 2, "{answers:?}");
    for position in [0, 1] {
        assert!(answers.contains(&change_to(spellskite, &[position], 2)));
    }
    for answer in answers {
        reloaded(&r).act(answer).expect("the AI's answer is legal");
    }
}

/// P1 concedes while P3 is choosing. P1's Treasure leaves the game (CR 800.4a), and the target that
/// was it may still change to Spellskite, as may P2's. P3 is asked again and saves P2's Treasure.
/// When P3 concedes instead, Spellskite and its ability leave with P3 and nothing changes.
#[test]
fn conceding_during_spellskites_choice_asks_again() {
    let (mut r, ability, spellskite, [_, p2_treasure]) = spellskite_between_two_treasures();
    r.act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    to_replacement_choice(&mut r, P3, spellskite);
    assert_eq!(
        offered_new_targets(&r),
        vec![vec![TargetRef::Object(spellskite)]; 2]
    );
    r.act(change_to(spellskite, &[1], 2))
        .expect("replace P2's Treasure");
    assert_eq!(
        resolve_top_entry(&mut r, ability),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, spellskite), Zone::Hand);
    assert!(on_battlefield(&r, "Treasure Token").contains(&p2_treasure));

    let (mut r, ability, _, treasures) = spellskite_between_two_treasures();
    r.act(GameAction::Concede { player_id: P3 })
        .expect("P3 concedes");
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(object_targets(&r, ability), treasures);
}

/// "Destroy target artifact." and "Kolaghan's Command deals 2 damage to any target." The two modes
/// have a target each, and Spellskite may take the place of either (CR 115.7b), a player's included,
/// but not of a target that is Spellskite already (CR 115.7a: a target changes to another one). With
/// one target left to change, P1 is not asked.
#[test]
fn spellskite_replaces_a_target_of_either_mode() {
    let board = || {
        table(|s| {
            (
                s.add_real_card(P0, "Kolaghan's Command", Zone::Hand, db()),
                s.add_real_card(P1, "Spellskite", Zone::Battlefield, db()),
                s.add_artifact_from_oracle(P1, "P1 Trinket", "").id(),
            )
        })
    };
    let chain_targets = |r: &GameRunner, id: ObjectId| {
        let entry = r.state().stack.iter().find(|entry| entry.id == id);
        let first = entry.and_then(|entry| entry.ability()).expect("the spell");
        let second = first.sub_ability.as_ref().expect("the second mode");
        [first.targets.clone(), second.targets.clone()].concat()
    };
    for chosen in [0, 1] {
        let (mut r, (command, spellskite, trinket)) = board();
        r.cast(command)
            .modes(&[2, 3])
            .target_object(trinket)
            .target_player(P2)
            .commit();
        let announced = [TargetRef::Object(trinket), TargetRef::Player(P2)];
        assert_eq!(chain_targets(&r, command), announced);
        activate_spellskite(&mut r, P1, spellskite, command);
        to_replacement_choice(&mut r, P1, spellskite);
        r.act(change_to(spellskite, &[chosen], 2))
            .expect("either mode's target");
        let mut expected = announced;
        expected[chosen] = TargetRef::Object(spellskite);
        assert_eq!(chain_targets(&r, command), expected);
        assert_eq!(
            resolve_top_entry(&mut r, command),
            StackResolutionOutcome::Resolved
        );
        let (artifact, life) = if chosen == 0 {
            (Zone::Battlefield, 18)
        } else {
            (Zone::Graveyard, 20)
        };
        assert_eq!(zone_of(&r, trinket), artifact);
        assert_eq!(r.state().players[2].life, life);
        // CR 120.6: 2 damage is not lethal to a creature with toughness 4.
        let survives = chosen == 1;
        assert_eq!(zone_of(&r, spellskite) == Zone::Battlefield, survives);
    }

    let (mut r, (command, spellskite, _)) = board();
    r.cast(command)
        .modes(&[2, 3])
        .target_object(spellskite)
        .target_player(P2)
        .commit();
    let change = activate_spellskite(&mut r, P1, spellskite, command);
    assert_eq!(
        resolve_top_entry(&mut r, change),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(
        chain_targets(&r, command),
        [TargetRef::Object(spellskite), TargetRef::Object(spellskite)],
        "the damage was the one target left to change"
    );
    settle(&mut r, &[]);
    assert_eq!(r.state().players[2].life, 20);
    assert_eq!(zone_of(&r, spellskite), Zone::Graveyard);
}

/// P0 casts Seeds of Strength ("Target creature gets +1/+1 until end of turn." three times) with its
/// Storm Crow as every target. `changer` finds the spell and changes one of the three targets to
/// itself: P1 chooses which one, that one changes and the other two stay (CR 115.7b). The change is
/// `changer`'s effect, also after the game was saved and loaded, so the finished instruction names
/// `changer` as its source and not Seeds of Strength.
fn changes_the_chosen_target_of_seeds_of_strength(
    setup: impl Fn(&mut GameScenario) -> ObjectId,
    ask: impl Fn(&mut GameRunner, ObjectId, ObjectId),
) {
    for load in [false, true] {
        for chosen in 0..3 {
            let (mut r, (crow, seeds, changer)) = table(|s| {
                (
                    s.add_real_card(P0, "Storm Crow", Zone::Battlefield, db()),
                    s.add_real_card(P0, "Seeds of Strength", Zone::Hand, db()),
                    setup(s),
                )
            });
            cast_and_announce(&mut r, seeds, &[crow]);
            let targets = |r: &GameRunner| {
                let entry = r.state().stack.iter().find(|entry| entry.id == seeds);
                declared_targets_in_chain(entry.and_then(|entry| entry.ability()).expect("Seeds"))
            };
            let mut expected = [crow; 3].map(TargetRef::Object);
            assert_eq!(targets(&r), expected);

            ask(&mut r, changer, seeds);
            to_replacement_choice(&mut r, P1, changer);
            if load {
                r = reloaded(&r);
            }
            let answered = r
                .act(change_to(changer, &[chosen], 3))
                .expect("any of the three targets");
            expected[chosen] = TargetRef::Object(changer);
            assert_eq!(targets(&r), expected);
            assert_eq!(retarget_sources(&answered.events), [changer]);

            let [crow_before, changer_before] = [crow, changer].map(|id| power_toughness(&r, id));
            assert_eq!(
                resolve_top_entry(&mut r, seeds),
                StackResolutionOutcome::Resolved
            );
            assert_eq!(
                power_toughness(&r, crow),
                (crow_before.0 + 2, crow_before.1 + 2)
            );
            assert_eq!(
                power_toughness(&r, changer),
                (changer_before.0 + 1, changer_before.1 + 1)
            );
        }
    }
}

/// "{U/P}: Change a target of target spell or ability to this creature."
#[test]
fn spellskite_changes_the_chosen_target_of_seeds_of_strength() {
    changes_the_chosen_target_of_seeds_of_strength(
        |s| s.add_real_card(P1, "Spellskite", Zone::Battlefield, db()),
        |r, spellskite, seeds| {
            activate_spellskite(r, P1, spellskite, seeds);
        },
    );
}

/// "Flash. When this creature enters, you may change a target of target spell or ability to this
/// creature."
#[test]
fn mizzium_meddler_changes_the_chosen_target_of_seeds_of_strength() {
    changes_the_chosen_target_of_seeds_of_strength(
        |s| {
            s.with_mana_pool(
                P1,
                vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 3],
            );
            s.add_real_card(P1, "Mizzium Meddler", Zone::Hand, db())
        },
        |r, meddler, seeds| {
            pass_to(r, P1);
            r.cast(meddler).commit();
            for _ in 0..12 {
                match r.state().waiting_for {
                    WaitingFor::Priority { .. } => {
                        r.pass_holding_team().expect("pass");
                    }
                    WaitingFor::TriggerTargetSelection { .. } => {
                        r.act(GameAction::ChooseTarget {
                            target: Some(TargetRef::Object(seeds)),
                        })
                        .expect("target Seeds of Strength");
                    }
                    WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                        r.act(GameAction::DecideOptionalEffect { accept: true })
                            .expect("change a target");
                    }
                    _ => break,
                }
            }
        },
    );
}

/// P0 targets one of P2's two Grizzly Bears. P1 answers with Deflecting Swat ("You may choose new
/// targets for target spell or ability."), or with Bolt Bend ("Change the target of target spell or
/// ability with a single target."), and both offer P1's own Grizzly Bears as well as P2's other one.
/// While P1 is choosing, P2 concedes (CR 104.3a). P2's creatures leave with it (CR 800.4a), and P1
/// is P0's one remaining opponent, so the choice now offers exactly P1's Grizzly Bears. P1 chooses
/// it and The Theorist returns it.
#[test]
fn conceding_during_the_choice_of_new_targets_offers_the_remaining_opponents_creature() {
    for (name, red) in [("Deflecting Swat", 3), ("Bolt Bend", 4)] {
        let (mut r, (theorist, answer, p0_bear, p1_bears, p2_bears, p2_second)) = table(|s| {
            (
                s.add_real_card(P0, THEORIST, Zone::Hand, db()),
                add_answer(s, P1, name, red),
                s.add_creature(P0, "P0 Bear", 2, 2).id(),
                s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
                s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
                s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
            )
        });
        cast_and_resolve(&mut r, theorist, &[]);
        activate_loyalty(&mut r, theorist, -2, &[p2_bears]);
        let ability = r.state().stack[0].id;
        answer_to_target_choice(&mut r, P1, answer, ability);
        let mut before = offered_new_targets(&r).remove(0);
        before.retain(|target| *target != TargetRef::Object(p2_bears));
        assert_eq!(
            before,
            sorted([p1_bears, p2_second].map(TargetRef::Object)),
            "{name}: another creature of either opponent"
        );

        r.act(GameAction::Concede { player_id: P2 })
            .expect("P2 concedes");
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::RetargetChoice { player: P1, .. }
            ),
            "{name}: P1 is still choosing, got {:?}",
            r.state().waiting_for
        );
        assert_eq!(
            offered_new_targets(&r),
            vec![vec![TargetRef::Object(p1_bears)]],
            "{name}"
        );
        let chosen = r
            .act(GameAction::RetargetSpell {
                new_targets: vec![Some(TargetRef::Object(p1_bears))],
            })
            .expect("P1's Grizzly Bears is a legal new target");
        assert_eq!(retarget_sources(&chosen.events), [answer], "{name}");
        assert_eq!(object_targets(&r, ability), vec![p1_bears], "{name}");
        assert_eq!(zone_of(&r, answer), Zone::Graveyard, "{name} has resolved");
        assert_eq!(
            resolve_top_entry(&mut r, ability),
            StackResolutionOutcome::Resolved
        );
        assert_eq!(zone_of(&r, p1_bears), Zone::Hand, "{name}");
        assert_eq!(zone_of(&r, p0_bear), Zone::Battlefield, "{name}");
    }
}

/// "For each opponent, gain control of target permanent that player controls." P0 targets an Island
/// of each opponent, and P1, who also controls a Forest, casts Deflecting Swat. Each target may
/// change to any of the three lands, because the other target can change too (CR 115.7e). P2 concedes
/// while P1 is choosing. The Forest can still replace P1's Island, but not P2's: P1 would have two
/// targets whatever the other one changes to.
#[test]
fn conceding_during_the_choice_of_new_targets_offers_only_targets_that_can_be_confirmed() {
    let (mut r, (thievery, swat, p1_island, p1_forest, p2_island)) = table(|s| {
        (
            s.add_real_card(P0, "Blatant Thievery", Zone::Hand, db()),
            add_answer(s, P1, "Deflecting Swat", 3),
            s.add_basic_land(P1, ManaColor::Blue),
            s.add_basic_land(P1, ManaColor::Green),
            s.add_basic_land(P2, ManaColor::Blue),
        )
    });
    cast_and_announce(&mut r, thievery, &[p1_island, p2_island]);
    assert_eq!(object_targets(&r, thievery), [p1_island, p2_island]);
    answer_to_target_choice(&mut r, P1, swat, thievery);
    assert_eq!(
        offered_new_targets(&r),
        vec![sorted([p1_island, p1_forest, p2_island].map(TargetRef::Object)); 2]
    );

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(
        offered_new_targets(&r),
        vec![
            sorted([p1_island, p1_forest].map(TargetRef::Object)),
            vec![]
        ],
        "nothing can replace P2's Island"
    );
    let before = r.state().waiting_for.clone();
    assert!(
        r.act(change_to(p1_forest, &[1], 2)).is_err(),
        "P1 would have two targets"
    );
    assert_eq!(r.state().waiting_for, before, "the choice is still open");
    r.act(change_to(p1_forest, &[0], 2))
        .expect("the Forest replaces P1's Island");
    assert_eq!(
        resolve_top_entry(&mut r, thievery),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(controller(&r, p1_forest), P0);
    assert_eq!(controller(&r, p1_island), P1);
}

/// P2 answers The Theorist's ability with Alexi's Cloak ("Flash. Enchant creature. Enchanted creature
/// has shroud.") on P1's creature, so the ability can't target it (CR 702.18a). P2 concedes while P1
/// chooses new targets, the Aura leaves the game with P2 (CR 800.4a), and the creature has become a
/// legal new target.
#[test]
fn conceding_during_the_choice_of_new_targets_offers_what_the_departure_made_legal() {
    let (mut r, (theorist, swat, cloak, p1_bears, p2_bears, p2_second)) = table(|s| {
        s.with_mana_pool(
            P2,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 2],
        );
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_answer(s, P1, "Deflecting Swat", 3),
            s.add_real_card(P2, "Alexi's Cloak", Zone::Hand, db()),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bears]);
    let ability = r.state().stack[0].id;
    pass_to(&mut r, P2);
    r.cast(cloak).target_object(p1_bears).commit();
    assert_eq!(
        resolve_top_entry(&mut r, cloak),
        StackResolutionOutcome::Resolved
    );
    answer_to_target_choice(&mut r, P1, swat, ability);
    assert!(
        !offered_new_targets(&r)[0].contains(&TargetRef::Object(p1_bears)),
        "the enchanted creature has shroud"
    );

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(
        offered_new_targets(&r),
        vec![vec![TargetRef::Object(p1_bears)]]
    );
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(p1_bears))],
    })
    .expect("the creature lost shroud with the Aura");
    assert_eq!(
        resolve_top_entry(&mut r, ability),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p1_bears), Zone::Hand);
    assert_eq!(zone_of(&r, p2_second), Zone::Exile);
}

/// P2 concedes while P1 chooses new targets, and no artifact or creature of an opponent of P0 is
/// left. There is nothing to change the target to, so it stays as it is (CR 115.7d) and Deflecting
/// Swat finishes resolving. The ability's one target is gone, so it doesn't resolve (CR 608.2b), and
/// the game goes on between P0 and P1.
#[test]
fn conceding_during_the_choice_of_new_targets_ends_it_when_nothing_is_left_to_choose() {
    let (mut r, (theorist, swat, p0_bear, p2_bears)) = table(|s| {
        s.add_creature(P2, "P2 Other Bear", 2, 2);
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_answer(s, P1, "Deflecting Swat", 3),
            s.add_creature(P0, "P0 Bear", 2, 2).id(),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bears]);
    let ability = r.state().stack[0].id;
    answer_to_target_choice(&mut r, P1, swat, ability);

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "no target can be chosen: {:?}",
        r.state().waiting_for
    );
    assert_eq!(zone_of(&r, swat), Zone::Graveyard, "Swat has resolved");
    assert_eq!(r.state().stack.len(), 1);
    assert_eq!(
        resolve_top_entry(&mut r, ability),
        StackResolutionOutcome::AllTargetsIllegal
    );
    assert_eq!(zone_of(&r, p0_bear), Zone::Battlefield);
    to_next_main_of(&mut r, P1);
}

/// "Change the target of target spell with a single target. You lose life equal to that spell's mana
/// value." P1 casts Imp's Mischief at P0's Unsummon, and P2 concedes with the last creatures
/// Unsummon could have been moved to. The target stays unchanged and the rest of Imp's Mischief is
/// still followed (CR 608.2c): P1 loses 1 life.
#[test]
fn conceding_during_the_choice_of_a_new_target_still_finishes_the_spells_instructions() {
    let (mut r, (unsummon, mischief, p2_bear)) = table(|s| {
        s.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 2],
        );
        s.add_creature(P2, "P2 Other Bear", 2, 2);
        (
            s.add_real_card(P0, "Unsummon", Zone::Hand, db()),
            s.add_real_card(P1, "Imp's Mischief", Zone::Hand, db()),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
        )
    });
    cast_and_announce(&mut r, unsummon, &[p2_bear]);
    answer_to_target_choice(&mut r, P1, mischief, unsummon);
    assert_eq!(r.state().players[1].life, 20);

    let conceded = r
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(retarget_sources(&conceded.events), [mischief]);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "no target can be chosen: {:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().players[1].life, 19, "Unsummon's mana value is 1");
    assert_eq!(zone_of(&r, mischief), Zone::Graveyard);
    assert_eq!(
        resolve_top_entry(&mut r, unsummon),
        StackResolutionOutcome::AllTargetsIllegal
    );
}

/// P1 answers P0's spell or ability, and P2 takes the answer with Commandeer ("Gain control of target
/// noncreature spell. You may choose new targets for it.") but concedes while choosing the new
/// targets. The effect that gave P2 control ends (CR 800.4a), so the answer is P1's again and "you"
/// is P1 (CR 109.5): P1 is asked instead, among what P2's departure left, and follows the rest of
/// the answer's instructions. Imp's Mischief then costs P1 1 life for Unsummon.
#[test]
fn the_choice_of_new_targets_returns_with_its_spell() {
    for (answer_name, mana, color, life) in [
        ("Deflecting Swat", 3, ManaType::Red, 20),
        ("Imp's Mischief", 2, ManaType::Black, 19),
    ] {
        let (mut r, (unsummon, answer, commandeer, p1_bear, p2_bear)) = table(|s| {
            let of = |color, count| vec![ManaUnit::new(color, ObjectId(0), false, vec![]); count];
            s.with_mana_pool(P1, of(color, mana));
            s.with_mana_pool(P2, of(ManaType::Blue, 7));
            s.add_creature(P2, "P2 Other Bear", 2, 2);
            (
                s.add_real_card(P0, "Unsummon", Zone::Hand, db()),
                s.add_real_card(P1, answer_name, Zone::Hand, db()),
                s.add_real_card(P2, "Commandeer", Zone::Hand, db()),
                s.add_creature(P1, "P1 Bear", 2, 2).id(),
                s.add_creature(P2, "P2 Bear", 2, 2).id(),
            )
        });
        cast_and_announce(&mut r, unsummon, &[p2_bear]);
        pass_to(&mut r, P1);
        r.cast(answer).target_object(unsummon).commit();
        pass_to(&mut r, P2);
        r.cast(commandeer).target_object(answer).commit();
        for _ in 0..20 {
            match r.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    r.pass_holding_team().expect("pass");
                }
                // Commandeer's own choice is declined and Deflecting Swat's is taken.
                WaitingFor::OptionalEffectChoice { player: P2, .. } => {
                    let accept = zone_of(&r, commandeer) == Zone::Graveyard;
                    r.act(GameAction::DecideOptionalEffect { accept })
                        .expect("P2 decides");
                }
                _ => break,
            }
        }
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::RetargetChoice { player: P2, .. }
            ),
            "{answer_name}: P2 chooses, got {:?}",
            r.state().waiting_for
        );

        r.act(GameAction::Concede { player_id: P2 })
            .expect("P2 concedes");
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::RetargetChoice { player: P1, .. }
            ),
            "{answer_name}: the choice is P1's now, got {:?}",
            r.state().waiting_for
        );
        assert_eq!(
            offered_new_targets(&r),
            [[TargetRef::Object(p1_bear)]],
            "{answer_name}: the only creature left"
        );
        r.act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Object(p1_bear))],
        })
        .expect("P1's own creature");
        assert_eq!(r.state().players[1].life, life, "{answer_name}");
        assert_eq!(zone_of(&r, answer), Zone::Graveyard);
        assert_eq!(
            resolve_top_entry(&mut r, unsummon),
            StackResolutionOutcome::Resolved
        );
        assert_eq!(zone_of(&r, p1_bear), Zone::Hand, "{answer_name}");
        to_next_main_of(&mut r, P1);
    }
}

/// P1 concedes while choosing new targets for P0's Unsummon. P1's spell leaves the game with P1
/// (CR 800.4a), so nothing is chosen, and P1 is asked for nothing more: Imp's Mischief has only P1's
/// life left to take, and Wild Ricochet ("You may choose new targets for target instant or sorcery
/// spell. Then copy that spell. You may choose new targets for the copy.") puts no copy on the stack
/// for a player who has left (CR 800.4b). Unsummon keeps its target and resolves, and the game goes
/// on between P0 and P2.
#[test]
fn the_choosing_player_conceding_leaves_the_spell_unchanged() {
    for (answer_name, mana, color) in [
        ("Imp's Mischief", 2, ManaType::Black),
        ("Wild Ricochet", 4, ManaType::Red),
    ] {
        let (mut r, (unsummon, answer, p2_bear)) = table(|s| {
            s.with_mana_pool(
                P1,
                vec![ManaUnit::new(color, ObjectId(0), false, vec![]); mana],
            );
            s.add_creature(P2, "P2 Other Bear", 2, 2);
            (
                s.add_real_card(P0, "Unsummon", Zone::Hand, db()),
                s.add_real_card(P1, answer_name, Zone::Hand, db()),
                s.add_creature(P2, "P2 Bear", 2, 2).id(),
            )
        });
        cast_and_announce(&mut r, unsummon, &[p2_bear]);
        answer_to_target_choice(&mut r, P1, answer, unsummon);

        let conceded = r
            .act(GameAction::Concede { player_id: P1 })
            .expect("P1 concedes");
        assert_eq!(
            retarget_sources(&conceded.events),
            [answer],
            "{answer_name}"
        );
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { player } if player != P1),
            "{answer_name}: the choice is over: {:?}",
            r.state().waiting_for
        );
        assert_eq!(r.state().stack.len(), 1, "{answer_name}: only Unsummon");
        assert_eq!(object_targets(&r, unsummon), [p2_bear]);
        assert!(
            r.state().resolution_stack.is_empty(),
            "{answer_name}: nothing is left to follow"
        );
        assert_eq!(
            resolve_top_entry(&mut r, unsummon),
            StackResolutionOutcome::Resolved
        );
        assert_eq!(zone_of(&r, p2_bear), Zone::Hand, "{answer_name}");
        to_next_main_of(&mut r, P2);
    }
}

/// P1 casts Return the Favor with both of its modes on P0's ability: "Copy target instant spell,
/// sorcery spell, activated ability, or triggered ability. You may choose new targets for the copy."
/// and "Change the target of target spell or ability with a single target." P1 concedes while
/// choosing the copy's targets. Return the Favor and the copy leave with P1 (CR 800.4a), nobody is
/// asked to change the ability's target, and it returns the creature it was announced for.
#[test]
fn the_copier_conceding_does_not_leave_its_second_mode_waiting() {
    let (mut r, (theorist, favor, p2_bears, p2_second)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_answer(s, P1, "Return the Favor", 4),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bears]);
    let ability = r.state().stack[0].id;
    pass_to(&mut r, P1);
    r.cast(favor)
        .modes(&[0, 1])
        .target_objects(&[ability, ability])
        .commit();
    drive_until(&mut r, "the copy's target choice", |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::CopyRetarget { player: P1, .. }
        )
    });

    r.act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player != P1),
        "nobody is left to choose: {:?}",
        r.state().waiting_for
    );
    assert_eq!(r.state().stack.len(), 1, "only the original ability");
    assert!(
        r.state().resolution_stack.is_empty() && r.state().resolving_stack_entry.is_none(),
        "Return the Favor has finished before anyone has priority (CR 117.2e)"
    );
    assert_eq!(
        resolve_top_entry(&mut r, ability),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p2_bears), Zone::Hand);
    assert_eq!(zone_of(&r, p2_second), Zone::Battlefield);
    to_next_main_of(&mut r, P2);
}

/// P1's Return the Favor has both modes on P0's ability again, but P2 takes it with Commandeer and
/// concedes while choosing the copy's targets. The copy leaves with P2 and Return the Favor is P1's
/// again (CR 800.4a), so its second mode is P1's to follow (CR 109.5): P1 moves the ability from one
/// of its Grizzly Bears to the other, and The Theorist returns that one.
#[test]
fn the_copiers_second_mode_returns_with_its_spell() {
    let (mut r, (theorist, favor, commandeer, first, second)) = table(|s| {
        s.with_mana_pool(
            P2,
            vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 7],
        );
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_answer(s, P1, "Return the Favor", 4),
            s.add_real_card(P2, "Commandeer", Zone::Hand, db()),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[first]);
    let ability = r.state().stack[0].id;
    pass_to(&mut r, P1);
    r.cast(favor)
        .modes(&[0, 1])
        .target_objects(&[ability, ability])
        .commit();
    pass_to(&mut r, P2);
    r.cast(commandeer).target_object(favor).commit();
    for _ in 0..20 {
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::OptionalEffectChoice { player: P2, .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("Return the Favor keeps its targets");
            }
            _ => break,
        }
    }
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CopyRetarget { player: P2, .. }
        ),
        "the copy is P2's, got {:?}",
        r.state().waiting_for
    );

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::RetargetChoice { player: P1, .. }
        ),
        "the second mode is P1's now, got {:?}",
        r.state().waiting_for
    );
    assert!(offered_new_targets(&r)[0].contains(&TargetRef::Object(second)));
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(second))],
    })
    .expect("P1's other Grizzly Bears");
    assert_eq!(zone_of(&r, favor), Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 1, "the copy left with P2");
    assert_eq!(
        resolve_top_entry(&mut r, ability),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, second), Zone::Hand);
    assert_eq!(zone_of(&r, first), Zone::Battlefield);
    to_next_main_of(&mut r, P1);
}

/// P1 answers P0's Unsummon with Venser, Fervent Forger ("When Venser enters, choose one — • Copy
/// target instant or sorcery spell an opponent controls twice. You may choose new targets for the
/// copies.") and concedes while choosing the first copy's target. Venser's ability and the copy
/// leave with P1 and the second copy is never made (CR 800.4a, CR 800.4d): the resolution is over
/// when P0, whose turn it is, gets priority (CR 117.2e, CR 117.3b), and Unsummon keeps its target.
#[test]
fn the_copier_conceding_makes_no_further_copies() {
    let (mut r, (unsummon, venser, p2_bear)) = table(|s| {
        s.add_creature(P2, "P2 Other Bear", 2, 2);
        (
            s.add_real_card(P0, "Unsummon", Zone::Hand, db()),
            add_answer(s, P1, "Venser, Fervent Forger", 6),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
        )
    });
    cast_and_announce(&mut r, unsummon, &[p2_bear]);
    pass_to(&mut r, P1);
    r.cast(venser).commit();
    for _ in 0..20 {
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::AbilityModeChoice { player: P1, .. } => {
                r.act(GameAction::SelectModes { indices: vec![0] })
                    .expect("copy Unsummon twice");
            }
            WaitingFor::TriggerTargetSelection { player: P1, .. } => {
                r.act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(unsummon)),
                })
                .expect("target Unsummon");
            }
            _ => break,
        }
    }
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CopyRetarget { player: P1, .. }
        ),
        "the first copy's target, got {:?}",
        r.state().waiting_for
    );

    r.act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes");
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player: P0 }),
        "the active player gets priority: {:?}",
        r.state().waiting_for
    );
    assert!(
        r.state().resolution_stack.is_empty() && r.state().resolving_stack_entry.is_none(),
        "the ability has finished"
    );
    assert_eq!(r.state().stack.len(), 1, "only Unsummon, no copy");
    assert_eq!(
        resolve_top_entry(&mut r, unsummon),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p2_bear), Zone::Hand);
    to_next_main_of(&mut r, P2);
}

/// P0 concedes while P1 chooses new targets for P0's ability. The ability ceases to exist with its
/// controller (CR 800.4a), so there is nothing left to choose targets for: Deflecting Swat finishes
/// resolving, no creature moves, and the game goes on between P1 and P2.
#[test]
fn the_abilitys_controller_conceding_ends_the_choice_of_new_targets() {
    let (mut r, (theorist, swat, p1_bear, p2_bears, p2_second)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_answer(s, P1, "Deflecting Swat", 3),
            s.add_creature(P1, "P1 Bear", 2, 2).id(),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
            s.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bears]);
    let ability = r.state().stack[0].id;
    answer_to_target_choice(&mut r, P1, swat, ability);

    let conceded = r
        .act(GameAction::Concede { player_id: P0 })
        .expect("P0 concedes");
    assert_eq!(retarget_sources(&conceded.events), [swat]);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { player } if player != P0),
        "the choice is over: {:?}",
        r.state().waiting_for
    );
    assert!(r.state().stack.is_empty());
    assert_eq!(zone_of(&r, swat), Zone::Graveyard);
    for kept in [p1_bear, p2_bears, p2_second] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
    to_next_main_of(&mut r, P1);
}

/// P2 concedes while P1 chooses a new target for P0's Unsummon, and P2's own Lightning Bolt was
/// under it on the stack. The Bolt leaves with P2 (CR 800.4a), Unsummon is still the spell being
/// changed, and P1's answer moves it to P0's creature.
#[test]
fn the_choice_of_new_targets_follows_its_spell_when_the_stack_below_it_leaves() {
    let (mut r, (unsummon, bolt, swat, p0_bear, p2_bear)) = table(|s| {
        s.with_mana_pool(
            P2,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
        );
        (
            s.add_real_card(P0, "Unsummon", Zone::Hand, db()),
            s.add_real_card(P2, "Lightning Bolt", Zone::Hand, db()),
            add_answer(s, P1, "Deflecting Swat", 3),
            s.add_creature(P0, "P0 Bear", 2, 2).id(),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
        )
    });
    pass_to(&mut r, P2);
    r.cast(bolt).target_player(P0).commit();
    pass_to(&mut r, P0);
    cast_and_announce(&mut r, unsummon, &[p2_bear]);
    assert_eq!(
        r.state()
            .stack
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![bolt, unsummon]
    );
    answer_to_target_choice(&mut r, P1, swat, unsummon);

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(
        offered_new_targets(&r),
        vec![vec![TargetRef::Object(p0_bear)]]
    );
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(p0_bear))],
    })
    .expect("Unsummon is still the spell being changed");
    assert_eq!(object_targets(&r, unsummon), vec![p0_bear]);
    assert_eq!(
        resolve_top_entry(&mut r, unsummon),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p0_bear), Zone::Hand);
    assert_eq!(r.state().players[0].life, 20, "the Bolt never resolved");
}

/// The same departure while a copy's new targets are being chosen: P1 copies P0's ability, whose one
/// target is P2's creature, and P2 concedes. P0 is P1's one remaining opponent, so the copy's target
/// may only become P0's creature.
#[test]
fn conceding_during_a_copys_target_choice_offers_the_remaining_opponents_creature() {
    let (mut r, (theorist, favor, p0_bear, p1_bear, p2_bear, p2_other)) = table(|s| {
        (
            s.add_real_card(P0, THEORIST, Zone::Hand, db()),
            add_favor(s, P1),
            s.add_creature(P0, "P0 Bear", 2, 2).id(),
            s.add_creature(P1, "P1 Bear", 2, 2).id(),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
            s.add_creature(P2, "P2 Other Bear", 2, 2).id(),
        )
    });
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, -2, &[p2_bear]);
    let original = copy_to_target_choice(&mut r, P1, favor);
    assert!(offered_now(&r).contains(&TargetRef::Object(p2_other)));

    r.act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_eq!(offered_now(&r), vec![TargetRef::Object(p0_bear)]);
    assert_target_refused(&mut r, p1_bear);
    choose_target(&mut r, p0_bear);
    let copy = copy_above(&r, original, P1);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(zone_of(&r, p0_bear), Zone::Hand);
    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::AllTargetsIllegal
    );
    assert_eq!(zone_of(&r, p1_bear), Zone::Battlefield);
}

/// Cast Omega, resolve it, and choose `picks` as its enters trigger goes on the stack (CR 603.3d).
/// The trigger is left as the only object on the stack.
fn omega_trigger_on_stack(r: &mut GameRunner, omega: ObjectId, picks: &[ObjectId]) {
    cast_and_announce(r, omega, &[]);
    for _ in 0..20 {
        if matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            announce(r, picks).expect("the trigger's targets");
            return;
        }
        r.pass_holding_team().expect("pass");
    }
    panic!("omega_trigger_on_stack: the enters trigger never asked for targets");
}

fn stun_counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Stun)
        .copied()
        .unwrap_or(0)
}

/// The other printed wording of the fan-out, "for each opponent, tap up to one target nonland
/// permanent that opponent controls". P0's Omega targets P1's Grizzly Bears, and P1 copies the
/// trigger and keeps the target. P1 is not its own opponent in this free-for-all (CR 806.1), so the
/// copy's only target is illegal and the copy does not resolve (CR 608.2b): nothing is tapped or
/// stunned, and P1, whose Tropical Island would make X 1, gains no life.
#[test]
fn omega_copy_cannot_tap_its_own_controllers_permanent() {
    let (mut r, (t, favor, bears)) = table(|s| {
        (
            omega_cards(s),
            add_favor(s, P1),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    omega_trigger_on_stack(&mut r, t.omega, &[bears]);

    let (original, copy) = copy_keeping_targets(&mut r, P1, favor);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::AllTargetsIllegal,
        "the copy's only target is its own controller's"
    );
    assert!(!r.state().objects[&bears].tapped);
    assert_eq!(stun_counters(&r, bears), 0);
    assert_eq!(r.state().players[1].life, 20);

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert!(r.state().objects[&bears].tapped);
    assert_eq!(stun_counters(&r, bears), 2);
    assert_eq!(r.state().players[0].life, 22);
    assert_eq!(r.state().players[1].life, 20);
}

/// P0's Omega targets P1's Grizzly Bears and nothing of P2's, and P1 copies the trigger and chooses
/// P2's Bear. P0 and P2 are P1's opponents and neither has a target yet, so either's nonland
/// permanents may be chosen (CR 707.10c). Only the targets are asserted for the copy: its X is read
/// from the original trigger's controller today, a separate defect of copied triggered abilities.
#[test]
fn omega_copy_may_take_the_declined_opponents_seat() {
    let (mut r, (t, favor, bears)) = table(|s| {
        (
            omega_cards(s),
            add_favor(s, P1),
            s.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db()),
        )
    });
    omega_trigger_on_stack(&mut r, t.omega, &[bears]);

    let original = copy_to_target_choice(&mut r, P1, favor);
    assert_eq!(
        offered_now(&r),
        sorted([t.omega, t.my_bear, t.p2_bear, t.p2_trinket].map(TargetRef::Object))
    );
    choose_target(&mut r, t.p2_bear);
    let copy = copy_above(&r, original, P1);
    assert_eq!(
        resolve_top_entry(&mut r, copy),
        StackResolutionOutcome::Resolved
    );
    assert!(r.state().objects[&t.p2_bear].tapped);
    assert!(!r.state().objects[&bears].tapped);
    assert_eq!(stun_counters(&r, bears), 0);

    assert_eq!(
        resolve_top_entry(&mut r, original),
        StackResolutionOutcome::Resolved
    );
    assert!(r.state().objects[&bears].tapped);
    assert_eq!(stun_counters(&r, bears), 2);
    assert_eq!(r.state().players[0].life, 22);
}

/// "For each opponent, gain control of target permanent that player controls." P0 casts it on a
/// creature of P1 and one of P2, and P1 takes the spell with Commandeer ("Gain control of target
/// noncreature spell. You may choose new targets for it."). The spell's opponents are now P1's
/// (CR 109.5): each target may change to P0's creature or P2's and to nothing of P1's, with one
/// target for each of them at the end (CR 115.7e). P0's Slippery Bogle has hexproof, so P1's spell
/// can't target it (CR 702.11b).
#[test]
fn commandeered_blatant_thievery_takes_from_its_new_controllers_opponents() {
    let (mut r, (thievery, commandeer, p0_bear, p0_bogle, p1_bear, p1_other, p2_bear)) =
        table(|s| {
            s.with_mana_pool(
                P1,
                vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 7],
            );
            (
                s.add_real_card(P0, "Blatant Thievery", Zone::Hand, db()),
                s.add_real_card(P1, "Commandeer", Zone::Hand, db()),
                s.add_creature(P0, "P0 Bear", 2, 2).id(),
                s.add_real_card(P0, "Slippery Bogle", Zone::Battlefield, db()),
                s.add_creature(P1, "P1 Bear", 2, 2).id(),
                s.add_creature(P1, "P1 Other Bear", 2, 2).id(),
                s.add_creature(P2, "P2 Bear", 2, 2).id(),
            )
        });
    cast_and_announce(&mut r, thievery, &[p1_bear, p2_bear]);
    r.pass_holding_team().expect("pass to P1");
    r.cast(commandeer).target_object(thievery).commit();
    for _ in 0..20 {
        match r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::OptionalEffectChoice { player: P1, .. } => {
                r.act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("choose new targets");
            }
            _ => break,
        }
    }
    assert_eq!(controller(&r, thievery), P1, "Commandeer took the spell");
    match &r.state().waiting_for {
        WaitingFor::RetargetChoice {
            player,
            current_targets,
            legal_new_targets,
            ..
        } => {
            assert_eq!(*player, P1);
            assert_eq!(*current_targets, [p1_bear, p2_bear].map(TargetRef::Object));
            assert!(legal_new_targets.contains(&TargetRef::Object(p0_bear)));
            for illegal in [p0_bogle, p1_bear, p1_other] {
                assert!(
                    !legal_new_targets.contains(&TargetRef::Object(illegal)),
                    "{illegal:?} is offered"
                );
            }
        }
        o => panic!("expected the spell's new targets, got {o:?}"),
    }
    assert_eq!(
        offered_new_targets(&r),
        vec![sorted([p0_bear, p2_bear].map(TargetRef::Object)); 2],
        "each target may change to a creature of either opponent of P1"
    );
    assert!(
        r.act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Object(p2_bear)), None],
        })
        .is_err(),
        "P2's creature is already the target for P2"
    );
    r.act(GameAction::RetargetSpell {
        new_targets: vec![Some(TargetRef::Object(p0_bear)), None],
    })
    .expect("a legal final set of targets");
    settle(&mut r, &[]);
    for held in [p0_bear, p1_bear, p1_other, p2_bear] {
        assert_eq!(controller(&r, held), P1);
    }
}

/// "[+1]: Create a 1/1 blue Illusion creature token."
#[test]
fn theorist_plus_one_creates_a_blue_illusion() {
    let (mut r, theorist) = table(|s| s.add_real_card(P0, THEORIST, Zone::Hand, db()));
    cast_and_resolve(&mut r, theorist, &[]);
    activate_loyalty(&mut r, theorist, 1, &[]);
    settle(&mut r, &[]);
    assert_eq!(loyalty(&r, theorist), Some(4));
    let illusions = on_battlefield(&r, "Illusion Token");
    assert_eq!(illusions.len(), 1, "one token");
    let token = &r.state().objects[&illusions[0]];
    assert!(token.is_token);
    assert_eq!(token.controller, P0);
    assert_eq!(token.color, vec![ManaColor::Blue]);
    assert_eq!(token.card_types.subtypes, vec!["Illusion".to_string()]);
    assert!(is_a_creature(&r, illusions[0]));
    assert_eq!(power_toughness(&r, illusions[0]), (1, 1));
}

/// "[-6]: Draw three cards. Then put X +1/+1 counters on each creature you control, where X is the
/// number of cards in your hand." The loyalty is earned by three [+1] activations, one per turn, so
/// the hand is also the record of "At the beginning of each opponent's draw step, you draw a card":
/// each round P0 draws once for P1, once for P2 and once in its own draw step. X is read after the
/// ability's own draw (CR 608.2c), and the ability resolves although paying for it put The Theorist
/// into the graveyard (CR 704.5i, CR 113.7a).
#[test]
fn theorist_minus_six_counts_the_hand_after_drawing() {
    let (mut r, (theorist, seat)) = table(|s| {
        // Three rounds of three draws and the ability's three outrun the shared library.
        s.with_library_top(P0, &["More 1", "More 2", "More 3", "More 4", "More 5"]);
        (s.add_real_card(P0, THEORIST, Zone::Hand, db()), seats(s))
    });
    cast_and_resolve(&mut r, theorist, &[]);
    for round in 1..=3 {
        activate_loyalty(&mut r, theorist, 1, &[]);
        settle(&mut r, &[]);
        to_next_main_of(&mut r, P0);
        assert_eq!(
            r.state().players[0].hand.len(),
            3 * round,
            "round {round}: one card per opponent's draw step and one in P0's own"
        );
    }
    assert_eq!(loyalty(&r, theorist), Some(6));

    activate_loyalty(&mut r, theorist, -6, &[]);
    assert_eq!(zone_of(&r, theorist), Zone::Graveyard);
    settle(&mut r, &[]);
    assert_eq!(
        r.state().players[0].hand.len(),
        12,
        "nine held, three drawn"
    );
    assert_eq!(power_toughness(&r, seat.mine), (14, 14));
    let illusions = on_battlefield(&r, "Illusion Token");
    assert_eq!(illusions.len(), 3, "one per [+1]");
    for illusion in illusions {
        assert_eq!(power_toughness(&r, illusion), (13, 13));
    }
    assert_eq!(power_toughness(&r, seat.p1_a), (2, 2));
    assert_eq!(power_toughness(&r, seat.p2_a), (4, 4));
}

// ---- Two-Headed Giant, other shapes of the fan-out: a mandatory target per opponent, and "for
// each player", whose population is wider than the opponents. ----

/// "For each opponent, gain control of target permanent that player controls." There
/// is no "up to one" here. P1 controls no permanents, but as P0's teammate it is no opponent
/// (CR 102.3), so the spell asks nothing of it and takes P2's and P3's Bears.
#[test]
fn blatant_thievery_ignores_a_teammate_with_no_permanents() {
    let (mut r, (spell, p2_bear, p3_bear)) = two_headed_giant_table(|s| {
        (
            s.add_real_card(P0, "Blatant Thievery", Zone::Hand, db()),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
            s.add_creature(P3, "P3 Bear", 2, 2).id(),
        )
    });
    cast_and_resolve(&mut r, spell, &[p2_bear, p3_bear]);
    assert_eq!(controller(&r, p2_bear), P0);
    assert_eq!(controller(&r, p3_bear), P0);
    assert_eq!(zone_of(&r, spell), Zone::Graveyard, "the sorcery is spent");
}

/// "When this Vehicle enters, for each player, destroy up to one target creature that player
/// controls." "For each player" names every player, so P0 and its teammate P1 each get a seat; only
/// "opponent" is narrowed by CR 102.3.
#[test]
fn demonic_junker_still_offers_every_player_in_two_headed_giant() {
    let card = "Demonic Junker";
    let (mut r, (junker, p0_bear, p1_bear, p2_bear, p3_bear)) = two_headed_giant_table(|s| {
        (
            s.add_real_card(P0, card, Zone::Hand, db()),
            s.add_creature(P0, "P0 Bear", 2, 2).id(),
            s.add_creature(P1, "P1 Bear", 2, 2).id(),
            s.add_creature(P2, "P2 Bear", 2, 2).id(),
            s.add_creature(P3, "P3 Bear", 2, 2).id(),
        )
    });
    let offered = cast_and_resolve(&mut r, junker, &[p2_bear]).expect("targets");
    assert_offers(
        card,
        &offered,
        &[
            (P0, vec![p0_bear]),
            (P1, vec![p1_bear]),
            (P2, vec![p2_bear]),
            (P3, vec![p3_bear]),
        ],
    );
    assert_eq!(zone_of(&r, p2_bear), Zone::Graveyard);
    for kept in [junker, p0_bear, p1_bear, p3_bear] {
        assert_eq!(zone_of(&r, kept), Zone::Battlefield);
    }
}

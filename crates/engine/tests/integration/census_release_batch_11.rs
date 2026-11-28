//! Runtime witnesses for the five `wrong_object` rows released in batch 11:
//! Dryad Militant, Nine-Ringed Bo, Arwen, Weaver of Hope, Bramblewood Paragon,
//! and Oona's Blackguard.
//!
//! Examined-but-fenced cards keep their rows: Ravenous Slime's +1/+1 counter
//! rider after "instead exile it" puts 0 counters on it on main; Void Maw's
//! third clause ("Put a card exiled with this creature into its owner's
//! graveyard") is an exile-as-cost payment the engine cannot make
//! ("Effect-as-cost not yet resolvable" in `costs.rs`); Frostwielder, Kumano's
//! Pupils, and Kumano, Master Yamabushi share the self-damage-watch
//! replacement whose earlier rider a blinked source's new incarnation inherits;
//! and Kumano's Blessing's host trading with its blocker leaves the blocker to
//! die instead of being exiled.
//!
//! Every card, filler included, is the printed card loaded through
//! `add_real_card`; the scenarios supply only the starting board and a mana
//! pool, and gameplay uses public `GameRunner` actions. The one exception is
//! the cleanup witness: mana pools empty at the end of every step, so after the
//! turn rollover it injects one red mana through `state_mut().add_mana_to_pool`
//! before the second Shock. That mutation only pays for a public cast; it is
//! not a gameplay action of its own.
//!
//! Each card gets a positive witness on its printed clause, plus the control
//! its clause can distinguish, and each negative control is paired with a
//! positive replacement outcome in the same test: Nine-Ringed Bo exiles the
//! Spirit it targeted (never every dying creature) and its rider lapses at
//! cleanup, while every enters-with-counter witness rejects an opponent's
//! creature. The Arwen witness pumps her with Giant Growth first and asserts
//! the exact counter count, so reading the entering Giant's toughness (3) or a
//! constant 1 fails rather than passing by coincidence.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn fund(s: &mut GameScenario, player: PlayerId) {
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(player, mana);
}

fn table() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    fund(&mut s, P0);
    fund(&mut s, P1);
    s
}

fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn plus_counters(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id]
        .counters
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn damage_marked(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].damage_marked
}

// Pass priority until the requested player can act.
fn priority(r: &mut GameRunner, player: PlayerId) {
    settled(r);
    for _ in 0..r.state().players.len() {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        // F8-class driver: pass the whole holding team — passing only the
        // parked holder stalls a shared-team window.
        r.pass_holding_team().expect("team pass rotates priority");
    }
    panic!(
        "expected priority for {player:?}, got {:?}",
        r.state().waiting_for
    );
}

// Choose the spell's target and resolve it.
fn cast_at(r: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    r.cast(spell).target_object(target).resolve();
    settled(r);
}

// Choose the spell's player target and resolve it.
fn cast_at_player(r: &mut GameRunner, spell: ObjectId, player: PlayerId) {
    r.cast(spell).target_player(player).resolve();
    settled(r);
}

// Cast a spell with no required target and resolve it.
fn cast_plain(r: &mut GameRunner, spell: ObjectId) {
    r.cast(spell).resolve();
    settled(r);
}

// ---- Dryad Militant: an instant or sorcery card put into a graveyard from
// anywhere is exiled instead. CR 614.1a: an effect that uses "instead" is a
// replacement effect. ----

#[test]
fn dryad_militant_exiles_milled_instants_and_its_own_sorcery_but_keeps_creature_cards() {
    let mut s = table();
    let dryad = card(&mut s, P0, "Dryad Militant", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Library);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    let tome = card(&mut s, P0, "Tome Scour", Zone::Hand);
    let mut r = s.build();

    cast_at_player(&mut r, tome, P0);

    assert!(r.state().players[P0.0 as usize].library.is_empty());
    // CR 701.17a: milling puts that many cards from the top of the library
    // into the graveyard; the replacement redirects the instant card.
    assert_eq!(zone(&r, shock), Zone::Exile);
    // Creature-card control in the same scenario: only instants and sorceries
    // are redirected.
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    // CR 608.2n: the sorcery is put into its owner's graveyard as the final
    // part of its own resolution; Dryad Militant replaces that move too.
    assert_eq!(zone(&r, tome), Zone::Exile);
    assert_eq!(zone(&r, dryad), Zone::Battlefield);
}

// ---- Nine-Ringed Bo: "{T}: This artifact deals 1 damage to target Spirit
// creature. If that creature would die this turn, exile it instead."
// CR 700.4: "dies" means put into a graveyard from the battlefield; CR 614.1a:
// an effect that uses "instead" is a replacement effect. ----

#[test]
fn nine_ringed_bo_exiles_the_targeted_spirit_and_burn_kills() {
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    r.activate(bo, 0).target_object(kami).resolve();
    settled(&r);
    // Reach guard: the Bo's damage alone does not kill the Spirit (it has
    // toughness 2), so the later death is one the rider has to cover.
    assert_eq!(damage_marked(&r, kami), 1);
    assert_eq!(zone(&r, kami), Zone::Battlefield);

    // CR 704.3: once Shock resolves, the Spirit's lethal damage is checked as a
    // state-based action when a player would get priority, and it is destroyed.
    cast_at(&mut r, shock, kami);

    assert_eq!(zone(&r, kami), Zone::Exile);
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

#[test]
fn nine_ringed_bo_exiles_the_targeted_spirit_and_not_another_creature() {
    // The rider is bound to the creature the Bo targeted and damaged, not to
    // every creature that dies this turn: a different non-Spirit creature
    // killed here still reaches the graveyard, while the pinged Spirit's later
    // death is exiled.
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let first = card(&mut s, P0, "Shock", Zone::Hand);
    let second = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    r.activate(bo, 0).target_object(kami).resolve();
    settled(&r);
    assert_eq!(damage_marked(&r, kami), 1);
    assert_eq!(zone(&r, kami), Zone::Battlefield);

    cast_at(&mut r, first, bears);

    assert_eq!(
        zone(&r, bears),
        Zone::Graveyard,
        "the rider must not exile every creature that dies this turn"
    );
    assert_eq!(zone(&r, bo), Zone::Battlefield);

    cast_at(&mut r, second, kami);

    assert_eq!(zone(&r, kami), Zone::Exile);
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

#[test]
fn nine_ringed_bo_exile_rider_lapses_at_cleanup() {
    // "This turn" is literal: the rider a ping installs is gone after cleanup.
    // Both Spirits are pinged before cleanup, so the second one proves the
    // lapse rather than the absence of an activation, and the first one proves
    // the rider was really installed before the rollover.
    let mut s = table();
    let first_bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let second_bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let first_kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let second_kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let first_shock = card(&mut s, P0, "Shock", Zone::Hand);
    let second_shock = card(&mut s, P0, "Shock", Zone::Hand);
    // P1's draw step needs a card, or the turn roll-over decks them.
    card(&mut s, P1, "Forest", Zone::Library);
    let mut r = s.build();

    r.activate(first_bo, 0).target_object(first_kami).resolve();
    settled(&r);
    assert_eq!(damage_marked(&r, first_kami), 1);
    r.activate(second_bo, 0)
        .target_object(second_kami)
        .resolve();
    settled(&r);
    assert_eq!(damage_marked(&r, second_kami), 1);

    // Positive pre-cleanup control: the rider is installed, so the first
    // pinged Spirit is exiled when it dies (CR 704.3: the lethal damage is
    // checked as a state-based action before priority).
    cast_at(&mut r, first_shock, first_kami);
    assert_eq!(zone(&r, first_kami), Zone::Exile);
    assert_eq!(zone(&r, first_bo), Zone::Battlefield);

    let turn = r.state().turn_number;
    r.advance_to_combat();
    r.declare_attackers(&[])
        .expect("P0 declares no attackers before cleanup");
    r.advance_to_end_step();
    r.act(GameAction::PassPriority)
        .expect("the active player passes the End step priority window");
    r.act(GameAction::PassPriority)
        .expect("both players pass and the real cleanup step executes");
    assert!(
        r.state().turn_number > turn,
        "the End-step passes must cross the real cleanup boundary"
    );

    // CR 514.2: cleanup removes all damage marked on permanents and ends all
    // "this turn" effects, so the second pinged Spirit's rider is gone.
    r.advance_to_phase(Phase::PreCombatMain);
    priority(&mut r, P0);
    // Mana pools empty at the end of every step, so refill after the roll-over.
    let _ = r
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));

    cast_at(&mut r, second_shock, second_kami);

    assert_eq!(
        zone(&r, second_kami),
        Zone::Graveyard,
        "the Bo's exile rider lapsed when the turn ended"
    );
    assert_eq!(zone(&r, second_bo), Zone::Battlefield);
}

#[test]
fn nine_ringed_bo_targets_only_spirits_and_an_unactivated_bo_exiles_nothing() {
    // CR 601.2c + CR 602.2b: an activated ability announces its targets as a spell does, so a
    // creature that is not a Spirit is never a legal target for the Bo.
    // The Bo's only target class is Spirit creatures. With a non-Spirit as the
    // only creature, the activation has no legal target and the engine refuses
    // it before cost payment, leaving the source untapped (the same contract
    // exercised by casting_tests' "activation with no legal target must fail
    // before cost payment").
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();

    let refused = r
        .act(GameAction::ActivateAbility {
            source_id: bo,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("a non-Spirit is not a legal target for the Bo");
    assert!(
        format!("{refused:?}").contains("No legal targets"),
        "expected the target-legality refusal, got {refused:?}"
    );
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert!(!r.state().objects[&bo].tapped);
    assert_eq!(zone(&r, bears), Zone::Battlefield);

    // Without any Bo activation this turn, the Spirit's death is ordinary.
    // This control proves that no rider exists without a resolved activation;
    // it does not isolate the Bo's own damage as a prerequisite.
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, shock, kami);

    assert_eq!(zone(&r, kami), Zone::Graveyard);
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

// ---- Arwen, Weaver of Hope: each other creature you control enters with
// additional +1/+1 counters equal to Arwen's toughness. ----

#[test]
fn arwen_adds_her_pumped_toughness_in_counters_to_an_entering_creature() {
    let mut s = table();
    let arwen = card(&mut s, P0, "Arwen, Weaver of Hope", Zone::Battlefield);
    let growth = card(&mut s, P0, "Giant Growth", Zone::Hand);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Hand);
    let mut r = s.build();

    // CR 614.12: the replacement checks Arwen's characteristics as the Giant
    // would enter, so Giant Growth's +3/+3 must produce four counters. A
    // constant 1 and the entering Giant's toughness (3) both fail here.
    assert_eq!(r.state().objects[&arwen].toughness, Some(1));
    cast_at(&mut r, growth, arwen);
    assert_eq!(r.state().objects[&arwen].toughness, Some(4));

    cast_plain(&mut r, giant);

    assert_eq!(zone(&r, giant), Zone::Battlefield);
    assert_eq!(plus_counters(&r, giant), 4);
}

#[test]
fn arwen_does_not_counter_an_opponents_creature() {
    let mut s = table();
    let arwen = card(&mut s, P0, "Arwen, Weaver of Hope", Zone::Battlefield);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Hand);
    let viper = card(&mut s, P1, "Ambush Viper", Zone::Hand);
    let mut r = s.build();

    // The control creature of Arwen's controller gets the printed count in
    // this same scenario ...
    cast_plain(&mut r, giant);
    assert_eq!(plus_counters(&r, giant), 1);

    // ... while the opponent's flash creature, cast on this same turn, does not.
    priority(&mut r, P1);
    cast_plain(&mut r, viper);

    assert_eq!(zone(&r, viper), Zone::Battlefield);
    assert_eq!(plus_counters(&r, viper), 0);
    assert_eq!(zone(&r, arwen), Zone::Battlefield);
}

// ---- Bramblewood Paragon: each other Warrior creature you control enters
// with an additional +1/+1 counter, and each creature you control with a
// +1/+1 counter on it has trample. ----

#[test]
fn bramblewood_paragon_counters_warriors_and_grants_trample_to_the_countered_creature() {
    let mut s = table();
    let paragon = card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
    let woe = card(&mut s, P0, "Mardu Woe-Reaper", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let mut r = s.build();

    // CR 702.19a: trample is a static ability that modifies combat damage
    // assignment. Here it is granted by the +1/+1 counter, not by the Warrior
    // subtype, so the counterless non-Warrior is the control.
    cast_plain(&mut r, woe);
    assert_eq!(plus_counters(&r, woe), 1);
    assert!(r.state().objects[&woe].has_keyword(&Keyword::Trample));

    cast_plain(&mut r, bears);
    assert_eq!(plus_counters(&r, bears), 0);
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::Trample));
    assert_eq!(zone(&r, paragon), Zone::Battlefield);
}

#[test]
fn bramblewood_paragon_does_not_counter_an_opponents_warrior() {
    let mut s = table();
    let paragon = card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
    let woe = card(&mut s, P0, "Mardu Woe-Reaper", Zone::Hand);
    let avenger = card(&mut s, P1, "Wolfir Avenger", Zone::Hand);
    let mut r = s.build();

    // The control Warrior of the Paragon's controller gets the printed count
    // and trample in this same scenario ...
    cast_plain(&mut r, woe);
    assert_eq!(plus_counters(&r, woe), 1);
    assert!(r.state().objects[&woe].has_keyword(&Keyword::Trample));

    // ... while the opponent's flash Warrior, cast on this same turn, does not.
    priority(&mut r, P1);
    cast_plain(&mut r, avenger);

    assert_eq!(zone(&r, avenger), Zone::Battlefield);
    assert_eq!(plus_counters(&r, avenger), 0);
    assert!(!r.state().objects[&avenger].has_keyword(&Keyword::Trample));
    assert_eq!(zone(&r, paragon), Zone::Battlefield);
}

// ---- Oona's Blackguard: each other Rogue creature you control enters with
// an additional +1/+1 counter. ----

#[test]
fn oonas_blackguard_counters_only_your_rogues() {
    // CR 614.1d + CR 614.12: "enters with" counters is a replacement effect that applies as the
    // creature enters.
    let mut s = table();
    let blackguard = card(&mut s, P0, "Oona's Blackguard", Zone::Battlefield);
    let stinger = card(&mut s, P0, "Nightshade Stinger", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let mut r = s.build();

    cast_plain(&mut r, stinger);
    assert_eq!(plus_counters(&r, stinger), 1);

    cast_plain(&mut r, bears);
    assert_eq!(plus_counters(&r, bears), 0);
    assert_eq!(zone(&r, blackguard), Zone::Battlefield);
}

#[test]
fn oonas_blackguard_does_not_counter_an_opponents_rogue() {
    // CR 614.1d + CR 614.12: "enters with" counters is a replacement effect that applies as the
    // creature enters.
    let mut s = table();
    let blackguard = card(&mut s, P0, "Oona's Blackguard", Zone::Battlefield);
    let stinger = card(&mut s, P0, "Nightshade Stinger", Zone::Hand);
    let pester = card(&mut s, P1, "Pestermite", Zone::Hand);
    let forest = card(&mut s, P1, "Forest", Zone::Battlefield);
    let mut r = s.build();

    // The control Rogue of the Blackguard's controller gets the printed count
    // in this same scenario ...
    cast_plain(&mut r, stinger);
    assert_eq!(plus_counters(&r, stinger), 1);

    // ... while the opponent's flash Rogue, cast on this same turn, does not.
    // Pestermite's optional enters trigger needs a declared permanent target.
    priority(&mut r, P1);
    r.cast(pester).target_object(forest).resolve();
    settled(&r);

    assert_eq!(zone(&r, pester), Zone::Battlefield);
    assert_eq!(plus_counters(&r, pester), 0);
    assert_eq!(zone(&r, blackguard), Zone::Battlefield);
}

//! Runtime witnesses for nine of the `wrong_object` rows released in batch 11:
//! Kumano's Pupils, Kumano, Master Yamabushi, Kumano's Blessing, Frostwielder,
//! Dryad Militant, Nine-Ringed Bo, Arwen, Weaver of Hope, Bramblewood Paragon,
//! and Oona's Blackguard.
//!
//! Ravenous Slime and Void Maw were examined but keep their rows: the Slime's
//! +1/+1 counter rider after "instead exile it" puts 0 counters on it on main,
//! and Void Maw's third clause ("Put a card exiled with this creature into its
//! owner's graveyard") is an exile-as-cost payment the engine cannot make
//! ("Effect-as-cost not yet resolvable" in `costs.rs`).
//!
//! Every card, filler included, is the printed card loaded through
//! `add_real_card`; the scenarios supply only the starting board and a mana
//! pool, and every step goes through public `GameRunner` actions. Each card
//! gets a positive witness on its printed clause, plus the control its clause
//! can distinguish: Nine-Ringed Bo exiles only the Spirit it damaged and
//! its rider lapses at cleanup, the four damage-watchers ignore damage from
//! another source, and every enters-with-counter witness rejects an
//! opponent's creature. The Arwen witness asserts the exact counter count, so
//! reading the entering Giant's toughness (3) instead of Arwen's (1) fails
//! rather than passing by coincidence.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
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

// Declare one attacker, one blocker, and deal combat damage.
fn combat(r: &mut GameRunner, attacker: ObjectId, blocker: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attacker can attack the opponent");
    if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
        r.pass_both_players();
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }),
        "expected the declare-blockers step, got {:?}",
        r.state().waiting_for
    );
    r.declare_blockers(&[(blocker, attacker)])
        .expect("the blocker can block the attacker");
    r.combat_damage();
}

// ---- Dryad Militant: an instant or sorcery card put into a graveyard from
// anywhere is exiled instead. ----

#[test]
fn dryad_militant_exiles_a_milled_instant_and_keeps_the_creature_card() {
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
    assert_eq!(zone(&r, shock), Zone::Exile);
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    assert_eq!(zone(&r, dryad), Zone::Battlefield);
}

#[test]
fn dryad_militant_does_not_exile_milled_creature_cards() {
    let mut s = table();
    let dryad = card(&mut s, P0, "Dryad Militant", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    card(&mut s, P0, "Forest", Zone::Library);
    let tome = card(&mut s, P0, "Tome Scour", Zone::Hand);
    let mut r = s.build();

    cast_at_player(&mut r, tome, P0);

    // The mill really happened; only the creature card class is under test.
    assert!(r.state().players[P0.0 as usize].library.is_empty());
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    assert_eq!(zone(&r, dryad), Zone::Battlefield);
}

// ---- Nine-Ringed Bo: deals 1 damage to a Spirit; if that creature would die
// this turn, exile it instead. ----

#[test]
fn nine_ringed_bo_exiles_a_spirit_it_damaged_and_burn_kills() {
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

    cast_at(&mut r, shock, kami);

    assert_eq!(zone(&r, kami), Zone::Exile);
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

#[test]
fn nine_ringed_bo_exiles_only_the_spirit_it_damaged() {
    // The rider is bound to the creature the Bo damaged, not to every
    // creature that dies this turn: a different non-Spirit creature killed
    // here still reaches the graveyard, while the pinged Spirit's later death
    // is exiled.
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
    // "This turn" is literal: after the turn ends, the pinged Spirit's death is
    // ordinary. Crossing the real cleanup also proves the replacement is not
    // left installed on the card.
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    // P1's draw step needs a card, or the turn roll-over decks them.
    card(&mut s, P1, "Forest", Zone::Library);
    let mut r = s.build();

    r.activate(bo, 0).target_object(kami).resolve();
    settled(&r);
    assert_eq!(damage_marked(&r, kami), 1);
    assert_eq!(zone(&r, kami), Zone::Battlefield);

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

    // The next turn's active player is P1; P0 still holds an instant.
    r.advance_to_phase(Phase::PreCombatMain);
    priority(&mut r, P0);
    // Mana pools empty at the end of every step, so refill after the roll-over.
    let _ = r
        .state_mut()
        .add_mana_to_pool(P0, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));

    cast_at(&mut r, shock, kami);

    assert_eq!(
        zone(&r, kami),
        Zone::Graveyard,
        "the Bo's exile rider lapsed when the turn ended"
    );
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

#[test]
fn nine_ringed_bo_only_targets_spirits_and_needs_its_own_damage() {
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

    // Without the Bo's own damage this turn, the Spirit's death is ordinary.
    let mut s = table();
    let bo = card(&mut s, P0, "Nine-Ringed Bo", Zone::Battlefield);
    let kami = card(&mut s, P0, "Kami of Ancient Law", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, shock, kami);

    assert_eq!(zone(&r, kami), Zone::Graveyard);
    assert_eq!(zone(&r, bo), Zone::Battlefield);
}

// ---- Kumano's Pupils: a creature it damaged this turn that would die is
// exiled instead. ----

#[test]
fn kumanos_pupils_exiles_a_blocker_it_damaged() {
    let mut s = table();
    let pupils = card(&mut s, P0, "Kumano's Pupils", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();

    combat(&mut r, pupils, bears);

    assert_eq!(zone(&r, bears), Zone::Exile);
    assert_eq!(zone(&r, pupils), Zone::Battlefield);
}

#[test]
fn kumanos_pupils_ignores_damage_from_another_source() {
    // No damage at all: the replacement's condition is false.
    let mut s = table();
    let pupils = card(&mut s, P0, "Kumano's Pupils", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, murder, bears);

    assert_eq!(zone(&r, bears), Zone::Graveyard);
    assert_eq!(zone(&r, pupils), Zone::Battlefield);

    // Damaged this turn, but by Shock, not by Kumano's Pupils. The Giant is
    // 3/3 so the Shock alone is not lethal and the death comes later.
    let mut s = table();
    let pupils = card(&mut s, P0, "Kumano's Pupils", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, shock, giant);
    assert_eq!(zone(&r, giant), Zone::Battlefield);
    assert_eq!(damage_marked(&r, giant), 2);

    cast_at(&mut r, murder, giant);

    assert_eq!(zone(&r, giant), Zone::Graveyard);
    assert_eq!(zone(&r, pupils), Zone::Battlefield);
}

// ---- Kumano, Master Yamabushi: a creature it damaged this turn that would
// die is exiled instead. ----

#[test]
fn kumano_master_yamabushi_exiles_what_it_burns() {
    let mut s = table();
    let kumano = card(&mut s, P0, "Kumano, Master Yamabushi", Zone::Battlefield);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let mut r = s.build();

    r.activate(kumano, 0).target_object(mystic).resolve();
    settled(&r);
    assert_eq!(zone(&r, mystic), Zone::Exile);

    // One damage on a 2/2 is not lethal; the rider only applies on death.
    r.activate(kumano, 0).target_object(bears).resolve();
    settled(&r);
    assert_eq!(zone(&r, bears), Zone::Battlefield);
    assert_eq!(damage_marked(&r, bears), 1);
    assert_eq!(zone(&r, kumano), Zone::Battlefield);
}

#[test]
fn kumano_master_yamabushi_ignores_other_damage_and_undamaged_deaths() {
    let mut s = table();
    let kumano = card(&mut s, P0, "Kumano, Master Yamabushi", Zone::Battlefield);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, murder, mystic);

    assert_eq!(zone(&r, mystic), Zone::Graveyard);
    assert_eq!(zone(&r, kumano), Zone::Battlefield);

    let mut s = table();
    let kumano = card(&mut s, P0, "Kumano, Master Yamabushi", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, shock, giant);
    assert_eq!(zone(&r, giant), Zone::Battlefield);
    assert_eq!(damage_marked(&r, giant), 2);

    cast_at(&mut r, murder, giant);

    assert_eq!(zone(&r, giant), Zone::Graveyard);
    assert_eq!(zone(&r, kumano), Zone::Battlefield);
}

// ---- Frostwielder: a creature it damaged this turn that would die is exiled
// instead. ----

#[test]
fn frostwielder_exiles_what_it_burns() {
    let mut s = table();
    let frostwielder = card(&mut s, P0, "Frostwielder", Zone::Battlefield);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let mut r = s.build();

    r.activate(frostwielder, 0).target_object(mystic).resolve();
    settled(&r);

    assert_eq!(zone(&r, mystic), Zone::Exile);
    assert_eq!(zone(&r, frostwielder), Zone::Battlefield);
}

#[test]
fn frostwielder_ignores_other_damage_and_undamaged_deaths() {
    let mut s = table();
    let frostwielder = card(&mut s, P0, "Frostwielder", Zone::Battlefield);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, murder, mystic);

    assert_eq!(zone(&r, mystic), Zone::Graveyard);
    assert_eq!(zone(&r, frostwielder), Zone::Battlefield);

    let mut s = table();
    let frostwielder = card(&mut s, P0, "Frostwielder", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, shock, giant);
    assert_eq!(zone(&r, giant), Zone::Battlefield);
    assert_eq!(damage_marked(&r, giant), 2);

    cast_at(&mut r, murder, giant);

    assert_eq!(zone(&r, giant), Zone::Graveyard);
    assert_eq!(zone(&r, frostwielder), Zone::Battlefield);
}

// ---- Kumano's Blessing: a creature damaged this turn by the enchanted
// creature that would die is exiled instead. ----

#[test]
fn kumanos_blessing_exiles_a_blocker_the_host_damaged() {
    let mut s = table();
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let blessing = card(&mut s, P0, "Kumano's Blessing", Zone::Hand);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let mut r = s.build();

    cast_at(&mut r, blessing, bears);
    assert_eq!(zone(&r, blessing), Zone::Battlefield);
    assert_eq!(
        r.state().objects[&blessing].attached_to,
        Some(AttachTarget::Object(bears))
    );

    combat(&mut r, bears, mystic);

    assert_eq!(zone(&r, mystic), Zone::Exile);
    assert_eq!(zone(&r, bears), Zone::Battlefield);
    assert_eq!(zone(&r, blessing), Zone::Battlefield);
    assert_eq!(
        r.state().objects[&blessing].attached_to,
        Some(AttachTarget::Object(bears))
    );
}

#[test]
fn kumanos_blessing_ignores_damage_from_another_source() {
    let mut s = table();
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let blessing = card(&mut s, P0, "Kumano's Blessing", Zone::Hand);
    let mystic = card(&mut s, P1, "Elvish Mystic", Zone::Battlefield);
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();

    cast_at(&mut r, blessing, bears);
    assert_eq!(
        r.state().objects[&blessing].attached_to,
        Some(AttachTarget::Object(bears))
    );

    cast_at(&mut r, shock, mystic);

    assert_eq!(zone(&r, mystic), Zone::Graveyard);
    assert_eq!(zone(&r, bears), Zone::Battlefield);
    assert_eq!(
        r.state().objects[&blessing].attached_to,
        Some(AttachTarget::Object(bears))
    );
}

// ---- Arwen, Weaver of Hope: each other creature you control enters with
// additional +1/+1 counters equal to Arwen's toughness. ----

#[test]
fn arwen_adds_her_toughness_in_counters_to_an_entering_creature() {
    let mut s = table();
    let arwen = card(&mut s, P0, "Arwen, Weaver of Hope", Zone::Battlefield);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Hand);
    let mut r = s.build();

    // Arwen's toughness is the expected count; reading the entering Giant's
    // toughness (3) instead would fail the assertion below.
    assert_eq!(r.state().objects[&arwen].toughness, Some(1));

    cast_plain(&mut r, giant);

    assert_eq!(zone(&r, giant), Zone::Battlefield);
    assert_eq!(plus_counters(&r, giant), 1);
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
// with an additional +1/+1 counter, and creatures with one have trample. ----

#[test]
fn bramblewood_paragon_counters_and_tramples_only_warriors() {
    let mut s = table();
    let paragon = card(&mut s, P0, "Bramblewood Paragon", Zone::Battlefield);
    let woe = card(&mut s, P0, "Mardu Woe-Reaper", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let mut r = s.build();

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

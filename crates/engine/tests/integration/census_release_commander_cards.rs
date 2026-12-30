//! Runtime witnesses for seven released census rows: Hraesvelgr of the First
//! Brood, Herald of Amity, Kami of False Hope, Moment's Peace, Zur the
//! Enchanter, Silver Shroud Costume and Naktamun Lorespinner.
//!
//! Examined, still listed:
//! - Arwen, Weaver of Hope: under One with the Stars she is no creature and has
//!   no toughness (CR 208.3), so a creature entering then gets no counters
//!   (CR 107.2). It gets one.
//! - Gimli's Reckless Might: "creature you don't control" is read as an
//!   opponent's creature, so a teammate's isn't offered (CR 102.3, #12141).
//! - Gorma, the Gullet: with Life and Limb out, a Forest enters as a creature
//!   (CR 614.12) and should get a counter for each of your creatures that died
//!   this turn. It gets none.
//! - Inscription of Abundance: kicked, "any number" of modes includes zero
//!   (CR 107.1c), which is refused. Its fight has Gimli's gap too.
//! - Liliana's Triumph: the opponents choose their discards in turn and discard
//!   together (CR 101.4). The first card is discarded before the next opponent
//!   chooses.
//! - Quintorius, Loremaster: an adventurer card he exiled can't be cast as its
//!   Adventure (CR 716.3).
//! - Whip of Erebos: its ruling says "exile it instead" still applies once the
//!   returned creature loses all abilities. Humble ends it, so the creature goes
//!   to the graveyard when it dies.
//!
//! Every card is the printed card from the shared fixture. Setup supplies
//! zones, library order and mana, including mana after a step has emptied the
//! pools; play uses GameRunner actions.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = shared_card_db().expect("printed fixture");
    s.add_real_card(player, name, zone, db)
}

fn mana(kinds: &[ManaType], amount: usize) -> Vec<ManaUnit> {
    kinds
        .iter()
        .flat_map(|kind| vec![ManaUnit::new(*kind, ObjectId(0), false, vec![]); amount])
        .collect()
}

const WUBRG: [ManaType; 5] = [
    ManaType::White,
    ManaType::Blue,
    ManaType::Black,
    ManaType::Red,
    ManaType::Green,
];

/// P0's precombat main phase; every player has mana and eight Forests to draw.
fn table(players: u8) -> GameScenario {
    let mut s = GameScenario::new_n_player(players, 42);
    s.at_phase(Phase::PreCombatMain);
    for player in (0..players).map(PlayerId) {
        s.with_mana_pool(player, mana(&WUBRG, 9));
        for _ in 0..8 {
            card(&mut s, player, "Forest", Zone::Library);
        }
    }
    s
}

/// Mana pools empty between steps; this only pays for later casts, equip and ward.
/// Colorless mana pays for generic costs only.
fn add_mana(r: &mut GameRunner, player: PlayerId, kind: ManaType, amount: usize) {
    for unit in mana(&[kind], amount) {
        r.state_mut().add_mana_to_pool(player, unit);
    }
}

/// Five mana of each color, for costs a test doesn't measure.
fn refill(r: &mut GameRunner, player: PlayerId) {
    for kind in WUBRG {
        add_mana(r, player, kind, 5);
    }
}

fn pool(r: &GameRunner, player: PlayerId) -> usize {
    r.state().players[player.0 as usize].mana_pool.total()
}

fn hand(r: &GameRunner, player: PlayerId) -> usize {
    r.state().players[player.0 as usize].hand.len()
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn stats(r: &GameRunner, id: ObjectId) -> (i32, i32) {
    let object = &r.state().objects[&id];
    (
        object.power(Reader::Outside).expect("power"),
        object.toughness(Reader::Outside).expect("toughness"),
    )
}

fn marked(r: &GameRunner, id: ObjectId) -> u32 {
    r.state().objects[&id].damage_marked(Reader::Outside)
}

fn host(r: &GameRunner, id: ObjectId) -> Option<AttachTarget> {
    r.state().objects[&id].attached_to
}

fn tokens(r: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    let state = r.state();
    state
        .battlefield
        .iter()
        .copied()
        .filter(|id| state.objects[id].is_token && state.objects[id].controller == player)
        .collect()
}

#[track_caller]
fn settled(r: &GameRunner) {
    assert!(r.state().stack.is_empty(), "{:?}", r.state().stack);
    assert!(
        matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        r.state().waiting_for
    );
}

#[track_caller]
fn finish(r: &mut GameRunner) {
    r.advance_until_stack_empty();
    settled(r);
}

#[track_caller]
fn choose(r: &mut GameRunner, target: impl Into<Option<TargetRef>>) {
    let target = target.into();
    r.act(GameAction::ChooseTarget { target })
        .expect("choose the legal target");
}

#[track_caller]
fn select(r: &mut GameRunner, cards: &[ObjectId]) {
    let cards = cards.to_vec();
    r.act(GameAction::SelectCards { cards }).expect("select");
}

fn activation(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Casts a spell up to its first choice. False if it can't be cast.
fn announce(r: &mut GameRunner, object_id: ObjectId) -> bool {
    let card_id = r.state().objects[&object_id].card_id;
    r.act(GameAction::CastSpell {
        object_id,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .is_ok()
}

/// `player` must choose one of exactly these targets, in any order.
#[track_caller]
fn assert_targets(r: &mut GameRunner, player: PlayerId, expected: &[ObjectId]) {
    assert_eq!(r.state().waiting_for.acting_player(), Some(player));
    let Some(legal) = engine::ai_support::current_target_selection_targets(r.state()) else {
        panic!("no target prompt: {:?}", r.state().waiting_for);
    };
    assert_eq!(legal.len(), expected.len(), "{legal:?} vs {expected:?}");
    for id in expected {
        assert!(legal.contains(&TargetRef::Object(*id)), "{id:?}: {legal:?}");
    }
    let target = None;
    assert!(r.act(GameAction::ChooseTarget { target }).is_err());
}

#[track_caller]
fn priority(r: &mut GameRunner, player: PlayerId) {
    for _ in 0..r.state().players.len() {
        if matches!(r.state().waiting_for, WaitingFor::Priority { player: p } if p == player) {
            return;
        }
        r.pass_holding_team().expect("rotate priority");
    }
    panic!("no priority for {player:?}: {:?}", r.state().waiting_for);
}

/// Everyone passes until `player`'s `phase`, without attacks or blocks.
#[track_caller]
fn pass_to(r: &mut GameRunner, player: PlayerId, phase: Phase) {
    for _ in 0..200 {
        let state = r.state();
        let there = state.active_player == player && state.phase == phase;
        match state.waiting_for {
            WaitingFor::Priority { .. } if there => return,
            WaitingFor::Priority { .. } => {
                r.pass_holding_team().expect("pass");
            }
            WaitingFor::DeclareAttackers { .. } => {
                r.declare_attackers(&[]).expect("no attack");
            }
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[]).expect("no blocks");
            }
            ref other => panic!("on the way to {player:?}'s {phase:?}: {other:?}"),
        }
    }
    panic!("never reached {player:?}'s {phase:?}");
}

#[track_caller]
fn attack_each(r: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    r.advance_to_combat();
    r.declare_attackers(attacks).expect("attack");
}

#[track_caller]
fn attack(r: &mut GameRunner, attackers: &[ObjectId], defender: PlayerId) {
    let target = AttackTarget::Player(defender);
    let attacks: Vec<_> = attackers.iter().map(|id| (*id, target)).collect();
    attack_each(r, &attacks);
}

/// Resolves what the attack triggered and stops at `defender`'s blocks.
#[track_caller]
fn to_blocks(r: &mut GameRunner, defender: PlayerId) {
    while matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        && r.state().phase == Phase::DeclareAttackers
    {
        r.pass_holding_team().expect("pass in declare attackers");
    }
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == defender),
        "{:?}",
        r.state().waiting_for
    );
}

/// None of the `blockers` can block `attacker`, neither alone nor all together.
#[track_caller]
fn assert_unblockable(r: &mut GameRunner, attacker: ObjectId, blockers: &[ObjectId]) {
    let alone = blockers.iter().map(|id| vec![(*id, attacker)]);
    let together = blockers.iter().map(|id| (*id, attacker)).collect();
    for blocks in alone.chain([together]) {
        let block = r.declare_blockers(&blocks);
        assert!(block.is_err(), "blocked {attacker:?}: {blocks:?}");
    }
}

// ---- Hraesvelgr of the First Brood: "Flying, vigilance, ward {2} / Shiva's Aid — When
// Hraesvelgr enters and whenever you cast a noncreature spell, target creature gets
// +1/+0 until end of turn and can't be blocked this turn." ----

/// Hraesvelgr in `from`, the Bears and the Piker on her side, the Giant on P1's, and
/// the sorceries of `assert_only_bears_unblockable_this_turn` in hand.
fn hraesvelgr_table(from: Zone) -> (GameScenario, [ObjectId; 6]) {
    let mut s = table(2);
    let cards = [
        (P0, "Hraesvelgr of the First Brood", from),
        (P0, "Grizzly Bears", Zone::Battlefield),
        (P0, "Goblin Piker", Zone::Battlefield),
        (P1, "Hill Giant", Zone::Battlefield),
        (P0, "Relentless Assault", Zone::Hand),
        (P1, "Act of Treason", Zone::Hand),
    ]
    .map(|(player, name, zone)| card(&mut s, player, name, zone));
    (s, cards)
}

/// The Bears got the bonus, the Piker didn't. Attacks with both in two combats, then
/// with the Bears under P1's control on P1's turn.
#[track_caller]
fn assert_only_bears_unblockable_this_turn(
    r: &mut GameRunner,
    [hraesvelgr, bears, piker, giant, assault, treason]: [ObjectId; 6],
) {
    attack(r, &[bears, piker], P1);
    to_blocks(r, P1);
    let block = r.declare_blockers(&[(giant, bears)]);
    assert!(block.is_err(), "blocked in the first combat");
    r.declare_blockers(&[]).expect("no blocks");
    r.combat_damage();
    assert_eq!(r.life(P1), 15);

    // Both halves outlast the combat. This sorcery is one more trigger.
    pass_to(r, P0, Phase::PostCombatMain);
    assert_eq!(stats(r, bears), (3, 2));
    refill(r, P0);
    r.cast(assault).target_object(hraesvelgr).resolve();
    assert_eq!(stats(r, hraesvelgr), (6, 5));
    attack(r, &[bears, piker], P1);
    to_blocks(r, P1);
    // CR 509.1b: only the target is restricted; the Piker can be blocked.
    let block = r.declare_blockers(&[(giant, bears)]);
    assert!(block.is_err(), "blocked in the second combat");
    r.declare_blockers(&[(giant, piker)])
        .expect("block the Piker");

    // CR 514.2: they end with the turn.
    pass_to(r, P1, Phase::PreCombatMain);
    assert_eq!(stats(r, bears), (2, 2));
    refill(r, P1);
    r.cast(treason).target_object(bears).resolve();
    attack(r, &[bears], P0);
    to_blocks(r, P0);
    r.declare_blockers(&[(hraesvelgr, bears)])
        .expect("block the Bears on the next turn");
}

#[test]
fn hraesvelgr_entering_makes_only_its_target_unblockable() {
    let (mut s, cards) = hraesvelgr_table(Zone::Hand);
    let [hraesvelgr, bears, piker, giant, ..] = cards;
    let [memnite, stone, megrim, liliana] =
        ["Memnite", "Mind Stone", "Megrim", "Liliana of the Veil"]
            .map(|name| card(&mut s, P0, name, Zone::Hand));
    // A permanent, but no creature to target.
    card(&mut s, P1, "Mind Stone", Zone::Battlefield);
    let mut r = s.build();

    r.cast(hraesvelgr).commit();
    r.advance_until_stack_empty();
    assert_eq!(zone(&r, hraesvelgr), Zone::Battlefield);
    assert_targets(&mut r, P0, &[hraesvelgr, bears, piker, giant]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);
    assert_eq!(stats(&r, bears), (3, 2));
    assert_eq!((stats(&r, hraesvelgr), stats(&r, piker)), ((5, 5), (2, 1)));

    // A creature spell triggers nothing.
    r.cast(memnite).commit();
    assert_eq!(r.state().stack.len(), 1);
    finish(&mut r);

    // An artifact, an enchantment and a planeswalker spell trigger, and any creature can
    // be the target again.
    for (spell, power) in [(stone, 4), (megrim, 5), (liliana, 6)] {
        assert!(announce(&mut r, spell));
        assert_targets(&mut r, P0, &[hraesvelgr, bears, piker, giant, memnite]);
        choose(&mut r, TargetRef::Object(giant));
        finish(&mut r);
        assert_eq!(stats(&r, giant), (power, 3));
    }
    assert_only_bears_unblockable_this_turn(&mut r, cards);
}

// CR 603.3 + CR 405.5: the trigger goes above the spell that caused it and
// resolves first, whether or not that spell is countered. A battle spell triggers too.
#[test]
fn hraesvelgr_trigger_resolves_before_the_spell_and_survives_its_counter() {
    for (name, countered) in [("Raise the Alarm", false), ("Invasion of Kaladesh", true)] {
        let (mut s, cards) = hraesvelgr_table(Zone::Battlefield);
        let [_, bears, ..] = cards;
        let mine = card(&mut s, P0, name, Zone::Hand);
        let theirs = card(&mut s, P1, "Raise the Alarm", Zone::Hand);
        let counterspell = card(&mut s, P1, "Counterspell", Zone::Hand);
        let mut r = s.build();

        // An opponent's noncreature spell triggers nothing.
        priority(&mut r, P1);
        r.cast(theirs).commit();
        assert_eq!(r.state().stack.len(), 1);
        finish(&mut r);

        priority(&mut r, P0);
        r.cast(mine).target_object(bears).commit();
        assert_eq!(r.state().stack.len(), 2);
        if countered {
            priority(&mut r, P1);
            r.cast(counterspell).target_object(mine).commit();
            r.resolve_top();
            assert_eq!(zone(&r, mine), Zone::Graveyard);
            assert_eq!(r.state().stack.len(), 1, "the trigger is still there");
        }
        assert_eq!(stats(&r, bears), (2, 2));
        r.resolve_top();
        assert_eq!(stats(&r, bears), (3, 2));
        assert!(tokens(&r, P0).is_empty(), "the spell has not resolved");
        finish(&mut r);
        assert_eq!(tokens(&r, P0).len(), if countered { 0 } else { 2 });
        assert_only_bears_unblockable_this_turn(&mut r, cards);
    }
}

// "Whenever you cast", on an opponent's turn too: here a Counterspell, then a spell from
// the graveyard and the Twincast that copies it.
#[test]
fn hraesvelgr_triggers_on_an_opponents_turn_for_that_turn_only() {
    let (mut s, cards) = hraesvelgr_table(Zone::Battlefield);
    let [hraesvelgr, bears, piker, giant, ..] = cards;
    let divination = card(&mut s, P1, "Divination", Zone::Hand);
    let counterspell = card(&mut s, P0, "Counterspell", Zone::Hand);
    let peace = card(&mut s, P0, "Moment's Peace", Zone::Graveyard);
    let twincast = card(&mut s, P0, "Twincast", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    r.cast(divination).commit();
    let before = hand(&r, P1);

    priority(&mut r, P0);
    refill(&mut r, P0);
    // Divination is the only spell it can target; the trigger's target is a choice.
    assert!(announce(&mut r, counterspell));
    assert_targets(&mut r, P0, &[hraesvelgr, bears, piker, giant]);
    choose(&mut r, TargetRef::Object(bears));
    assert_eq!(r.state().stack.len(), 3);
    r.resolve_top();
    assert_eq!(stats(&r, bears), (3, 2));
    assert_eq!(zone(&r, counterspell), Zone::Stack, "it resolves second");
    finish(&mut r);
    assert_eq!(zone(&r, divination), Zone::Graveyard);
    assert_eq!(hand(&r, P1), before, "countered, so P1 draws nothing");

    // CR 707.10: a copy of a spell isn't cast.
    priority(&mut r, P0);
    refill(&mut r, P0);
    r.cast(peace).target_object(giant).commit();
    r.cast(twincast).target_objects(&[peace, giant]).commit();
    assert_eq!(r.state().stack.len(), 4, "two spells, two triggers");
    r.resolve_top();
    for _ in [P1, P0] {
        r.pass_holding_team().expect("pass");
    }
    assert_eq!(zone(&r, twincast), Zone::Graveyard);
    assert_eq!(r.state().stack.len(), 3, "the copy, where Twincast was");
    finish(&mut r);
    assert_eq!(stats(&r, giant), (5, 3), "no trigger for the copy");

    // CR 514.2: on P0's own turn both halves are gone.
    pass_to(&mut r, P0, Phase::PreCombatMain);
    assert_eq!(stats(&r, bears), (2, 2));
    attack(&mut r, &[bears], P1);
    to_blocks(&mut r, P1);
    r.declare_blockers(&[(giant, bears)])
        .expect("block the Bears on the next turn");
}

// "Can't be blocked", by any player: P1's Bears get past P2's Giant.
#[test]
fn hraesvelgr_lets_one_opponents_attacker_past_another_opponents_blocker() {
    let mut s = table(3);
    let [hraesvelgr, bears, piker, giant] = [
        (P0, "Hraesvelgr of the First Brood"),
        (P1, "Grizzly Bears"),
        (P1, "Goblin Piker"),
        (P2, "Hill Giant"),
    ]
    .map(|(player, name)| card(&mut s, player, name, Zone::Battlefield));
    let shock = card(&mut s, P0, "Shock", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    attack(&mut r, &[bears, piker], P2);

    priority(&mut r, P0);
    refill(&mut r, P0);
    assert!(announce(&mut r, shock));
    choose(&mut r, TargetRef::Player(P1));
    assert_targets(&mut r, P0, &[hraesvelgr, bears, piker, giant]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);

    to_blocks(&mut r, P2);
    let block = r.declare_blockers(&[(giant, bears)]);
    assert!(block.is_err(), "P2 blocked the Bears");
    r.declare_blockers(&[(giant, piker)])
        .expect("block the Piker");
    r.combat_damage();
    assert_eq!([P0, P1, P2].map(|player| r.life(player)), [20, 18, 17]);
}

// "When Hraesvelgr enters", on an opponent's turn too: here Cloudshift returns her
// during P1's combat.
#[test]
fn hraesvelgr_entering_on_an_opponents_turn_triggers_too() {
    let mut s = table(2);
    let [hraesvelgr, piker, bears, crow] = [
        (P0, "Hraesvelgr of the First Brood"),
        (P0, "Goblin Piker"),
        (P1, "Grizzly Bears"),
        (P1, "Storm Crow"),
    ]
    .map(|(player, name)| card(&mut s, player, name, Zone::Battlefield));
    let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    attack(&mut r, &[bears, crow], P0);

    priority(&mut r, P0);
    refill(&mut r, P0);
    r.cast(cloudshift).target_object(hraesvelgr).commit();
    r.resolve_top();
    assert_eq!(stats(&r, hraesvelgr), (6, 5), "the trigger for Cloudshift");
    r.resolve_top();
    assert_targets(&mut r, P0, &[hraesvelgr, piker, bears, crow]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);
    assert_eq!(
        [hraesvelgr, bears].map(|id| stats(&r, id)),
        [(5, 5), (3, 2)]
    );

    to_blocks(&mut r, P0);
    let block = r.declare_blockers(&[(piker, bears)]);
    assert!(block.is_err(), "P0 blocked the Bears");
    r.declare_blockers(&[(hraesvelgr, crow)])
        .expect("she flies, so she blocks the Crow");
}

// CR 109.5: "you" is her controller. P0 owns her and donates her to P1.
#[test]
fn hraesvelgr_works_for_a_new_controller() {
    let mut s = table(2);
    let [hraesvelgr, piker, goblin, memnite, giant] = [
        "Hraesvelgr of the First Brood",
        "Goblin Piker",
        "Raging Goblin",
        "Memnite",
        "Hill Giant",
    ]
    .map(|name| card(&mut s, P0, name, Zone::Battlefield));
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let donate = card(&mut s, P0, "Donate", Zone::Hand);
    let murder = card(&mut s, P0, "Murder", Zone::Hand);
    let cloudshift = card(&mut s, P1, "Cloudshift", Zone::Hand);
    let mut r = s.build();
    r.cast(donate)
        .target_player(P1)
        .target_object(hraesvelgr)
        .resolve();
    settled(&r);
    assert_eq!(r.state().objects[&hraesvelgr].controller, P1);

    r.cast(murder).target_object(hraesvelgr).commit();
    assert_eq!(r.state().stack.len(), 2, "only ward, for P0's Murder");
    r.resolve_top();
    r.act(GameAction::PayUnlessCost { pay: false })
        .expect("answer ward");
    finish(&mut r);
    assert_eq!(zone(&r, hraesvelgr), Zone::Battlefield, "Murder countered");

    // Cloudshift can't target P0's Piker, so the Piker is the trigger's target.
    priority(&mut r, P1);
    r.cast(cloudshift)
        .target_objects(&[piker, hraesvelgr])
        .commit();
    assert_eq!(r.state().stack.len(), 2, "a trigger for P1's Cloudshift");
    r.resolve_top();
    assert_eq!(stats(&r, piker), (3, 1));
    r.resolve_top();
    // She enters under P1's control, so P1 chooses.
    let creatures = [hraesvelgr, bears, piker, goblin, memnite, giant];
    assert_targets(&mut r, P1, &creatures);
    choose(&mut r, TargetRef::Object(goblin));
    finish(&mut r);
    assert_eq!(stats(&r, goblin), (2, 1));

    // Neither can be blocked, not even by P1, who controls her: not by her, a flier, nor
    // by two creatures. Memnite can be.
    attack(&mut r, &[piker, goblin, memnite], P1);
    to_blocks(&mut r, P1);
    for attacker in [piker, goblin] {
        assert_unblockable(&mut r, attacker, &[bears, hraesvelgr]);
    }
    r.declare_blockers(&[(hraesvelgr, memnite)])
        .expect("block Memnite");

    pass_to(&mut r, P1, Phase::PreCombatMain);
    attack(&mut r, &[hraesvelgr, bears], P0);
    assert!(!r.state().objects[&hraesvelgr].tapped, "vigilance");
    to_blocks(&mut r, P0);
    let block = r.declare_blockers(&[(giant, hraesvelgr)]);
    assert!(block.is_err(), "P0's Giant blocked a flier");
    r.declare_blockers(&[(giant, bears)])
        .expect("block the Bears");
}

// CR 509.1h: a blocked creature stays blocked.
#[test]
fn hraesvelgr_does_not_unblock_a_blocked_creature() {
    let mut s = table(2);
    card(
        &mut s,
        P0,
        "Hraesvelgr of the First Brood",
        Zone::Battlefield,
    );
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let alarm = card(&mut s, P0, "Raise the Alarm", Zone::Hand);
    let mut r = s.build();
    attack(&mut r, &[bears], P1);
    to_blocks(&mut r, P1);
    r.declare_blockers(&[(giant, bears)]).expect("block");
    refill(&mut r, P0);
    r.cast(alarm).target_object(bears).resolve();
    settled(&r);
    assert_eq!(stats(&r, bears), (3, 2));
    r.combat_damage();
    assert_eq!(r.life(P1), 20);
    assert_eq!(
        zone(&r, giant),
        Zone::Graveyard,
        "three damage, with the +1/+0"
    );
    assert_eq!(zone(&r, bears), Zone::Graveyard);
}

// "Flying, vigilance, ward {2}". CR 702.21a: unless its controller pays {2}, the
// Murder is countered. Ward works on P0's turn and on P1's.
#[test]
fn hraesvelgr_flies_with_vigilance_and_ward_two() {
    for pays in [false, true] {
        let mut s = table(2);
        let hraesvelgr = card(
            &mut s,
            P0,
            "Hraesvelgr of the First Brood",
            Zone::Battlefield,
        );
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let murder = card(&mut s, P1, "Murder", Zone::Hand);
        let mut r = s.build();
        attack(&mut r, &[hraesvelgr, bears], P1);
        assert_eq!(
            [hraesvelgr, bears].map(|id| r.state().objects[&id].tapped),
            [false, true]
        );
        to_blocks(&mut r, P1);
        assert!(r.declare_blockers(&[(giant, hraesvelgr)]).is_err());
        r.declare_blockers(&[(giant, bears)]).expect("block");

        if pays {
            pass_to(&mut r, P1, Phase::PreCombatMain);
        }
        priority(&mut r, P1);
        add_mana(&mut r, P1, ManaType::Black, 3);
        r.cast(murder).target_object(hraesvelgr).commit();
        assert_eq!(r.state().stack.len(), 2, "ward triggered");
        add_mana(&mut r, P1, ManaType::Colorless, 2);
        r.resolve_top();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P1, .. }
        ));
        r.act(GameAction::PayUnlessCost { pay: pays })
            .expect("answer ward");
        assert_eq!(pool(&r, P1), if pays { 0 } else { 2 });
        finish(&mut r);
        assert_eq!(zone(&r, murder), Zone::Graveyard);
        assert_eq!(zone(&r, hraesvelgr) == Zone::Graveyard, pays);
    }
}

// ---- Herald of Amity: "Flying / When this creature enters, exile the top eight cards of
// your library. You may cast an Aura spell from among them without paying its mana
// cost. Then put the rest on the bottom of your library in a random order. / Whenever
// this creature attacks, it gets +X/+X until end of turn, where X is the number of Auras
// you control." ----

struct Offer {
    r: GameRunner,
    older: ObjectId,
    top: Vec<ObjectId>,
    deep: Vec<ObjectId>,
    bears: ObjectId,
}

/// Herald has entered on `turn` and offers an Aura; P1's Bears is the only other
/// creature. P0 cast Herald on their own turn, or blinked it with Cloudshift on P1's.
/// `older` is an Aura P0 already had in exile.
fn herald_offer(seed: u64, turn: PlayerId) -> Offer {
    let mut s = GameScenario::new_n_player(2, seed);
    s.at_phase(Phase::PreCombatMain);
    let blinked = turn == P1;
    let from = if blinked {
        Zone::Battlefield
    } else {
        Zone::Hand
    };
    let herald = card(&mut s, P0, "Herald of Amity", from);
    let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let older = card(&mut s, P0, "Holy Strength", Zone::Exile);
    let mut library = |names: &[&str]| -> Vec<ObjectId> {
        names
            .iter()
            .map(|name| card(&mut s, P0, name, Zone::Library))
            .collect()
    };
    let top = library(&[
        "Endless Scream",
        "Grafted Identity",
        "Pacifism",
        "Boon Satyr",
        "Rhystic Study",
        "Shock",
        "Hill Giant",
        "Plains",
    ]);
    let deep = library(&["Holy Strength", "Swamp"]);
    s.with_mana_pool(P0, mana(&[ManaType::White], 4));
    let mut r = s.build();
    r.state_mut().players[0].library = top.iter().chain(&deep).copied().collect();
    if blinked {
        pass_to(&mut r, P1, Phase::Upkeep);
        priority(&mut r, P0);
        add_mana(&mut r, P0, ManaType::White, 1);
        r.cast(cloudshift).target_object(herald).commit();
    } else {
        r.cast(herald).commit();
    }
    for _ in [P0, P1] {
        r.pass_holding_team().expect("pass");
    }
    assert_eq!(r.state().stack.len(), 1, "one trigger on entering");
    r.advance_until_stack_empty();
    assert_eq!(pool(&r, P0), 0);
    Offer {
        r,
        older,
        top,
        deep,
        bears,
    }
}

/// P0's library is the untouched `deep` cards on top of exactly `rest`, whose order is
/// returned.
#[track_caller]
fn assert_bottomed(r: &GameRunner, deep: &[ObjectId], rest: &[ObjectId]) -> Vec<ObjectId> {
    let library: Vec<_> = r.state().library_of(P0).iter().copied().collect();
    let (untouched, bottom) = library.split_at(deep.len());
    assert_eq!(untouched, deep, "the untouched cards stay on top");
    assert_eq!(bottom.len(), rest.len(), "{bottom:?} vs {rest:?}");
    assert!(rest.iter().all(|id| bottom.contains(id)), "{bottom:?}");
    bottom.to_vec()
}

#[test]
fn herald_of_amity_casts_one_aura_and_bottoms_seven_at_random() {
    let mut orders = vec![];
    for seed in [1, 2] {
        let Offer {
            mut r,
            older,
            top,
            deep,
            bears,
        } = herald_offer(seed, P0);
        // Eight cards, not the whole library.
        assert!(top.iter().all(|id| zone(&r, *id) == Zone::Exile));
        assert!(r.state().library_of(P0).iter().eq(&deep));
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer { player: P0, .. }
        ));
        // Only an Aura spell from among them: neither the bestow creature nor the plain
        // enchantment, nor the Auras in the library and already in exile.
        for id in top[3..].iter().chain([&deep[0], &older]) {
            let selection = Some(*id);
            let choice = r.act(GameAction::FreeCastWindowChoice { selection });
            assert!(choice.is_err(), "{id:?} is not among them");
        }
        let scream = top[0];
        let selection = Some(scream);
        r.act(GameAction::FreeCastWindowChoice { selection })
            .expect("cast Endless Scream");
        choose(&mut r, TargetRef::Object(bears));

        // One Aura only; the other seven are already on the bottom.
        assert_eq!(zone(&r, scream), Zone::Stack);
        let bottom = assert_bottomed(&r, &deep, &top[1..]);
        assert_eq!(zone(&r, older), Zone::Exile, "it is not one of the rest");
        orders.push(
            bottom
                .iter()
                .map(|id| top.iter().position(|card| card == id))
                .collect::<Vec<_>>(),
        );

        // CR 107.3b: X is 0, so Endless Scream has no scream counters.
        finish(&mut r);
        assert_eq!(host(&r, scream), Some(AttachTarget::Object(bears)));
        assert_eq!(stats(&r, bears), (2, 2));
    }
    assert_ne!(orders[0], orders[1], "a random order, not a fixed one");
}

// CR 118.9d + CR 118.8: only the mana cost is waived. Grafted Identity still costs a
// creature.
#[test]
fn herald_of_amity_free_aura_still_costs_a_creature() {
    let Offer {
        mut r, top, bears, ..
    } = herald_offer(1, P0);
    let identity = top[1];
    let selection = Some(identity);
    r.act(GameAction::FreeCastWindowChoice { selection })
        .expect("cast Grafted Identity");
    choose(&mut r, TargetRef::Object(bears));
    let WaitingFor::PayCost { choices, .. } = r.state().waiting_for.clone() else {
        panic!("{:?}", r.state().waiting_for);
    };
    let [herald] = choices[..] else {
        panic!("Herald is the only creature P0 can sacrifice: {choices:?}");
    };
    select(&mut r, &[herald]);
    finish(&mut r);
    assert_eq!(zone(&r, herald), Zone::Graveyard);
    assert_eq!(host(&r, identity), Some(AttachTarget::Object(bears)));
    assert_eq!(r.state().objects[&bears].controller, P0);
}

// "When this creature enters", on an opponent's turn too. "You may cast": the Aura is
// cast there and the other seven go to the bottom, or all eight do.
#[test]
fn herald_of_amity_entering_on_an_opponents_turn_offers_the_aura_there() {
    for casts in [true, false] {
        let Offer {
            mut r,
            top,
            deep,
            bears,
            ..
        } = herald_offer(1, P1);
        assert_eq!(r.state().active_player, P1);
        let scream = top[0];
        let selection = casts.then_some(scream);
        r.act(GameAction::FreeCastWindowChoice { selection })
            .expect("answer the offer");
        if casts {
            choose(&mut r, TargetRef::Object(bears));
        }
        finish(&mut r);
        let expected = casts.then_some(AttachTarget::Object(bears));
        assert_eq!(host(&r, scream), expected);
        let rest = if casts { &top[1..] } else { &top[..] };
        assert_bottomed(&r, &deep, rest);
    }
}

// No Aura among the eight: there is nothing to cast, and all eight are the rest.
#[test]
fn herald_of_amity_without_an_aura_among_the_eight_bottoms_them_all() {
    let mut s = table(2);
    let herald = card(&mut s, P0, "Herald of Amity", Zone::Hand);
    let ninth = card(&mut s, P0, "Holy Strength", Zone::Library);
    let mut r = s.build();
    let mut forests: Vec<_> = r.state().library_of(P0).iter().copied().collect();
    forests.retain(|id| *id != ninth);
    r.state_mut().players[0].library = forests.iter().chain([&ninth]).copied().collect();

    r.cast(herald).commit();
    finish(&mut r);
    assert_eq!(zone(&r, herald), Zone::Battlefield);
    assert_bottomed(&r, &[ninth], &forests);
}

// CR 109.5: "you" is Herald's controller. P0 attacks with it, then P1 steals it, attacks
// with it and blinks it.
#[test]
fn herald_of_amity_works_for_a_new_controller() {
    let mut s = table(2);
    let herald = card(&mut s, P0, "Herald of Amity", Zone::Battlefield);
    let piker = card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let forest = card(&mut s, P1, "Forest", Zone::Battlefield);
    let [treason, growth, cloudshift] = ["Act of Treason", "Wild Growth", "Cloudshift"]
        .map(|name| card(&mut s, P1, name, Zone::Hand));
    let pacifism = card(&mut s, P1, "Pacifism", Zone::Library);
    let mut r = s.build();
    attack(&mut r, &[herald], P1);
    finish(&mut r);
    assert_eq!(stats(&r, herald), (2, 2), "P0 controls no Aura");

    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    r.cast(treason).target_object(herald).resolve();
    r.cast(growth).target_object(forest).resolve();
    settled(&r);

    // P1 controls one Aura, on a land.
    attack(&mut r, &[herald, bears], P0);
    finish(&mut r);
    assert_eq!(stats(&r, herald), (3, 3), "P1 controls one");
    to_blocks(&mut r, P0);
    let block = r.declare_blockers(&[(piker, herald)]);
    assert!(block.is_err(), "P0's Piker blocked a flier");
    r.declare_blockers(&[]).expect("no blocks");

    // "Your library" is P1's.
    pass_to(&mut r, P1, Phase::PostCombatMain);
    refill(&mut r, P1);
    let [theirs, mine] = [P0, P1].map(|player| r.state().library_of(player).clone());
    assert_eq!(mine.len(), 8);
    r.cast(cloudshift).target_object(herald).commit();
    r.advance_until_stack_empty();
    let exiled = mine.iter().all(|id| zone(&r, *id) == Zone::Exile);
    assert!(exiled, "the top eight of P1's library");
    let selection = Some(pacifism);
    r.act(GameAction::FreeCastWindowChoice { selection })
        .expect("P1 casts Pacifism");
    choose(&mut r, TargetRef::Object(piker));
    finish(&mut r);
    assert_eq!(host(&r, pacifism), Some(AttachTarget::Object(piker)));
    assert_eq!(r.state().objects[&pacifism].controller, P1);
    assert_eq!(r.state().library_of(P1).len(), 7);
    assert_eq!(*r.state().library_of(P0), theirs, "P0's is untouched");
}

// CR 608.2h: X is counted as the trigger resolves. Your Auras count on an opponent's
// creature, on Herald itself and on a player, and so does one you took; an opponent's
// Aura doesn't.
#[test]
fn herald_of_amity_counts_your_auras_as_the_trigger_resolves() {
    let mut s = table(2);
    let drake = card(&mut s, P1, "Wind Drake", Zone::Battlefield);
    // The Drake is the only creature there, so P1's Auras enter attached to it.
    let [theirs, taken] =
        ["Holy Strength", "Vigilance"].map(|name| card(&mut s, P1, name, Zone::Battlefield));
    let herald = card(&mut s, P0, "Herald of Amity", Zone::Battlefield);
    // An enchantment, but no Aura.
    card(&mut s, P0, "Courser of Kruphix", Zone::Battlefield);
    let goblin = card(&mut s, P0, "Raging Goblin", Zone::Hand);
    let [lost, kept] = [(); 2].map(|()| card(&mut s, P0, "Holy Strength", Zone::Hand));
    let late = card(&mut s, P0, "Curse of Exhaustion", Zone::Hand);
    let graft = card(&mut s, P0, "Aura Graft", Zone::Hand);
    let assault = card(&mut s, P0, "Relentless Assault", Zone::Hand);
    let disenchant = card(&mut s, P1, "Disenchant", Zone::Hand);
    let siege = card(&mut s, P0, "Invasion of Ikoria", Zone::Battlefield);
    let liliana = card(&mut s, P1, "Liliana of the Veil", Zone::Battlefield);
    let mut r = s.build();
    for aura in [lost, kept] {
        r.cast(aura).target_object(drake).resolve();
    }
    r.cast(graft).target_object(taken).commit();
    r.resolve_top();
    select(&mut r, &[herald]);
    settled(&r);
    // Another creature entering digs nothing up.
    let library = r.state().library_of(P0).clone();
    r.cast(goblin).resolve();
    settled(&r);
    assert_eq!(*r.state().library_of(P0), library);

    assert!(r.state().objects[&herald].has_keyword(&Keyword::Flying));
    // CR 508.3a: the ability triggers whatever Herald attacks, here a battle and later a
    // planeswalker.
    let on_siege = (herald, AttackTarget::Battle(siege));
    attack_each(&mut r, &[on_siege, (goblin, AttackTarget::Player(P1))]);
    let prompt = &r.state().waiting_for;
    assert_eq!(r.state().stack.len(), 1, "only Herald's attack: {prompt:?}");
    priority(&mut r, P1);
    refill(&mut r, P1);
    r.cast(disenchant).target_object(lost).commit();
    r.resolve_top();
    assert_eq!(zone(&r, lost), Zone::Graveyard);
    assert_eq!(stats(&r, herald), (2, 2));
    finish(&mut r);
    for (aura, creature) in [(kept, drake), (theirs, drake), (taken, herald)] {
        assert_eq!(host(&r, aura), Some(AttachTarget::Object(creature)));
    }
    // Only Herald gets it, not the Goblin attacking beside it.
    assert_eq!([herald, goblin].map(|id| stats(&r, id)), [(4, 4), (1, 1)]);

    // The bonus outlasts the combat, and a third Aura doesn't change it. The next
    // attack of the turn counts three and adds them.
    pass_to(&mut r, P0, Phase::PostCombatMain);
    refill(&mut r, P0);
    r.cast(late).target_player(P1).resolve();
    r.cast(assault).resolve();
    assert_eq!(stats(&r, herald), (4, 4), "the first bonus is fixed");
    attack_each(&mut r, &[(herald, AttackTarget::Planeswalker(liliana))]);
    finish(&mut r);
    assert_eq!(stats(&r, herald), (7, 7), "the second one counts three");
    pass_to(&mut r, P1, Phase::Upkeep);
    assert_eq!(stats(&r, herald), (2, 2));

    // The Goblin attacking alone triggers nothing, and neither does Herald blocking. It
    // takes a flier to block the Drake.
    pass_to(&mut r, P0, Phase::PreCombatMain);
    attack(&mut r, &[goblin], P1);
    settled(&r);
    pass_to(&mut r, P1, Phase::PreCombatMain);
    attack(&mut r, &[drake], P0);
    to_blocks(&mut r, P0);
    r.declare_blockers(&[(herald, drake)]).expect("block");
    settled(&r);
}

// ---- Kami of False Hope: "Sacrifice this creature: Prevent all combat damage that
// would be dealt this turn." Moment's Peace: "Prevent all combat damage that would be
// dealt this turn. / Flashback {2}{G}" ----

const FOGS: [(&str, Zone); 3] = [
    ("Kami of False Hope", Zone::Battlefield),
    ("Moment's Peace", Zone::Hand),
    ("Moment's Peace", Zone::Graveyard),
];

/// Sacrifices the Kami, or casts Moment's Peace from its zone. It targets nothing.
#[track_caller]
fn use_fog(r: &mut GameRunner, fog: ObjectId) {
    if zone(r, fog) == Zone::Battlefield {
        r.act(activation(fog, 0)).expect("sacrifice the Kami");
        assert_eq!(zone(r, fog), Zone::Graveyard, "the cost is paid");
    } else {
        r.cast(fog).commit();
    }
    assert_eq!(r.state().stack.len(), 1);
    finish(r);
}

// CR 615.1: the shield is not on one target or source. It covers players, a
// planeswalker, a battle, both sides of a block, and a creature that arrives later.
#[test]
fn fog_effects_prevent_all_combat_damage_for_the_whole_turn() {
    for (name, from) in FOGS {
        let case = format!("{name} from {from:?}");
        let mut s = table(2);
        let fog = card(&mut s, P0, name, from);
        let attackers = [(); 3].map(|()| card(&mut s, P0, "Hill Giant", Zone::Battlefield));
        let siege = card(&mut s, P0, "Invasion of Ikoria", Zone::Battlefield);
        let goblin = card(&mut s, P0, "Raging Goblin", Zone::Hand);
        let shock = card(&mut s, P0, "Shock", Zone::Hand);
        let assault = card(&mut s, P0, "Relentless Assault", Zone::Hand);
        let blocker = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let liliana = card(&mut s, P1, "Liliana of the Veil", Zone::Battlefield);
        let mut r = s.build();
        use_fog(&mut r, fog);
        r.cast(goblin).resolve();
        r.cast(shock).target_player(P1).resolve();
        assert_eq!(r.life(P1), 18, "{case}: Shock deals no combat damage");

        // Damage would show on Liliana and the Siege: it is too little for either to leave.
        let attacks = [
            (attackers[0], AttackTarget::Player(P1)),
            (attackers[1], AttackTarget::Player(P1)),
            (attackers[2], AttackTarget::Battle(siege)),
            (goblin, AttackTarget::Planeswalker(liliana)),
        ];
        attack_each(&mut r, &attacks);
        to_blocks(&mut r, P1);
        r.declare_blockers(&[(blocker, attackers[1])])
            .expect("block");
        r.combat_damage();
        assert_eq!(r.life(P1), 18, "{case}");
        let loyalty = r.state().objects[&liliana].loyalty(Reader::Outside);
        let defense = r.state().objects[&siege].defense(Reader::Outside);
        assert_eq!((loyalty, defense), (Some(3), Some(6)), "{case}");
        // A creature that died has no damage marked on it either.
        let damage = [blocker, attackers[1]].map(|id| (zone(&r, id), marked(&r, id)));
        assert_eq!(damage, [(Zone::Battlefield, 0); 2], "{case}");

        // A second combat of the same turn, then the first one of the next turn.
        pass_to(&mut r, P0, Phase::PostCombatMain);
        refill(&mut r, P0);
        r.cast(assault).resolve();
        attack(&mut r, &attackers, P1);
        to_blocks(&mut r, P1);
        r.declare_blockers(&[]).expect("no blocks");
        r.combat_damage();
        assert_eq!(r.life(P1), 18, "{case}: the second combat");
        pass_to(&mut r, P1, Phase::PreCombatMain);
        attack(&mut r, &[blocker], P0);
        to_blocks(&mut r, P0);
        r.declare_blockers(&[]).expect("no blocks");
        r.combat_damage();
        assert_eq!(r.life(P0), 18, "{case}: over by the next turn");
    }
}

// "All combat damage", in an opponent's combat: what P1's creatures deal to P0, to P2, to
// P0's planeswalker and to the creatures that block, and what those deal back.
#[test]
fn fog_effects_cover_every_player_in_an_opponents_combat() {
    for (name, from) in FOGS {
        let mut s = table(3);
        let fog = card(&mut s, P0, name, from);
        let giants = [(); 5].map(|()| card(&mut s, P1, "Hill Giant", Zone::Battlefield));
        let [mine, theirs] =
            [P0, P2].map(|player| card(&mut s, player, "Grizzly Bears", Zone::Battlefield));
        let liliana = card(&mut s, P0, "Liliana of the Veil", Zone::Battlefield);
        let mut r = s.build();
        pass_to(&mut r, P1, Phase::PreCombatMain);
        let attacks = [
            (giants[0], AttackTarget::Player(P0)),
            (giants[1], AttackTarget::Player(P2)),
            (giants[2], AttackTarget::Player(P0)),
            (giants[3], AttackTarget::Player(P2)),
            (giants[4], AttackTarget::Planeswalker(liliana)),
        ];
        attack_each(&mut r, &attacks);
        // P2 and P0 each block one Giant and leave another one unblocked.
        to_blocks(&mut r, P2);
        r.declare_blockers(&[(theirs, giants[3])])
            .expect("P2 blocks");
        r.declare_blockers(&[(mine, giants[2])]).expect("P0 blocks");

        priority(&mut r, P0);
        refill(&mut r, P0);
        use_fog(&mut r, fog);
        r.combat_damage();
        let life = [P0, P1, P2].map(|player| r.life(player));
        assert_eq!(life, [20; 3], "{name} from {from:?}");
        // Three damage would put a Bears or Liliana into the graveyard.
        let damage =
            [mine, theirs, liliana, giants[2], giants[3]].map(|id| (zone(&r, id), marked(&r, id)));
        let unharmed = [(Zone::Battlefield, 0); 5];
        assert_eq!(damage, unharmed, "{name} from {from:?}");
    }
}

// CR 602.2: only the Kami's controller activates its ability: not P1, until they steal
// it. The sacrifice is the whole cost: the Kami is tapped, and P1 has no mana in combat.
#[test]
fn kami_of_false_hope_works_for_a_new_controller() {
    let mut s = table(2);
    let kami = card(&mut s, P0, "Kami of False Hope", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let treason = card(&mut s, P1, "Act of Treason", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    assert!(r.act(activation(kami, 0)).is_err(), "P0 controls it");
    r.cast(treason).target_object(kami).resolve();
    attack(&mut r, &[kami, giant], P0);
    use_fog(&mut r, kami);
    r.combat_damage();
    assert_eq!(r.life(P0), 20);
}

// CR 702.34a: cast from the graveyard for {2}{G}, the card is exiled whether it resolves,
// is countered or would return to hand. From hand it costs {1}{G} and goes to the
// graveyard.
#[test]
fn moments_peace_flashback_costs_three_and_exiles_the_card() {
    for (from, response, left, ends_in, life) in [
        (Zone::Hand, None, 2, Zone::Graveyard, 20),
        (Zone::Graveyard, None, 1, Zone::Exile, 20),
        (Zone::Graveyard, Some("Counterspell"), 1, Zone::Exile, 17),
        (Zone::Graveyard, Some("Unsubstantiate"), 1, Zone::Exile, 17),
    ] {
        let mut s = table(2);
        let peace = card(&mut s, P0, "Moment's Peace", from);
        let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
        let response = response.map(|name| card(&mut s, P1, name, Zone::Hand));
        let mut r = s.build();
        pass_to(&mut r, P1, Phase::PreCombatMain);
        assert_eq!(pool(&r, P0), 0);
        add_mana(&mut r, P0, ManaType::Colorless, 3);
        priority(&mut r, P0);
        assert!(!announce(&mut r, peace), "it takes one green mana");
        add_mana(&mut r, P0, ManaType::Green, 1);
        r.cast(peace).commit();
        assert_eq!(pool(&r, P0), left);
        if let Some(response) = response {
            priority(&mut r, P1);
            refill(&mut r, P1);
            r.cast(response).target_object(peace).commit();
        }
        finish(&mut r);
        assert_eq!(zone(&r, peace), ends_in);
        attack(&mut r, &[giant], P0);
        r.combat_damage();
        assert_eq!(r.life(P0), life);
    }
}

// ---- Zur the Enchanter: "Flying / Whenever Zur attacks, you may search your library for
// an enchantment card with mana value 3 or less, put it onto the battlefield, then
// shuffle." ----

/// Zur in `from` and `library` among P0's Forests, in the given order.
fn zur_search(s: &mut GameScenario, from: Zone, library: &[&str]) -> (ObjectId, Vec<ObjectId>) {
    let zur = card(s, P0, "Zur the Enchanter", from);
    let library = library
        .iter()
        .map(|name| card(s, P0, name, Zone::Library))
        .collect();
    (zur, library)
}

/// Zur has attacked. The attacking player decides on the "may"; returns the events of
/// that decision.
#[track_caller]
fn decide_search(r: &mut GameRunner, accept: bool) -> Vec<GameEvent> {
    let you = r.state().active_player;
    let prompt = &r.state().waiting_for;
    assert_eq!(r.state().stack.len(), 1, "only Zur's attack: {prompt:?}");
    r.resolve_top();
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == you
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept })
        .expect("may search")
        .events
}

/// The attacking player searches for one of the `expected` cards.
#[track_caller]
fn assert_found(r: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::SearchChoice {
        player,
        cards,
        count: 1,
        reveal: false,
        ..
    } = &r.state().waiting_for
    else {
        panic!("{:?}", r.state().waiting_for);
    };
    assert_eq!(*player, r.state().active_player);
    assert_eq!(cards.len(), expected.len(), "{cards:?} vs {expected:?}");
    assert!(expected.iter().all(|id| cards.contains(id)));
}

/// The players who shuffled their library.
fn shuffled(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

#[test]
fn zur_searches_for_an_enchantment_of_mana_value_three_or_less() {
    let names = [
        "Rhystic Study",
        "Courser of Kruphix",
        "Pacifism",
        "Holy Strength",
        // CR 202.3a: a land has no mana cost, so its mana value is 0.
        "Urza's Saga",
        "Control Magic",
        "Sphere of Safety",
        "Mind Stone",
        "Grizzly Bears",
    ];
    // CR 701.23b: the player may also fail to find.
    let choices = [(true, Some(1)), (true, None), (false, None)];
    for (case, (accept, picked)) in choices.into_iter().enumerate() {
        let mut s = table(2);
        let liliana = card(&mut s, P1, "Liliana of the Veil", Zone::Battlefield);
        let siege = card(&mut s, P0, "Invasion of Ikoria", Zone::Battlefield);
        // Only the library is searched.
        card(&mut s, P0, "Pacifism", Zone::Graveyard);
        let (zur, library) = zur_search(&mut s, Zone::Battlefield, &names);
        let mut r = s.build();
        // CR 508.3a: the ability triggers whatever he attacks.
        let targets = [
            AttackTarget::Player(P1),
            AttackTarget::Planeswalker(liliana),
            AttackTarget::Battle(siege),
        ];
        attack_each(&mut r, &[(zur, targets[case])]);
        let mut events = decide_search(&mut r, accept);
        assert!(r.state().objects[&zur].has_keyword(&Keyword::Flying));
        let picked = picked.map(|index: usize| library[index]);
        if accept {
            assert_found(&r, &library[..5]);
            let cards = picked.into_iter().collect();
            let search = r.act(GameAction::SelectCards { cards }).expect("search");
            events.extend(search.events);
        }
        settled(&r);
        let expected = if accept { vec![P0] } else { vec![] };
        assert_eq!(shuffled(&events), expected, "only a search shuffles");
        for id in library {
            let found = picked == Some(id);
            let expected = if found {
                Zone::Battlefield
            } else {
                Zone::Library
            };
            let object = &r.state().objects[&id];
            assert_eq!(object.zone, expected);
            assert!(!found || (object.controller == P0 && !object.tapped));
        }
        let combat = r.state().combat.as_ref().expect("combat");
        assert_eq!(combat.attackers.len(), 1, "only Zur");
    }
}

// CR 303.4f: P0 chooses the host as the Aura enters. Nothing is targeted, so an
// opponent's creature with hexproof can be chosen, and so can a player.
#[test]
fn zur_lets_you_choose_what_a_found_aura_enchants() {
    for (name, on_player) in [("Pacifism", false), ("Curse of Predation", true)] {
        let mut s = table(2);
        let bogle = card(&mut s, P1, "Slippery Bogle", Zone::Battlefield);
        let crow = card(&mut s, P1, "Storm Crow", Zone::Battlefield);
        let (zur, library) = zur_search(&mut s, Zone::Hand, &[name]);
        let aura = library[0];
        let mut r = s.build();
        assert!(r.state().objects[&bogle].has_keyword(&Keyword::Hexproof));
        // Neither entering nor blocking triggers him. Flying, he can block the Crow.
        r.cast(zur).commit();
        finish(&mut r);
        pass_to(&mut r, P1, Phase::PreCombatMain);
        attack(&mut r, &[crow], P0);
        to_blocks(&mut r, P0);
        r.declare_blockers(&[(zur, crow)]).expect("block");
        settled(&r);
        pass_to(&mut r, P0, Phase::PreCombatMain);
        attack(&mut r, &[zur], P1);
        decide_search(&mut r, true);
        select(&mut r, &[aura]);
        let WaitingFor::ReturnAsAuraTarget {
            player: P0,
            legal_targets,
            ..
        } = r.state().waiting_for.clone()
        else {
            panic!("{name}: {:?}", r.state().waiting_for);
        };
        let hosts: Vec<_> = if on_player {
            [P0, P1].map(TargetRef::Player).to_vec()
        } else {
            [zur, bogle, crow].map(TargetRef::Object).to_vec()
        };
        assert_eq!(legal_targets.len(), hosts.len(), "{legal_targets:?}");
        assert!(hosts.iter().all(|host| legal_targets.contains(host)));
        let (target, expected) = if on_player {
            (TargetRef::Player(P1), AttachTarget::Player(P1))
        } else {
            (TargetRef::Object(bogle), AttachTarget::Object(bogle))
        };
        choose(&mut r, target);
        settled(&r);
        assert_eq!(zone(&r, aura), Zone::Battlefield);
        assert_eq!(host(&r, aura), Some(expected));
    }
}

// CR 109.5: "you" is Zur's controller: P1, who steals him from P0.
#[test]
fn zur_searches_his_new_controllers_library() {
    let mut s = table(2);
    let (zur, _) = zur_search(&mut s, Zone::Battlefield, &["Rhystic Study"]);
    let study = card(&mut s, P1, "Rhystic Study", Zone::Library);
    let piker = card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let treason = card(&mut s, P1, "Act of Treason", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    r.cast(treason).target_object(zur).resolve();
    attack(&mut r, &[zur, bears], P0);
    let mut events = decide_search(&mut r, true);
    assert_found(&r, &[study]);
    let cards = vec![study];
    let search = r.act(GameAction::SelectCards { cards }).expect("search");
    events.extend(search.events);
    settled(&r);
    assert_eq!(shuffled(&events), [P1]);
    assert_eq!(zone(&r, study), Zone::Battlefield);
    assert_eq!(r.state().objects[&study].controller, P1);
    to_blocks(&mut r, P0);
    let block = r.declare_blockers(&[(piker, zur)]);
    assert!(block.is_err(), "P0's Piker blocked a flier");
    r.declare_blockers(&[(piker, bears)])
        .expect("block the Bears");
}

// CR 303.4g: Daybreak Coronet enchants a "creature with another Aura attached to it".
// With none on the battlefield it stays in the library. With one, the second attack of
// the turn finds it again and it enters there.
#[test]
fn zur_leaves_an_aura_with_nothing_to_enchant_in_the_library() {
    let mut s = table(2);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let strength = card(&mut s, P0, "Holy Strength", Zone::Hand);
    let assault = card(&mut s, P0, "Relentless Assault", Zone::Hand);
    let (zur, library) = zur_search(&mut s, Zone::Battlefield, &["Daybreak Coronet"]);
    let coronet = library[0];
    let mut r = s.build();
    for enchanted in [false, true] {
        if enchanted {
            pass_to(&mut r, P0, Phase::PostCombatMain);
            refill(&mut r, P0);
            r.cast(strength).target_object(bears).resolve();
            r.cast(assault).resolve();
        }
        attack(&mut r, &[zur, bears], P1);
        decide_search(&mut r, true);
        assert_found(&r, &[coronet]);
        select(&mut r, &[coronet]);
        settled(&r);
        if enchanted {
            assert_eq!(host(&r, coronet), Some(AttachTarget::Object(bears)));
        } else {
            assert_eq!(zone(&r, coronet), Zone::Library);
        }
    }
    // Only Zur's own attack triggers, not one by the Bears alone.
    pass_to(&mut r, P0, Phase::PreCombatMain);
    attack(&mut r, &[bears], P1);
    settled(&r);
}

// ---- Silver Shroud Costume: "Flash / When this Equipment enters, attach it to target
// creature you control. That creature gains shroud until end of turn. / Equipped
// creature can't be blocked. / Equip {3}" ----

#[test]
fn silver_shroud_costume_attaches_to_its_target_on_entering() {
    let mut s = table(2);
    let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let piker = card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
    let giant = card(&mut s, P0, "Hill Giant", Zone::Battlefield);
    let donate = card(&mut s, P0, "Donate", Zone::Hand);
    let [idle, bonesplitter] =
        [Zone::Battlefield, Zone::Hand].map(|from| card(&mut s, P0, "Bonesplitter", from));
    let murder = card(&mut s, P1, "Murder", Zone::Hand);
    let mut r = s.build();
    // P0 owns the Giant, but P1 controls it.
    r.cast(donate)
        .target_player(P1)
        .target_object(giant)
        .resolve();
    r.cast(costume).commit();
    r.advance_until_stack_empty();
    assert_targets(&mut r, P0, &[bears, piker]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(bears)));
    assert_eq!(host(&r, idle), None, "only the Costume is attached");

    // CR 702.6a: only as a sorcery, so not while a spell is on the stack. Another
    // Equipment entering triggers nothing.
    r.cast(bonesplitter).commit();
    let equip = r.act(activation(costume, 0));
    assert!(equip.is_err(), "with a spell on the stack");
    finish(&mut r);

    // CR 702.18a: nobody can target the Bears this turn.
    priority(&mut r, P1);
    assert!(announce(&mut r, murder));
    assert_targets(&mut r, P1, &[piker, giant]);
    r.act(GameAction::CancelCast).expect("take Murder back");

    attack(&mut r, &[bears, piker], P1);
    to_blocks(&mut r, P1);
    assert!(r.declare_blockers(&[(giant, bears)]).is_err());
    r.declare_blockers(&[]).expect("no blocks");
    r.combat_damage();
    assert_eq!(r.life(P1), 16);

    // Shroud was for the turn; the Costume stays on.
    pass_to(&mut r, P0, Phase::PostCombatMain);
    assert!(r.state().objects[&bears].has_keyword(&Keyword::Shroud));
    pass_to(&mut r, P1, Phase::Upkeep);
    assert!(!r.state().objects[&bears].has_keyword(&Keyword::Shroud));
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(bears)));

    // It moves for {3}, to a creature you control, on your own turn only.
    priority(&mut r, P0);
    refill(&mut r, P0);
    let equip = r.act(activation(costume, 0));
    assert!(equip.is_err(), "in P1's upkeep");
    pass_to(&mut r, P0, Phase::PreCombatMain);
    add_mana(&mut r, P0, ManaType::Colorless, 4);
    r.act(activation(costume, 0)).expect("equip");
    assert_targets(&mut r, P0, &[bears, piker]);
    choose(&mut r, TargetRef::Object(piker));
    finish(&mut r);
    assert_eq!(pool(&r, P0), 1);
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(piker)));
    assert_eq!(host(&r, idle), None, "only the Costume moves");

    // "Equipped creature" is the one with the Costume: the Bears, with the Bonesplitter,
    // can be blocked.
    r.act(activation(bonesplitter, 0))
        .expect("equip Bonesplitter");
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);
    assert_eq!(host(&r, bonesplitter), Some(AttachTarget::Object(bears)));
    attack(&mut r, &[bears, piker], P1);
    to_blocks(&mut r, P1);
    assert!(r.declare_blockers(&[(giant, piker)]).is_err());
    r.declare_blockers(&[(giant, bears)])
        .expect("block the Bears");
}

// "Flash", on an opponent's turn: the shroud is for that turn, the Costume stays on.
#[test]
fn silver_shroud_costume_flashes_in_on_an_opponents_turn() {
    let mut s = table(2);
    let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let piker = card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let murder = card(&mut s, P1, "Murder", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    priority(&mut r, P0);
    refill(&mut r, P0);
    r.cast(costume).commit();
    r.advance_until_stack_empty();
    assert_targets(&mut r, P0, &[bears, piker]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(bears)));

    priority(&mut r, P1);
    refill(&mut r, P1);
    assert!(announce(&mut r, murder));
    assert_targets(&mut r, P1, &[piker, giant]);
    r.act(GameAction::CancelCast).expect("take Murder back");

    // P0's next turn.
    pass_to(&mut r, P0, Phase::PreCombatMain);
    let shroud = r.state().objects[&bears].has_keyword(&Keyword::Shroud);
    assert!(!shroud, "it ended with P1's turn");
    attack(&mut r, &[bears, piker], P1);
    to_blocks(&mut r, P1);
    let block = r.declare_blockers(&[(giant, bears)]);
    assert!(block.is_err(), "P1 blocked the Bears");
    r.declare_blockers(&[(giant, piker)])
        .expect("block the Piker");
}

// CR 109.5: "you" is the Costume's controller: P1, who takes it from P0's graveyard.
#[test]
fn silver_shroud_costume_works_for_a_new_controller() {
    let mut s = table(2);
    let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Graveyard);
    let piker = card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
    let [bears, giant, goblin] = ["Grizzly Bears", "Hill Giant", "Raging Goblin"]
        .map(|name| card(&mut s, P1, name, Zone::Battlefield));
    let beacon = card(&mut s, P1, "Beacon of Unrest", Zone::Hand);
    let mut r = s.build();
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    r.cast(beacon).target_object(costume).commit();
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&costume].controller, P1);
    assert_targets(&mut r, P1, &[bears, giant, goblin]);
    choose(&mut r, TargetRef::Object(bears));
    finish(&mut r);

    attack(&mut r, &[bears, giant], P0);
    to_blocks(&mut r, P0);
    let block = r.declare_blockers(&[(piker, bears)]);
    assert!(block.is_err(), "P0 blocked the Bears");
    r.declare_blockers(&[]).expect("no blocks");

    pass_to(&mut r, P1, Phase::PostCombatMain);
    refill(&mut r, P1);
    r.act(activation(costume, 0)).expect("equip");
    // The Bears still has shroud.
    assert_targets(&mut r, P1, &[giant, goblin]);
    choose(&mut r, TargetRef::Object(giant));
    finish(&mut r);
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(giant)));
}

// "Equipped creature", whoever controls it. CR 301.5d: the Costume stays P0's. "Can't be
// blocked": not by a flier, nor by two creatures.
#[test]
fn silver_shroud_costume_still_works_on_a_stolen_creature() {
    let mut s = table(2);
    let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let [giant, angel] =
        ["Hill Giant", "Serra Angel"].map(|name| card(&mut s, P0, name, Zone::Battlefield));
    let piker = card(&mut s, P1, "Goblin Piker", Zone::Battlefield);
    let treason = card(&mut s, P1, "Act of Treason", Zone::Hand);
    let mut r = s.build();
    r.cast(costume).target_object(bears).resolve();
    settled(&r);

    // The shroud ended with P0's turn.
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    r.cast(treason).target_object(bears).resolve();
    settled(&r);
    assert_eq!(
        [bears, costume].map(|id| r.state().objects[&id].controller),
        [P1, P0]
    );
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(bears)));

    attack(&mut r, &[bears, piker], P0);
    to_blocks(&mut r, P0);
    assert_unblockable(&mut r, bears, &[giant, angel]);
    r.declare_blockers(&[(angel, piker)])
        .expect("block the Piker");
    r.combat_damage();
    assert_eq!(r.life(P0), 18);
}

// CR 509.1h: a blocked creature stays blocked.
#[test]
fn silver_shroud_costume_does_not_unblock_a_blocked_creature() {
    let mut s = table(2);
    let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Hand);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let giant = card(&mut s, P1, "Hill Giant", Zone::Battlefield);
    let mut r = s.build();
    attack(&mut r, &[bears], P1);
    to_blocks(&mut r, P1);
    r.declare_blockers(&[(giant, bears)]).expect("block");
    refill(&mut r, P0);
    r.cast(costume).target_object(bears).resolve();
    finish(&mut r);
    assert_eq!(host(&r, costume), Some(AttachTarget::Object(bears)));
    r.combat_damage();
    assert_eq!((r.life(P1), marked(&r, giant)), (20, 2));
}

// CR 608.2b + CR 609.3: an illegal target stops both instructions; a Costume that is
// gone stops only the attaching.
#[test]
fn silver_shroud_costume_trigger_does_what_it_still_can() {
    for (response, on_costume) in [("Disenchant", true), ("Ray of Command", false)] {
        let mut s = table(2);
        let costume = card(&mut s, P0, "Silver Shroud Costume", Zone::Hand);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P0, "Goblin Piker", Zone::Battlefield);
        let spell = card(&mut s, P1, response, Zone::Hand);
        let mut r = s.build();
        r.cast(costume).commit();
        r.advance_until_stack_empty();
        choose(&mut r, TargetRef::Object(bears));
        priority(&mut r, P1);
        let target = if on_costume { costume } else { bears };
        r.cast(spell).target_object(target).commit();
        r.resolve_top();
        assert_eq!(r.state().stack.len(), 1, "the trigger is still there");
        finish(&mut r);
        assert_eq!(host(&r, costume), None);
        assert_eq!(zone(&r, costume) == Zone::Graveyard, on_costume);
        let shroud = r.state().objects[&bears].has_keyword(&Keyword::Shroud);
        assert_eq!(shroud, on_costume);
    }
}

// ---- Naktamun Lorespinner: "At the beginning of your upkeep, if a player has one or
// fewer cards in hand, this creature becomes prepared." Its prepare spell is Wheel of
// Fortune {2}{R}, Sorcery: "Each player discards their hand, then draws seven
// cards." ----

/// Before P0's upkeep, with `hands` Forests in each player's hand.
fn lorespinner(hands: &[usize]) -> (GameScenario, ObjectId) {
    let mut s = table(hands.len() as u8);
    s.at_phase(Phase::Untap);
    let id = card(&mut s, P0, "Naktamun Lorespinner", Zone::Battlefield);
    for (player, count) in hands.iter().enumerate() {
        for _ in 0..*count {
            card(&mut s, PlayerId(player as u8), "Forest", Zone::Hand);
        }
        for _ in 0..12 {
            card(&mut s, PlayerId(player as u8), "Forest", Zone::Library);
        }
    }
    (s, id)
}

fn prepared(r: &GameRunner, id: ObjectId) -> bool {
    r.state().objects[&id].prepared.is_some()
}

/// The copies of the prepare spell in exile.
fn wheels(r: &GameRunner) -> usize {
    let objects = r.state().objects.values();
    objects
        .filter(|o| o.name == "Wheel of Fortune" && o.zone == Zone::Exile)
        .count()
}

fn may_cast_wheel(r: &GameRunner, player: PlayerId, id: ObjectId) -> bool {
    r.state().waiting_for.acting_player() == Some(player)
        && engine::ai_support::legal_actions(r.state())
            .iter()
            .any(|a| matches!(a, GameAction::CastPreparedCopy { source } if *source == id))
}

// "A player" is any player, you included, and it is your upkeep that counts.
#[test]
fn naktamun_lorespinner_reads_every_players_hand() {
    for (hands, triggers) in [
        ([2, 2, 2], false),
        ([1, 2, 2], true),
        ([2, 2, 1], true),
        ([2, 0, 3], true),
    ] {
        let (mut s, id) = lorespinner(&hands);
        // It has a prepare spell too, but only "this creature" becomes prepared.
        let other = card(&mut s, P0, "Encouraging Aviator", Zone::Battlefield);
        let mut r = s.build();
        r.advance_to_upkeep();
        assert_eq!(r.state().phase, Phase::Upkeep);
        assert_eq!(r.state().stack.len(), usize::from(triggers), "{hands:?}");
        finish(&mut r);
        assert_eq!(
            (prepared(&r, id), prepared(&r, other), wheels(&r)),
            (triggers, false, usize::from(triggers))
        );
    }
}

// CR 603.4: with everyone above one card by then, nothing happens.
#[test]
fn naktamun_lorespinner_checks_the_hands_again_on_resolution() {
    for draws in [true, false] {
        let (mut s, id) = lorespinner(&[2, 0]);
        let recall = card(&mut s, P1, "Ancestral Recall", Zone::Hand);
        let mut r = s.build();
        r.advance_to_upkeep();
        assert_eq!(r.state().stack.len(), 1);
        if draws {
            priority(&mut r, P1);
            refill(&mut r, P1);
            r.cast(recall).target_player(P1).commit();
            r.resolve_top();
            assert_eq!(hand(&r, P1), 3);
        }
        finish(&mut r);
        assert_eq!(prepared(&r, id), !draws);
    }
}

// CR 723.3a + CR 723.3c: one copy, however often it would become prepared, cast at
// sorcery speed for {2}{R}. Casting it unprepares the Lorespinner.
#[test]
fn naktamun_lorespinner_casts_one_wheel_of_fortune() {
    let (s, id) = lorespinner(&[0, 1]);
    let mut r = s.build();
    r.advance_to_upkeep();
    finish(&mut r);
    assert!(prepared(&r, id));
    pass_to(&mut r, P1, Phase::Upkeep);
    assert!(r.state().stack.is_empty(), "only your upkeep");
    pass_to(&mut r, P0, Phase::Upkeep);
    assert_eq!(r.state().stack.len(), 1, "P0 holds one card");
    refill(&mut r, P0);
    finish(&mut r);
    assert_eq!((prepared(&r, id), wheels(&r)), (true, 1));
    assert!(!may_cast_wheel(&r, P0, id), "a sorcery");

    pass_to(&mut r, P0, Phase::PreCombatMain);
    add_mana(&mut r, P0, ManaType::Colorless, 3);
    assert!(!may_cast_wheel(&r, P0, id), "it takes one red mana");
    add_mana(&mut r, P0, ManaType::Red, 1);
    assert!(may_cast_wheel(&r, P0, id));
    let held = [P0, P1].map(|player| hand(&r, player));
    r.act(GameAction::CastPreparedCopy { source: id })
        .expect("cast the copy");
    assert_eq!(pool(&r, P0), 1);
    assert_eq!((prepared(&r, id), r.state().stack.len()), (false, 1));
    finish(&mut r);
    for (player, held) in [P0, P1].into_iter().zip(held) {
        assert!(held > 0);
        assert_eq!(hand(&r, player), 7);
        assert_eq!(r.state().players[player.0 as usize].graveyard.len(), held);
    }
    assert_eq!(wheels(&r), 0);
}

// "Each player", with three of them: an empty hand and one of more than seven cards.
// CR 701.9a: they are discarded, so Megrim deals P2 two damage for each of nine cards.
#[test]
fn naktamun_lorespinners_wheel_of_fortune_replaces_every_hand() {
    let (mut s, id) = lorespinner(&[2, 0, 9]);
    card(&mut s, P0, "Megrim", Zone::Battlefield);
    let mut r = s.build();
    r.advance_to_upkeep();
    finish(&mut r);
    pass_to(&mut r, P0, Phase::PreCombatMain);
    refill(&mut r, P0);
    let players = [P0, P1, P2];
    assert_eq!(players.map(|player| hand(&r, player)), [3, 0, 9]);
    r.act(GameAction::CastPreparedCopy { source: id })
        .expect("cast the copy");
    finish(&mut r);
    let discarded = players.map(|p| r.state().players[p.0 as usize].graveyard.len());
    assert_eq!(discarded, [3, 0, 9], "each discarded their hand");
    assert_eq!(players.map(|player| r.life(player)), [20, 20, 2], "Megrim");
    let drawn = players.map(|player| hand(&r, player));
    assert_eq!(drawn, [7; 3], "each drew seven");
}

// CR 109.5: "your upkeep" is its controller's. P0 owns it and donates it to P1.
#[test]
fn naktamun_lorespinner_triggers_in_its_new_controllers_upkeep() {
    let (mut s, id) = lorespinner(&[0, 0]);
    s.at_phase(Phase::PreCombatMain);
    let donate = card(&mut s, P0, "Donate", Zone::Hand);
    let mut r = s.build();
    r.cast(donate).target_player(P1).target_object(id).resolve();
    settled(&r);
    pass_to(&mut r, P1, Phase::Upkeep);
    assert_eq!(r.state().stack.len(), 1, "P1's upkeep");
    finish(&mut r);
    assert!(prepared(&r, id));
    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    assert!(may_cast_wheel(&r, P1, id));
    pass_to(&mut r, P0, Phase::Upkeep);
    assert_eq!(hand(&r, P0), 0);
    assert!(r.state().stack.is_empty(), "not P0's upkeep");
}

// CR 723.3c: the current controller may cast the copy. It lasts while the creature is
// on the battlefield and prepared, abilities or not.
#[test]
fn naktamun_lorespinners_copy_follows_the_creature() {
    let (mut s, id) = lorespinner(&[0, 0]);
    let humble = card(&mut s, P0, "Humble", Zone::Hand);
    let treason = card(&mut s, P1, "Act of Treason", Zone::Hand);
    let murder = card(&mut s, P1, "Murder", Zone::Hand);
    let mut r = s.build();
    r.advance_to_upkeep();
    finish(&mut r);
    refill(&mut r, P0);
    r.cast(humble).target_object(id).resolve();
    assert_eq!((stats(&r, id), prepared(&r, id)), ((0, 1), true));

    pass_to(&mut r, P1, Phase::PreCombatMain);
    refill(&mut r, P1);
    assert!(!may_cast_wheel(&r, P1, id));
    r.cast(treason).target_object(id).resolve();
    assert_eq!(r.state().objects[&id].controller, P1);
    assert!(may_cast_wheel(&r, P1, id));
    r.cast(murder).target_object(id).resolve();
    assert_eq!((zone(&r, id), wheels(&r)), (Zone::Graveyard, 0));
}

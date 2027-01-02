//! Tests for the P2 central reach gates (CR 801.3/801.4/801.10/801.11-engine/508.7e).
//!
//! Production entries per `card-test`: spell casts (`runner.cast`), the
//! declare-attackers action, trigger/ability resolution, and the layer
//! evaluator; completion boundary = settled prompt/event + asserted game
//! state. Fixtures build N-seat states with `format_config.range_of_influence`
//! set directly (P1-established legitimate setup: no engine path re-validates
//! the config mid-game) and seed the snapshot through the production
//! turn-begin entry (`start_game_skip_mulligan`), then stage boards and move
//! to main phase. Five or six seats everywhere range must differ from
//! "everyone". Every negative names its paired positive reach-guard.
//!
//! Real-card fixtures (verbatim Oracle from MTGJSON 5.3.0+20261124):
//! Lava Axe, Pyroclasm, Coat of Arms, Bonepicker Skirge, Exsanguinate,
//! Flame Rift, Suture Priest; vanilla Runeclaw Bear bodies (null text).

use std::collections::{BTreeMap, BTreeSet};

use crate::game::scenario::{GameRunner, GameScenario};
use crate::game::{engine, layers, players, quantity, range, targeting, turns};
use crate::types::ability::{
    Effect, PlayerFilter, QuantityExpr, QuantityRef, ResolvedAbility, TargetFilter, TargetRef,
};
use crate::types::actions::GameAction;
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::format::{FormatConfig, RangeOfInfluenceConfig};
use crate::types::game_state::{GameState, StackEntry, StackEntryKind, WaitingFor};
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use crate::types::phase::Phase;
use crate::types::player::{PlayerId, PlayerStatus};
use crate::types::zones::Zone;

const LAVA_AXE: &str = "Lava Axe deals 5 damage to target player or planeswalker.";
const PYROCLASM: &str = "Pyroclasm deals 2 damage to each creature.";
const COAT_OF_ARMS: &str = "Each creature gets +1/+1 for each other creature on the battlefield that shares at least one creature type with it. (For example, if two Goblin Warriors and a Goblin Shaman are on the battlefield, each gets +2/+2.)";
const BONEPICKER_SKIRGE: &str =
    "Flying\nCorrupted — As long as an opponent has three or more poison counters, this creature has deathtouch and lifelink.";
const EXSANGUINATE: &str =
    "Each opponent loses X life. You gain life equal to the life lost this way.";
const FLAME_RIFT: &str = "Flame Rift deals 4 damage to each player.";
const SUTURE_PRIEST: &str = "Whenever another creature you control enters, you may gain 1 life.\nWhenever a creature an opponent controls enters, you may have that player lose 1 life.";

fn p(id: u8) -> PlayerId {
    PlayerId(id)
}

/// An N-seat standard game with `default_range` for every seat except the
/// per-seat `overrides`. Mirrors the P1 helper: the config is set directly
/// (legitimate fixture setup per P1 V-08).
fn n_seat_limited(seats: u8, default_range: u8, overrides: BTreeMap<PlayerId, u8>) -> GameScenario {
    let mut config = FormatConfig::standard();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range,
        player_overrides: overrides,
    }));
    GameScenario::new_with_format(config, seats, 42)
}

fn six_seat_range_one() -> GameScenario {
    n_seat_limited(6, 1, BTreeMap::new())
}

fn five_seat_range_one() -> GameScenario {
    n_seat_limited(5, 1, BTreeMap::new())
}

/// Seed the snapshot through the production turn-begin entry, then move to a
/// main-phase Priority window for P0 (sorcery timing). Staged hands and
/// boards survive `start_game_skip_mulligan` (it sets turn/phase/order plus
/// the snapshot; scenario states carry no libraries, so no mulligan deals).
fn begin_limited(runner: &mut GameRunner) {
    let result = engine::start_game_skip_mulligan(runner.state_mut());
    assert!(
        result.events.iter().any(|event| matches!(
            event,
            GameEvent::TurnStarted {
                player_id,
                turn_number: 1
            } if *player_id == p(0)
        )),
        "turn 1 must begin for P0"
    );
    assert!(
        runner.state().range_snapshot.is_some(),
        "limited range must snapshot at turn begin"
    );
    let state = runner.state_mut();
    state.phase = Phase::PreCombatMain;
    state.active_player = p(0);
    state.priority_player = p(0);
    state.waiting_for = WaitingFor::Priority { player: p(0) };
}

fn in_range_set(state: &GameState, observer: PlayerId) -> BTreeSet<PlayerId> {
    state
        .range_snapshot
        .as_ref()
        .expect("limited range must snapshot")
        .0
        .get(&observer)
        .expect("observer must have a snapshot entry")
        .clone()
}

fn add_mana(state: &mut GameState, player: PlayerId, color: ManaType, count: usize) {
    let player_data = state.players.iter_mut().find(|p| p.id == player).unwrap();
    for _ in 0..count {
        player_data.mana_pool.add(ManaUnit {
            color,
            source_id: ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
    }
}

fn set_mana_cost(state: &mut GameState, spell: ObjectId, shards: Vec<ManaCostShard>, generic: u32) {
    state.objects.get_mut(&spell).unwrap().mana_cost = ManaCost::Cost { shards, generic };
}

fn set_poison(state: &mut GameState, player: PlayerId, count: u32) {
    state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .unwrap()
        .poison_counters = count;
}

/// V-P2-01: Lava Axe cannot target an out-of-range player; in-range players
/// are targetable (CR 801.4). Production entry: announcement of a real Lava
/// Axe cast on a 6-seat range-1 board (P0's set is {P0, P1, P5}).
/// Revert-failing: drop the G3 conjunct and P3 is offered / the P3 cast
/// resolves.
#[test]
fn lava_axe_refuses_out_of_range_player_and_hits_in_range_player() {
    let mut scenario = six_seat_range_one();
    let axe = scenario
        .add_spell_to_hand_from_oracle(p(0), "Lava Axe", false, LAVA_AXE)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(0)),
        BTreeSet::from([p(0), p(1), p(5)]),
        "P0 at range 1 on six seats reaches self plus both neighbors"
    );
    set_mana_cost(runner.state_mut(), axe, vec![ManaCostShard::Red], 4);
    add_mana(runner.state_mut(), p(0), ManaType::Red, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 4);

    // Slot legal set: drive the cast to TargetSelection and inspect the slot.
    let card_id = runner.state().objects[&axe].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: axe,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("pool-funded Lava Axe reaches target selection");
    let slots = match &result.waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.clone(),
        other => panic!("expected TargetSelection, got {other:?}"),
    };
    assert_eq!(slots.len(), 1, "Lava Axe declares one target slot");
    let offered: Vec<PlayerId> = slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            _ => None,
        })
        .collect();
    assert_eq!(
        offered.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(5)]),
        "slot must offer exactly P0's range-1 set {{P0, P1, P5}}, offered: {offered:?}"
    );
    // Hostile: phase out in-range P1 — existence still refuses first (the
    // G3 range conjunct sits after the existence arm, per the hexproof trace
    // discipline). Rebuild the slot view by cancelling and re-announcing.
    runner
        .act(GameAction::CancelCast)
        .expect("cancel returns to Priority");
    runner.state_mut().players[1].status = PlayerStatus::PhasedOut;
    let card_id = runner.state().objects[&axe].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: axe,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("re-announcement reaches target selection");
    let slots = match &result.waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.clone(),
        other => panic!("expected TargetSelection, got {other:?}"),
    };
    let offered: Vec<PlayerId> = slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Player(player) => Some(*player),
            _ => None,
        })
        .collect();
    assert!(
        !offered.contains(&p(1)),
        "phased-out P1 must be refused by the existence arm, offered: {offered:?}"
    );
    // Choosing an unoffered player fails loudly (no silent default).
    let refused = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(p(3))),
    });
    assert!(
        refused.is_err(),
        "choosing out-of-range P3 must be refused, got {refused:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel returns to Priority");
    runner.state_mut().players[1].status = PlayerStatus::Active;

    // Reach-guard: the same Axe targeting in-range P1 resolves for 5 damage,
    // proving announcement, legality, and resolution all complete.
    let outcome = runner.cast(axe).target_player(p(1)).resolve();
    outcome.assert_life_delta(p(1), -5);
    outcome.assert_life_delta(p(3), 0);
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Lava Axe must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
}

/// V-P2-02: Lava Axe cannot target a planeswalker controlled out-of-range
/// (CR 801.4 object half, via the G1 live gate). Production entry: a real
/// Lava Axe cast on a 6-seat range-1 board.
/// Revert-failing: drop the G1 gate and P3's walker is offered.
#[test]
fn lava_axe_refuses_out_of_range_planeswalker_and_hits_in_range_walker() {
    use crate::game::object_reads::Reader;
    use crate::types::counter::CounterType;

    let mut scenario = six_seat_range_one();
    let axe = scenario
        .add_spell_to_hand_from_oracle(p(0), "Lava Axe", false, LAVA_AXE)
        .id();
    // P3's walker (out of P0's range) and P1's walker (in range). Loyalty
    // abilities are fixture bodies; only type/zone/controller matter here.
    let far_walker = scenario
        .add_planeswalker_from_oracle(p(3), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let near_walker = scenario
        .add_planeswalker_from_oracle(p(1), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(runner.state_mut(), axe, vec![ManaCostShard::Red], 4);
    add_mana(runner.state_mut(), p(0), ManaType::Red, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 4);

    let card_id = runner.state().objects[&axe].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: axe,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("pool-funded Lava Axe reaches target selection");
    let slots = match &result.waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.clone(),
        other => panic!("expected TargetSelection, got {other:?}"),
    };
    let offered_objects: Vec<ObjectId> = slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect();
    assert!(
        !offered_objects.contains(&far_walker),
        "P3's walker must be absent, offered: {offered_objects:?}"
    );
    assert!(
        offered_objects.contains(&near_walker),
        "P1's walker must be offered, offered: {offered_objects:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel returns to Priority");

    // Hostile: a stolen walker — controlled in-range (P1), owned
    // out-of-range (P3) — is offered: the controller is the CR 801.2d
    // authority on the battlefield (first branch: `object.controller`).
    // Both fields: Layer 2 recomputes `controller` from `base_controller`.
    let stolen_walker = runner.state_mut().objects.get_mut(&far_walker).unwrap();
    stolen_walker.controller = p(1);
    stolen_walker.base_controller = Some(p(1));
    let card_id = runner.state().objects[&axe].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: axe,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("re-announcement reaches target selection");
    let slots = match &result.waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => target_slots.clone(),
        other => panic!("expected TargetSelection, got {other:?}"),
    };
    let offered_objects: Vec<ObjectId> = slots[0]
        .legal_targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            _ => None,
        })
        .collect();
    assert!(
        offered_objects.contains(&far_walker),
        "controller-in-range stolen walker must be offered, offered: {offered_objects:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel returns to Priority");
    // Restore the hostile's controller swap for the reach-guard below.
    let restored_walker = runner.state_mut().objects.get_mut(&far_walker).unwrap();
    restored_walker.controller = p(3);
    restored_walker.base_controller = Some(p(3));

    // Reach-guard: targeting in-range P1's walker resolves for 5 loyalty
    // damage (8 -> 3), proving the object half completes.
    let outcome = runner.cast(axe).target_object(near_walker).resolve();
    let loyalty = outcome
        .state()
        .objects
        .get(&near_walker)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied()
        })
        .unwrap_or(0);
    assert_eq!(loyalty, 3, "P1's walker must take 5 loyalty damage");
    let far_loyalty = outcome
        .state()
        .objects
        .get(&far_walker)
        .and_then(|obj| {
            obj.counters(Reader::Outside)
                .get(&CounterType::Loyalty)
                .copied()
        })
        .unwrap_or(0);
    assert_eq!(far_loyalty, 8, "P3's walker must be untouched");
}

/// V-P2-03: stack-spell targeting keys on `entry.controller` (CR 801.4, G4).
/// Mechanic-level pin: out-of-range caster's spell refused, in-range
/// offered. Hostile: the resolving stack entry (invisible to
/// `object_in_range`) is covered — refused when out-of-range, offered when
/// in-range (first branch: entry-kind match, so only the range conjunct
/// can refuse it).
/// Revert-failing: drop the G4 conjunct and both P3 spells are offered.
#[test]
fn stack_spell_targeting_keys_on_entry_controller() {
    use crate::types::game_state::CastingVariant;
    use crate::types::identifiers::CardId;

    fn stage_spell_on_stack(state: &mut GameState, controller: PlayerId, name: &str) -> ObjectId {
        let id = crate::game::zones::create_object(
            state,
            CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Stack,
        );
        let spell_obj = state.objects.get_mut(&id).unwrap();
        spell_obj.card_types.core_types.push(CoreType::Sorcery);
        spell_obj.base_card_types = spell_obj.card_types.clone();
        state.stack.push_back(StackEntry {
            id,
            source_id: id,
            controller,
            kind: StackEntryKind::Spell {
                card_id: CardId(1),
                ability: None,
                casting_variant: CastingVariant::default(),
                actual_mana_spent: 0,
            },
        });
        id
    }

    let mut scenario = six_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let far_spell = stage_spell_on_stack(runner.state_mut(), p(3), "Far Spell");
    let near_spell = stage_spell_on_stack(runner.state_mut(), p(1), "Near Spell");
    // Hostile leg 1: an IN-RANGE resolving entry is offered, proving the
    // resolving entry is scanned (not merely absent).
    let next_id = runner.state().next_object_id;
    let resolving = crate::game::zones::create_object(
        runner.state_mut(),
        CardId(next_id),
        p(5),
        "Resolving Spell".to_string(),
        Zone::Stack,
    );
    let resolving_obj = runner.state_mut().objects.get_mut(&resolving).unwrap();
    resolving_obj.card_types.core_types.push(CoreType::Instant);
    resolving_obj.base_card_types = resolving_obj.card_types.clone();
    runner.state_mut().resolving_stack_entry = Some(StackEntry {
        id: resolving,
        source_id: resolving,
        controller: p(5),
        kind: StackEntryKind::Spell {
            card_id: CardId(2),
            ability: None,
            casting_variant: CastingVariant::default(),
            actual_mana_spent: 0,
        },
    });
    let offered =
        targeting::find_legal_targets(runner.state(), &TargetFilter::StackSpell, p(0), probe);
    assert!(
        offered.contains(&TargetRef::Object(near_spell)),
        "in-range stack spell must be offered, offered: {offered:?}"
    );
    assert!(
        offered.contains(&TargetRef::Object(resolving)),
        "in-range resolving entry must be offered, offered: {offered:?}"
    );
    assert!(
        !offered.contains(&TargetRef::Object(far_spell)),
        "out-of-range stack spell must be refused, offered: {offered:?}"
    );
    // Hostile leg 2: the same resolving entry controlled out-of-range is
    // refused (entry-kind matches, so the range conjunct refuses it).
    runner
        .state_mut()
        .resolving_stack_entry
        .as_mut()
        .unwrap()
        .controller = p(3);
    let offered =
        targeting::find_legal_targets(runner.state(), &TargetFilter::StackSpell, p(0), probe);
    assert!(
        !offered.contains(&TargetRef::Object(resolving)),
        "out-of-range resolving entry must be refused, offered: {offered:?}"
    );
    assert!(
        offered.contains(&TargetRef::Object(near_spell)),
        "in-range spell stays offered, offered: {offered:?}"
    );
}

/// V-P2-04: Pyroclasm damages only in-range creatures (CR 801.10, G1 via the
/// battlefield population). Production entry: a real Pyroclasm cast on a
/// 6-seat range-1 board with one Bear per seat.
/// Revert-failing: drop the G1 gate and all six creatures take 2.
#[test]
fn pyroclasm_damages_only_in_range_creatures() {
    use crate::game::object_reads::Reader;

    let mut scenario = six_seat_range_one();
    let pyro = scenario
        .add_spell_to_hand_from_oracle(p(0), "Pyroclasm", false, PYROCLASM)
        .id();
    // 2/3 bodies: they survive Pyroclasm holding 2 marked damage (2/2s
    // would die to lethal and read 0 either way — undiscriminating).
    let mut bears = Vec::new();
    for seat in 0..6 {
        let bear = scenario.add_creature(p(seat), "Runeclaw Bear", 2, 3).id();
        bears.push(bear);
    }
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(runner.state_mut(), pyro, vec![ManaCostShard::Red], 1);
    add_mana(runner.state_mut(), p(0), ManaType::Red, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 1);

    // Hostile: a token controlled in-range is damaged (first branch:
    // `object.controller` on the token, not owner or token-ness), and a
    // creature stolen mid-turn is judged by controller, not owner.
    let token = {
        let state = runner.state_mut();
        let id = crate::game::zones::create_object(
            state,
            crate::types::identifiers::CardId(state.next_object_id),
            p(1),
            "Bear Token".to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.base_card_types = obj.card_types.clone();
        obj.set_power(Some(2));
        obj.set_toughness(Some(3));
        id
    };
    // P4's bear is stolen by P1 (controlled in-range, owned out-of-range).
    // Both fields: Layer 2 recomputes `controller` from `base_controller`,
    // so a raw `controller` write alone is reverted by the next layer pass.
    let stolen_bear = runner.state_mut().objects.get_mut(&bears[4]).unwrap();
    stolen_bear.controller = p(1);
    stolen_bear.base_controller = Some(p(1));

    let outcome = runner.cast(pyro).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Pyroclasm must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
    let damage_taken = |state: &GameState, id: ObjectId| {
        state
            .objects
            .get(&id)
            .map(|obj| obj.damage_marked(Reader::Outside))
            .unwrap_or(0)
    };
    // Reach-guards: P0/P1/P5 bears take 2 (three damaged creatures + the
    // token + the stolen bear = five damage events on five bodies).
    for seat in [0u8, 1, 5] {
        assert_eq!(
            damage_taken(outcome.state(), bears[seat as usize]),
            2,
            "P{seat}'s bear must take 2"
        );
    }
    assert_eq!(
        damage_taken(outcome.state(), token),
        2,
        "in-range token takes 2"
    );
    assert_eq!(
        damage_taken(outcome.state(), bears[4]),
        2,
        "stolen bear (controlled in-range) takes 2"
    );
    for seat in [2u8, 3] {
        assert_eq!(
            damage_taken(outcome.state(), bears[seat as usize]),
            0,
            "P{seat}'s bear (out-of-range) must take 0"
        );
    }
}

/// Drive `runner` until the stack is empty AND priority holds, accepting
/// every Suture-style "may" prompt for P0 along the way. Accepting (never
/// declining) is load-bearing: a decline would make a no-life-loss
/// assertion vacuous.
fn advance_accepting_mays(runner: &mut GameRunner) {
    for _ in 0..16 {
        runner.advance_until_stack_empty();
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, p(0), "the may belongs to P0 (Suture Priest)");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("P0 accepts the may");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            other => panic!("unexpected halt while draining the stack: {other:?}"),
        }
    }
    panic!("stack did not drain within the bound");
}

/// V-P2-05: event-anchored player refs out-of-range resolve None and the
/// instruction does nothing (CR 801.10 application half, G5 top-gate).
/// Production entry: a real Suture Priest trigger firing (pre-P3b global
/// firing) for an out-of-range entering creature's controller. P0 ACCEPTS
/// the "may"; the out-of-range ref resolves to no one, so no life is lost
/// and the game continues.
/// Revert-failing: drop the G5 top-gate and P3 loses 1 life.
#[test]
fn suture_priest_trigger_for_out_of_range_entrant_does_nothing() {
    let mut scenario = five_seat_range_one();
    scenario
        .add_creature_from_oracle(p(0), "Suture Priest", 1, 1, SUTURE_PRIEST)
        .id();
    // P3 (out of P0's range-1 set {P4, P0, P1}) will cast a creature.
    let elf = scenario
        .add_creature_to_hand(p(3), "Runeclaw Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(0)),
        BTreeSet::from([p(0), p(1), p(4)]),
        "P0 at range 1 on five seats reaches {{P0, P1, P4}}"
    );
    // P3 casts the bear through the production pipeline.
    runner.state_mut().active_player = p(3);
    runner.state_mut().priority_player = p(3);
    runner.state_mut().waiting_for = WaitingFor::Priority { player: p(3) };
    set_mana_cost(runner.state_mut(), elf, vec![], 2);
    add_mana(runner.state_mut(), p(3), ManaType::Colorless, 2);
    let card_id = runner.state().objects[&elf].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: elf,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("P3 casts the bear");
    // The bear entered under P3; Suture Priest's second trigger fired for
    // P0 (global firing is P3b's; the G5 ref gate is P2's). P0 accepts.
    advance_accepting_mays(&mut runner);
    let p3_life = runner
        .state()
        .players
        .iter()
        .find(|pl| pl.id == p(3))
        .unwrap()
        .life;
    assert_eq!(
        p3_life, 20,
        "out-of-range P3 must lose no life (ref is None)"
    );
    let p0_life = runner
        .state()
        .players
        .iter()
        .find(|pl| pl.id == p(0))
        .unwrap()
        .life;
    assert_eq!(p0_life, 20, "P0 gains nothing from an opponent's entrant");
    assert!(
        runner.state().stack.is_empty(),
        "stack must be empty, game continues"
    );
}

/// V-P2-05 reach-guard sibling: the same trigger for an IN-RANGE entrant
/// resolves to Some and P1 loses 1 life when P0 accepts the "may".
#[test]
fn suture_priest_trigger_for_in_range_entrant_drains() {
    let mut scenario = five_seat_range_one();
    scenario
        .add_creature_from_oracle(p(0), "Suture Priest", 1, 1, SUTURE_PRIEST)
        .id();
    let elf = scenario
        .add_creature_to_hand(p(1), "Runeclaw Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().active_player = p(1);
    runner.state_mut().priority_player = p(1);
    runner.state_mut().waiting_for = WaitingFor::Priority { player: p(1) };
    set_mana_cost(runner.state_mut(), elf, vec![], 2);
    add_mana(runner.state_mut(), p(1), ManaType::Colorless, 2);
    let card_id = runner.state().objects[&elf].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: elf,
            card_id,
            targets: vec![],
            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        })
        .expect("P1 casts the bear");
    advance_accepting_mays(&mut runner);
    let p1_life = runner
        .state()
        .players
        .iter()
        .find(|pl| pl.id == p(1))
        .unwrap()
        .life;
    assert_eq!(
        p1_life, 19,
        "in-range P1 must lose 1 life when P0 accepts the may (reach-guard)"
    );
}

/// V-P2-05 rebound guard: a rebound-iteration ability (original !=
/// controller) still keys the ref gate on the PRINTED controller.
/// Direct pin on the G5 authority: printed P0, rebound seat P1, an
/// out-of-P0-range event player resolves None even though in P1's range.
#[test]
fn effect_player_ref_gate_keys_on_printed_controller_when_rebound() {
    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // P2 is out of P0's range ({P0,P1,P4}) but in P1's range ({P0,P1,P2}).
    assert!(!in_range_set(runner.state(), p(0)).contains(&p(2)));
    assert!(in_range_set(runner.state(), p(1)).contains(&p(2)));
    let mut ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::TriggeringPlayer,
        },
        vec![],
        probe,
        p(1),
    );
    ability.original_controller = Some(p(0));
    // A trigger event naming P2 as its player.
    runner.state_mut().current_trigger_event = Some(GameEvent::CardsDrawn {
        player_id: p(2),
        count: 1,
        hand_slot: None,
    });
    let resolved = targeting::resolve_effect_player_ref(
        runner.state(),
        &ability,
        &TargetFilter::TriggeringPlayer,
    );
    assert_eq!(
        resolved, None,
        "out-of-PRINTED-range event player must resolve None despite rebound seat"
    );
    // Reach-guard: the same event naming in-range P4 resolves Some(P4).
    runner.state_mut().current_trigger_event = Some(GameEvent::CardsDrawn {
        player_id: p(4),
        count: 1,
        hand_slot: None,
    });
    let resolved = targeting::resolve_effect_player_ref(
        runner.state(),
        &ability,
        &TargetFilter::TriggeringPlayer,
    );
    assert_eq!(
        resolved,
        Some(p(4)),
        "in-range event player must resolve Some"
    );
}

/// V-P2-06: the Owner arm resolves None when the owner is out-of-range
/// (CR 801.10, G5). Direct pin: a permanent owned by P3 but controlled by
/// P0 resolving an "its owner" ref names no one; the rest of the effect
/// still works (the change_zone else-branch scans objects, and the object
/// matcher rejects Owner-shape filters outright — `TargetFilter::Owner =>
/// false` in `filter_inner_for_object` — so the instruction moves nothing).
/// Revert-failing: drop the top-gate and the owner resolves Some(P3).
#[test]
fn owner_ref_to_out_of_range_owner_resolves_none() {
    let mut scenario = five_seat_range_one();
    // Owned by P3 (out of P0's range), controlled by P0 (stolen).
    let stolen = scenario.add_vanilla(p(3), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let stolen_obj = runner.state_mut().objects.get_mut(&stolen).unwrap();
    stolen_obj.controller = p(0);
    stolen_obj.base_controller = Some(p(0));
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Owner,
        },
        vec![],
        stolen,
        p(0),
    );
    let resolved =
        targeting::resolve_effect_player_ref(runner.state(), &ability, &TargetFilter::Owner);
    assert_eq!(
        resolved, None,
        "out-of-range owner must resolve None (instruction does nothing)"
    );
    // Reach-guard: the same shape with an in-range owner resolves Some.
    let home = scenario_add_vanilla_owned_by(runner.state_mut(), p(1));
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Owner,
        },
        vec![],
        home,
        p(0),
    );
    let resolved =
        targeting::resolve_effect_player_ref(runner.state(), &ability, &TargetFilter::Owner);
    assert_eq!(resolved, Some(p(1)), "in-range owner must resolve Some");
}

fn scenario_add_vanilla_owned_by(state: &mut GameState, owner: PlayerId) -> ObjectId {
    let id = crate::game::zones::create_object(
        state,
        crate::types::identifiers::CardId(state.next_object_id),
        owner,
        "Runeclaw Bear".to_string(),
        Zone::Battlefield,
    );
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Creature);
    obj.set_power(Some(2));
    obj.set_toughness(Some(2));
    id
}

/// V-P2-07: the Opponent fallback resolves the first IN-RANGE opponent
/// (CR 801.10, G5 via the G7 opponents gate). Direct pin: no
/// announcing/targeted opponent on a 5-seat range-1 board for P0 with
/// rotated seat order [P2,P3,P4,P0,P1] → P4 (seat-order first in-range),
/// not P2. Rotation (not elimination) is the discriminator: the living
/// ring closes over departed seats (CR 801.2c), so eliminating P1 would
/// bring P2 into range and the row would pass either way; rotating
/// preserves adjacency while moving an out-of-range seat first.
/// Revert-failing: revert the opponents gate and the fallback names P2
/// (seat-first among all opponents [P2,P3,P4,P1]).
#[test]
fn opponent_fallback_resolves_first_in_range_opponent() {
    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    // Rotate BEFORE the turn-begin snapshot: the ring keeps P0 adjacent
    // to P1/P4, but seat-order iteration now starts at P2, so gated
    // opponents(P0) = [P4,P1] while ungated = [P2,P3,P4,P1].
    runner.state_mut().seat_order.rotate_left(2);
    begin_limited(&mut runner);
    assert_eq!(
        players::opponents(runner.state(), p(0)),
        vec![p(4), p(1)],
        "gated opponents(P0) must be [P4,P1] on the rotated ring"
    );
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Opponent,
        },
        vec![],
        probe,
        p(0),
    );
    let resolved =
        targeting::resolve_effect_player_ref(runner.state(), &ability, &TargetFilter::Opponent);
    assert_eq!(
        resolved,
        Some(p(4)),
        "Opponent fallback must be P4 (seat-first in-range), not P2"
    );
}

/// V-P2-08: `collect_player_targets` enumerating arms are gated (CR
/// 801.4/801.10, G6 post-filter). Direct pins on the authority: Player and
/// Typed-Opponent populations plus Chosen/Triggering/Specific singletons
/// exclude out-of-range seats on a 5-seat range-1 board.
/// Revert-failing: drop the post-filter and every population is the full
/// table.
#[test]
fn collect_player_targets_enumerating_arms_exclude_out_of_range() {
    use crate::game::ability_utils::collect_player_targets;
    use crate::types::ability::{ControllerRef, TypedFilter};

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![],
        probe,
        p(0),
    );
    // Player population: {P0..P4} gated to P0's {P0, P1, P4}.
    let players = collect_player_targets(runner.state(), &ability, &TargetFilter::Player);
    assert_eq!(
        players.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(4)]),
        "Player population must exclude P2/P3"
    );
    // Typed-Opponent population: opponents {P1..P4} gated to {P1, P4}.
    let opp_filter = TargetFilter::Typed(TypedFilter {
        controller: Some(ControllerRef::Opponent),
        ..Default::default()
    });
    let opponents = collect_player_targets(runner.state(), &ability, &opp_filter);
    assert_eq!(
        opponents.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(1), p(4)]),
        "Typed-Opponent population must exclude P2/P3"
    );
    // Hostile: the `None`-controller-shape arm (`None => true`, every
    // player) is gated by the post-filter, not per-arm.
    let any_filter = TargetFilter::Typed(TypedFilter {
        controller: None,
        ..Default::default()
    });
    let any = collect_player_targets(runner.state(), &ability, &any_filter);
    assert_eq!(
        any.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(4)]),
        "controller-None arm must be post-filtered to in-range"
    );
    // Singletons: out-of-range Chosen/Triggering/Specific excluded.
    let mut chosen_ability = ability.clone();
    chosen_ability.chosen_players = vec![p(3)];
    let chosen_filter = TargetFilter::Typed(TypedFilter {
        controller: Some(ControllerRef::ChosenPlayer { index: 0 }),
        ..Default::default()
    });
    let chosen = collect_player_targets(runner.state(), &chosen_ability, &chosen_filter);
    assert!(
        chosen.is_empty(),
        "out-of-range chosen player must be excluded, got {chosen:?}"
    );
    chosen_ability.chosen_players = vec![p(1)];
    let chosen = collect_player_targets(runner.state(), &chosen_ability, &chosen_filter);
    assert_eq!(
        chosen,
        vec![p(1)],
        "in-range chosen player admitted (guard)"
    );
    runner.state_mut().current_trigger_event = Some(GameEvent::CardsDrawn {
        player_id: p(3),
        count: 1,
        hand_slot: None,
    });
    let trig_filter = TargetFilter::Typed(TypedFilter {
        controller: Some(ControllerRef::TriggeringPlayer),
        ..Default::default()
    });
    let trig = collect_player_targets(runner.state(), &ability, &trig_filter);
    assert!(
        trig.is_empty(),
        "out-of-range triggering player must be excluded, got {trig:?}"
    );
    let specific = collect_player_targets(
        runner.state(),
        &ability,
        &TargetFilter::SpecificPlayer { id: p(3) },
    );
    assert!(
        specific.is_empty(),
        "out-of-range SpecificPlayer must be excluded, got {specific:?}"
    );
    // PlayerMatching delegates to the G8-gated scope authority (no second
    // filter inside the arm): "each opponent" names {P1, P4}.
    let matching = collect_player_targets(
        runner.state(),
        &ability,
        &TargetFilter::PlayerMatching {
            player: Box::new(PlayerFilter::Opponent),
        },
    );
    assert_eq!(
        matching.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(1), p(4)]),
        "PlayerMatching must inherit the scope gate"
    );
}

/// V-P2-09: None-observer transparent, Some-observer gating (structural).
/// `None` snapshot/observer skips every gate (projection/AI completeness
/// is load-bearing for P4b); under `Some(P0)` an Opponent-shape filter
/// over the UNGATED `is_opponent` relation refuses out-of-range and
/// admits in-range (R2-F1: PlayerMatching would pass vacuously via G8, so
/// the pin is constrained to the Opponent shape).
/// Revert-failing both ways: gate on None and matches are wrongly refused;
/// drop the G2 conjunct and out-of-range is admitted under Some(observer).
#[test]
fn none_observer_transparent_some_observer_gated() {
    use crate::game::filter::{
        matches_target_filter, player_matches_target_filter_in_state, FilterContext,
    };
    use crate::types::ability::{TypeFilter, TypedFilter};

    let mut scenario = five_seat_range_one();
    let far_bear = scenario.add_creature(p(3), "Runeclaw Bear", 2, 2).id();
    let near_bear = scenario.add_creature(p(1), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let creature = TargetFilter::Typed(TypedFilter {
        type_filters: vec![TypeFilter::Creature],
        ..Default::default()
    });
    // None leg (for_object): a neutral context matches the out-of-range
    // bear — global match preserved under None.
    assert!(
        matches_target_filter(
            runner.state(),
            far_bear,
            &creature,
            &FilterContext::neutral()
        ),
        "neutral (None-observer) context must match out-of-range objects"
    );
    // None leg (player matcher): bare-Player shape with None controller
    // matches out-of-range P3 — transparent.
    assert!(
        player_matches_target_filter_in_state(
            runner.state(),
            &TargetFilter::Player,
            p(3),
            None,
            None
        ),
        "None-observer player match must stay transparent"
    );
    // Some leg (G2 gating arm): Opponent-shape over ungated `is_opponent`.
    assert!(
        !player_matches_target_filter_in_state(
            runner.state(),
            &TargetFilter::Opponent,
            p(3),
            Some(p(0)),
            None
        ),
        "out-of-range opponent must be refused under Some(P0)"
    );
    assert!(
        player_matches_target_filter_in_state(
            runner.state(),
            &TargetFilter::Opponent,
            p(1),
            Some(p(0)),
            None
        ),
        "in-range opponent must be admitted under Some(P0) (guard)"
    );
    // Some leg (G1): the same board with an observer refuses the
    // out-of-range bear and admits the in-range one.
    let ctx = FilterContext::from_source_with_controller(far_bear, p(0));
    assert!(
        !matches_target_filter(runner.state(), far_bear, &creature, &ctx),
        "out-of-range bear refused under Some(P0)"
    );
    assert!(
        matches_target_filter(runner.state(), near_bear, &creature, &ctx),
        "in-range bear admitted under Some(P0) (guard)"
    );
    let _ = near_bear;
}

/// V-P2-10: phase-boundary pin — live legs inherit the G1 gate, zone-change
/// observation paths bypass it. THE discriminating phase-seam test:
/// widening the gate to lookup paths turns the bypass legs red; narrowing
/// it turns the live legs red.
#[test]
fn live_legs_gated_but_departure_and_snapshot_paths_bypass() {
    use crate::game::filter::{
        matches_target_filter, matches_target_filter_on_departure, matches_target_filter_on_object,
        FilterContext,
    };
    use crate::types::ability::{TypeFilter, TypedFilter};

    let mut scenario = five_seat_range_one();
    // Runeclaw pair, live on the battlefield: P3's bear (out of P0's
    // range) and P1's bear (in range). Controller/owner geometry asserted
    // (P1 MED-hostile discipline): both unmoved, unowned-elsewhere.
    let far_bear = scenario.add_creature(p(3), "Runeclaw Bear", 2, 2).id();
    let near_bear = scenario.add_creature(p(1), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    for (id, seat) in [(far_bear, p(3)), (near_bear, p(1))] {
        let obj = runner.state().objects.get(&id).unwrap();
        assert_eq!(obj.controller, seat);
        assert_eq!(obj.owner, seat);
        assert_eq!(obj.zone, Zone::Battlefield);
    }
    let creature = TargetFilter::Typed(TypedFilter {
        type_filters: vec![TypeFilter::Creature],
        ..Default::default()
    });
    let ctx = FilterContext::from_source_with_controller(far_bear, p(0));
    // Live leg: the out-of-range bear does NOT match (second-Aura
    // suppression shape — a live "blocked by a creature" leg with an
    // out-of-range blocker is suppressed).
    assert!(
        !matches_target_filter(runner.state(), far_bear, &creature, &ctx),
        "live out-of-range object must not match (G1)"
    );
    // Reach-guard: the first Aura fires — live in-range matches.
    assert!(
        matches_target_filter(runner.state(), near_bear, &creature, &ctx),
        "live in-range object must match (guard)"
    );
    // Departure bypass: move P3's bear to the graveyard; the CR 603.10a
    // look-back read still matches (this leg goes red if P2 gates the
    // Departed-lookup path — P3b owns 801.7a).
    {
        let state = runner.state_mut();
        state.objects.get_mut(&far_bear).unwrap().zone = Zone::Graveyard;
        state.battlefield.retain(|id| *id != far_bear);
    }
    assert!(
        matches_target_filter_on_departure(
            runner.state(),
            far_bear,
            Zone::Battlefield,
            &creature,
            &ctx
        ),
        "departure look-back must bypass the gate (P3b-owned 801.7a)"
    );
    // Snapshot bypass: the detached-object door also bypasses.
    let obj = runner.state().objects.get(&far_bear).unwrap().clone();
    assert!(
        matches_target_filter_on_object(runner.state(), &obj, &creature, &ctx),
        "detached snapshot reads must bypass the gate"
    );
}

/// P2 (superagent perf): `object_authorities` decides battlefield membership
/// by the object's own zone record — O(1) — never by a linear
/// `battlefield.contains` scan. Board-wide filters call it once per tested
/// object, so a scan here makes them quadratic (~2·N² vector visits at N
/// objects). Revert-failing: restore the vector scans and the stolen bear
/// below reads as its owner (vector-miss falls through to the owner
/// branch) instead of its controller.
#[test]
fn object_authorities_read_record_zone_not_vector_scan() {
    let mut scenario = five_seat_range_one();
    let bear = scenario.add_vanilla(p(3), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Hostile: controlled in-range (P1), owned out-of-range (P3) — the
    // Control-Magic shape — with the vector entry removed while the record
    // still says Battlefield.
    {
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&bear).unwrap();
        obj.controller = p(1);
        obj.base_controller = Some(p(1));
        state.battlefield.retain(|id| *id != bear);
        assert_eq!(
            state.objects.get(&bear).unwrap().zone,
            Zone::Battlefield,
            "record zone stays Battlefield (vector-only desync)"
        );
    }
    assert_eq!(
        range::object_authorities(runner.state(), bear),
        vec![p(1)],
        "controller is the battlefield authority without a vector entry"
    );
}

/// V-P2-11: `opponents`/`choosable_opponents` are gated by the subject's
/// own range (CR 801.10, G7). 5-seat asymmetric board (P0 r2, default r1):
/// P0's set holds P2 while P2's set excludes P0.
/// Revert-failing: symmetrize/remove the conjunct and the sets equalize.
#[test]
fn opponents_gated_by_subject_range_asymmetric() {
    let mut scenario = n_seat_limited(5, 1, BTreeMap::from([(p(0), 2)]));
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let p0_foes = players::opponents(runner.state(), p(0));
    let p2_foes = players::opponents(runner.state(), p(2));
    assert!(
        p0_foes.contains(&p(2)),
        "P0 at r2 must hold P2, got {p0_foes:?}"
    );
    assert!(
        !p2_foes.contains(&p(0)),
        "P2 at r1 must exclude P0, got {p2_foes:?}"
    );
    assert!(
        !p0_foes.contains(&p(0)),
        "self is never an opponent, got {p0_foes:?}"
    );
    // Choosable narrows by existence on top of range.
    let p0_choosable = players::choosable_opponents(runner.state(), p(0));
    assert!(
        p0_choosable.iter().all(|id| p0_foes.contains(id)),
        "choosable must be a subset of opponents"
    );
    // Hostile: phase P2 out — gated from choosable only (existence arm),
    // while the relation still names them.
    runner.state_mut().players[2].status = PlayerStatus::PhasedOut;
    let p0_foes = players::opponents(runner.state(), p(0));
    let p0_choosable = players::choosable_opponents(runner.state(), p(0));
    assert!(
        p0_foes.contains(&p(2)),
        "phased-out foe stays in the relation, got {p0_foes:?}"
    );
    assert!(
        !p0_choosable.contains(&p(2)),
        "phased-out foe leaves choosable, got {p0_choosable:?}"
    );
    runner.state_mut().players[2].status = PlayerStatus::Active;
}

/// V-P2-11 hostile: a range-0 observer holds an empty opponents set
/// (self-only candidacy; first branch: the snapshot set).
#[test]
fn range_zero_observer_holds_no_opponents() {
    let mut scenario = n_seat_limited(5, 0, BTreeMap::new());
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        in_range_set(runner.state(), p(0)),
        BTreeSet::from([p(0)]),
        "radius 0 holds self only"
    );
    assert!(
        players::opponents(runner.state(), p(0)).is_empty(),
        "range-0 observer must hold no opponents"
    );
}

/// V-P2-12: the unlimited hatch preserves today's semantics byte-for-byte
/// (order, liveness, phasing) minus the range conjunct only.
/// Revert-failing: any hatch divergence mismatches the expected table.
#[test]
fn unlimited_hatch_preserves_today_semantics() {
    let mut scenario = n_seat_limited(5, 1, BTreeMap::from([(p(0), 2)]));
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Expected pre-P2 table: seat-ordered living non-teammates.
    let hatch = players::opponents_unlimited(runner.state(), p(0));
    assert_eq!(
        hatch,
        vec![p(1), p(2), p(3), p(4)],
        "hatch must list every opponent in seat order"
    );
    assert!(!hatch.is_empty(), "non-empty sets (reach-guard)");
    // Sibling: on an unlimited-config board, gated == hatch.
    let mut plain = GameScenario::new_n_player(5, 42).build();
    let result = engine::start_game_skip_mulligan(plain.state_mut());
    let _ = result;
    assert!(plain.state().range_snapshot.is_none());
    assert_eq!(
        players::opponents(plain.state(), p(0)),
        players::opponents_unlimited(plain.state(), p(0)),
        "gated must equal hatch under unlimited (fast-path equivalence)"
    );
    assert_eq!(
        players::choosable_opponents(plain.state(), p(0)),
        players::choosable_opponents_unlimited(plain.state(), p(0)),
        "choosable gated must equal hatch under unlimited"
    );
}

/// V-P2-13: `player_exists_for_choice` is UNCHANGED (structural pin):
/// existence only — an out-of-range living non-phased player exists.
/// Revert-failing: any range conjunct there turns this red.
#[test]
fn player_exists_for_choice_ignores_range() {
    let mut scenario = five_seat_range_one();
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert!(
        players::player_exists_for_choice(runner.state(), p(3)),
        "out-of-range living player must exist (existence only)"
    );
    // Reach-guards: the existing arms are intact.
    runner.state_mut().players[3].status = PlayerStatus::PhasedOut;
    assert!(
        !players::player_exists_for_choice(runner.state(), p(3)),
        "phased-out player must not exist"
    );
    runner.state_mut().players[3].status = PlayerStatus::Active;
    runner.state_mut().players[3].is_eliminated = true;
    assert!(
        !players::player_exists_for_choice(runner.state(), p(3)),
        "eliminated player must not exist"
    );
}

/// V-P2-14 (myriad): myriad copies attack in-range opponents only (C-R2-2,
/// G7 inherit, zero myriad edits). Resolver entry on a 5-seat range-1
/// board: P0's creature attacks defending P1; the copy set is {P4} —
/// in-range non-defending — not {P2, P3, P4}.
/// Revert-failing: revert the opponents gate and copies attack P2/P3 too.
#[test]
fn myriad_copies_attack_in_range_opponents_only() {
    use crate::game::combat::AttackTarget;
    use crate::game::combat::CombatState;
    use crate::game::effects::myriad;

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().combat = Some(CombatState::default());
    // The myriad trigger, bound to defending P1 (announced, in-range).
    let ability = ResolvedAbility::new(Effect::Myriad, vec![TargetRef::Player(p(1))], bear, p(0));
    let mut events = Vec::new();
    myriad::resolve(runner.state_mut(), &ability, &mut events).expect("myriad resolves");
    let attackers = &runner.state().combat.as_ref().unwrap().attackers;
    let destinations: Vec<PlayerId> = attackers
        .iter()
        .filter_map(|info| match info.attack_target {
            AttackTarget::Player(pid) => Some(pid),
            _ => None,
        })
        .collect();
    assert_eq!(
        destinations,
        vec![p(4)],
        "myriad must copy-attack P4 only (in-range non-defending), got {destinations:?}"
    );
}

/// V-P2-14 (encore): encore tokens are created for in-range opponents
/// only (C-R2-2, G7 inherit, zero encore edits). Resolver entry on a
/// 5-seat range-1 board: 2 tokens (P1, P4), not 4.
/// Revert-failing: revert the opponents gate and 4 tokens are created.
#[test]
fn encore_creates_tokens_for_in_range_opponents_only() {
    use crate::game::combat::CombatState;
    use crate::game::effects::encore;

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner.state_mut().combat = Some(CombatState::default());
    let ability = ResolvedAbility::new(Effect::Encore, vec![], bear, p(0));
    let mut events = Vec::new();
    encore::resolve(runner.state_mut(), &ability, &mut events).expect("encore resolves");
    // Count tokens on the battlefield (`last_created_token_ids` retains
    // only the latest batch, so it cannot discriminate the population).
    let created = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            runner
                .state()
                .objects
                .get(id)
                .is_some_and(|obj| obj.is_token)
        })
        .count();
    assert_eq!(
        created, 2,
        "encore must create 2 tokens (P1, P4), created {created}"
    );
}

/// V-P2-14 (heist): the heist fallback targets the first IN-RANGE
/// opponent (C-R2-2, G7 inherit, zero heist edits); the announced-target
/// path is unaffected. Resolver entry on a 5-seat range-1 board: the
/// look candidates all come from P1's library (seat-first in-range).
/// Revert-failing: revert the opponents gate and P4/P2-seat-first wins.
#[test]
fn heist_fallback_targets_first_in_range_opponent() {
    use crate::game::effects::heist;
    use crate::types::identifiers::CardId;

    // NOTE: `create_object` already seats library cards (no manual push).
    fn seed_library_nonlands(state: &mut GameState, owner: PlayerId, tag: &str) {
        for n in 0..3 {
            let id = crate::game::zones::create_object(
                state,
                CardId(state.next_object_id),
                owner,
                format!("{tag} Card {n}"),
                Zone::Library,
            );
            let obj = state.objects.get_mut(&id).unwrap();
            obj.card_types.core_types.push(CoreType::Sorcery);
            obj.base_card_types = obj.card_types.clone();
        }
    }

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    seed_library_nonlands(runner.state_mut(), p(1), "P1");
    seed_library_nonlands(runner.state_mut(), p(2), "P2");
    // Fallback path (Any filter, no announced target): first in-range.
    let ability = ResolvedAbility::new(
        Effect::Heist {
            target: TargetFilter::Any,
            look_count: 3,
        },
        vec![],
        probe,
        p(0),
    );
    let mut events = Vec::new();
    heist::resolve(runner.state_mut(), &ability, &mut events).expect("heist resolves");
    let candidates = match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { cards, .. } => cards.clone(),
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    };
    assert!(!candidates.is_empty(), "heist must offer look candidates");
    for card in &candidates {
        let owner = runner.state().objects.get(card).unwrap().owner;
        assert_eq!(
            owner,
            p(1),
            "fallback candidates must come from P1 (seat-first in-range), card {card:?} owned by P{}",
            owner.0
        );
    }
    // Reach-guard: the announced-target path still heists the announced
    // in-range opponent (unaffected by the fallback gate).
    let announced = ResolvedAbility::new(
        Effect::Heist {
            target: TargetFilter::Player,
            look_count: 3,
        },
        vec![TargetRef::Player(p(4))],
        probe,
        p(0),
    );
    seed_library_nonlands(runner.state_mut(), p(4), "P4");
    let mut events = Vec::new();
    heist::resolve(runner.state_mut(), &announced, &mut events).expect("heist resolves");
    let candidates = match &runner.state().waiting_for {
        WaitingFor::ChooseFromZoneChoice { cards, .. } => cards.clone(),
        other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
    };
    for card in &candidates {
        let owner = runner.state().objects.get(card).unwrap().owner;
        assert_eq!(
            owner,
            p(4),
            "announced P4 must be heisted, got P{}",
            owner.0
        );
    }
}

/// V-P2-15: the loop_check reroute keeps win classification global
/// (CR 104.2a unmodified, G11 hatch). A drain loop felling an OUT-OF-RANGE
/// opponent still classifies by that opponent's loss.
/// Revert-failing: reroute to the gated authority and the out-of-range
/// faller misclassifies as non-opponent (Advantage, not LethalDamage).
#[test]
fn loop_win_classification_stays_global_under_range() {
    use crate::analysis::loop_check::{classify_win_kind, WinKind};
    use crate::analysis::resource::ResourceVector;

    let mut scenario = five_seat_range_one();
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Unbounded drain on out-of-range P3 names a lethal win: P3 still
    // counts as an opponent for 104.2a classification.
    let mut delta = ResourceVector::default();
    delta.life.insert(p(3), -100);
    assert_eq!(
        classify_win_kind(p(0), &delta, Some(runner.state())),
        WinKind::LethalDamage,
        "out-of-range faller must still classify as opponent loss (global)"
    );
    // Reach-guard: the in-range faller classifies identically.
    let mut delta = ResourceVector::default();
    delta.life.insert(p(1), -100);
    assert_eq!(
        classify_win_kind(p(0), &delta, Some(runner.state())),
        WinKind::LethalDamage,
        "in-range faller classifies identically (guard)"
    );
}

/// V-P2-16: `matches_player_scope` gates "each opponent" iteration
/// (CR 801.10, G8). Production entry: a real Exsanguinate (X=3) on a
/// 5-seat range-1 board — only in-range opponents lose life; the gain
/// sums the in-range losses; APNAP order is preserved (ordering ungated).
/// Revert-failing: drop the scope gate and P2/P3 lose life too (gain 12).
#[test]
fn exsanguinate_drains_only_in_range_opponents() {
    let mut scenario = five_seat_range_one();
    let sang = scenario
        .add_spell_to_hand_from_oracle(p(0), "Exsanguinate", false, EXSANGUINATE)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_mana_cost(
        runner.state_mut(),
        sang,
        vec![ManaCostShard::X, ManaCostShard::Black, ManaCostShard::Black],
        0,
    );
    add_mana(runner.state_mut(), p(0), ManaType::Black, 2);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 3);
    let outcome = runner.cast(sang).x(3).resolve();
    outcome.assert_life_delta(p(1), -3);
    outcome.assert_life_delta(p(4), -3);
    outcome.assert_life_delta(p(2), 0);
    outcome.assert_life_delta(p(3), 0);
    outcome.assert_life_delta(p(0), 6);
    // APNAP order preserved: P1's loss precedes P4's (P0 active).
    let loss_order: Vec<PlayerId> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged { player_id, .. } => Some(*player_id),
            _ => None,
        })
        .collect();
    let p1_pos = loss_order.iter().position(|id| *id == p(1));
    let p4_pos = loss_order.iter().position(|id| *id == p(4));
    assert_eq!(
        (p1_pos, p4_pos),
        (Some(0), Some(1)),
        "losses must apply in APNAP order (P1 then P4), got {loss_order:?}"
    );
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Exsanguinate must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
}

/// V-P2-17: `players_for_filter` ability-aware populations exclude
/// out-of-range seats (CR 801.10, G8). Direct pins: AllExcept with a
/// target anchor, TargetPlayer, and AnyOf. The target anchor (announced,
/// in-range) resolves through the ability-aware path.
/// Revert-failing: drop the population gate and P2/P3 are iterated.
#[test]
fn players_for_filter_populations_exclude_out_of_range() {
    use crate::game::effects::speed_effects::players_for_filter;
    use crate::types::ability::PlayerRelation;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![TargetRef::Player(p(1))],
        probe,
        p(0),
    );
    // "Each opponent": {P1, P4}.
    let foes = players_for_filter(runner.state(), &PlayerFilter::Opponent, &ability);
    assert_eq!(
        foes.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(1), p(4)]),
        "opponent population must exclude P2/P3"
    );
    // AllExcept-with-target-anchor: all but P1, gated to {P0, P4}.
    let all_except = PlayerFilter::AllExcept {
        exclude: Box::new(PlayerFilter::TargetPlayer),
        relation: PlayerRelation::All,
    };
    let rest = players_for_filter(runner.state(), &all_except, &ability);
    assert_eq!(
        rest.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(4)]),
        "AllExcept must anchor P1 and gate to in-range"
    );
    // TargetPlayer singleton: the announced anchor resolves.
    let anchored = players_for_filter(runner.state(), &PlayerFilter::TargetPlayer, &ability);
    assert_eq!(
        anchored,
        vec![p(1)],
        "announced anchor must resolve (guard)"
    );
    // AnyOf union: Opponent ∪ Controller = {P0, P1, P4}, gated.
    let union = PlayerFilter::AnyOf {
        filters: vec![PlayerFilter::Opponent, PlayerFilter::Controller],
    };
    let members = players_for_filter(runner.state(), &union, &ability);
    assert_eq!(
        members.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(4)]),
        "AnyOf union must be gated per member"
    );
}

/// V-P2-18: DamageEachPlayer collectors gate recipients (CR 801.10, G8 in
/// deal_damage). Production entry: a real Flame Rift on a 6-seat range-1
/// board — in-range players take 4, out-of-range take 0.
/// Revert-failing: drop the collector gates and all six take 4.
#[test]
fn flame_rift_damages_only_in_range_players() {
    let mut scenario = six_seat_range_one();
    let rift = scenario
        .add_spell_to_hand_from_oracle(p(0), "Flame Rift", false, FLAME_RIFT)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Flame Rift costs {1}{R} (MTGJSON manaCost).
    set_mana_cost(runner.state_mut(), rift, vec![ManaCostShard::Red], 1);
    add_mana(runner.state_mut(), p(0), ManaType::Red, 1);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 1);
    let outcome = runner.cast(rift).resolve();
    for seat in [0u8, 1, 5] {
        outcome.assert_life_delta(p(seat), -4);
    }
    for seat in [2u8, 3, 4] {
        outcome.assert_life_delta(p(seat), 0);
    }
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Flame Rift must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
}

/// V-P2-19: choice-restriction matcher interim pin (chooser-half only).
/// Unit pin on the G8 scope authority with a choosing player: a candidate
/// outside the CHOOSER's range is excluded. This test MUST NOT assert
/// offer outcomes — P3a adds the controller half at offer seams and
/// SUPERSEDES this pin (V-D1).
/// SUPERSEDED by V-P3a-17 (P3a1): the controller half now asserts at the
/// offer (`choose::resolve`); this matcher pin is kept green as the P2-half
/// guard (comment-only annotation — no assertion changed).
#[test]
fn choice_restriction_matcher_excludes_out_of_chooser_range() {
    use crate::game::effects::matches_player_scope;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Chooser P0, "each opponent" scope: P3 (out of chooser range)
    // excluded at the matcher level (the P2 controller-half documents the
    // interim; P3a owns the offer).
    assert!(
        !matches_player_scope(runner.state(), p(3), &PlayerFilter::Opponent, p(0), probe),
        "out-of-chooser-range candidate excluded (P3a-superseded interim pin)"
    );
    assert!(
        matches_player_scope(runner.state(), p(1), &PlayerFilter::Opponent, p(0), probe),
        "in-chooser-range candidate admitted (guard)"
    );
}

/// V-P2-20: MustAttack Matching members are gated and the solver treats
/// out-of-range as unsatisfiable (CR 801.3, G8 via the Matching seam +
/// G10 pairing). A bear carrying "attack an opponent if able" (Matching
/// class) on a 5-seat range-1 board: members are {P1, P4} (X=P2/P3
/// excluded); attacking in-range Y validates; attacking nothing fails
/// (the in-range requirement still forces — reach-guard + solver suites).
/// Revert-failing: drop the members gate and X is forced / Y-attack fails.
#[test]
fn must_attack_matching_members_exclude_out_of_range_and_solver_unforces() {
    use crate::game::combat::{
        must_attack_defender_directives_for_creature, validate_attack_declaration, AttackTarget,
        ResolvedRequiredDefender,
    };
    use crate::types::ability::StaticDefinition;
    use crate::types::statics::{RequiredDefender, StaticMode};

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Graft a live "attack an opponent if able" class requirement (Galactus
    // shape: Matching over the Opponent class, re-evaluated live).
    runner
        .state_mut()
        .objects
        .get_mut(&bear)
        .unwrap()
        .static_definitions
        .push(
            StaticDefinition::new(StaticMode::MustAttackDefender {
                defender: RequiredDefender::Matching {
                    filter: PlayerFilter::Opponent,
                },
            })
            .affected(TargetFilter::SelfRef),
        );
    // Members filter precedes the solver: X (P2/P3) excluded, Y (P1/P4) in.
    let obj = runner.state().objects.get(&bear).unwrap().clone();
    let directives = must_attack_defender_directives_for_creature(runner.state(), &obj);
    assert_eq!(directives.len(), 1, "one grafted directive must resolve");
    match &directives[0].0 {
        ResolvedRequiredDefender::Matching(members) => {
            assert_eq!(
                members.iter().collect::<BTreeSet<_>>(),
                BTreeSet::from([&AttackTarget::Player(p(1)), &AttackTarget::Player(p(4))]),
                "Matching members must be in-range only, got {members:?}"
            );
        }
        _ => panic!("expected Matching members (Fixed/Permanent would be a mis-graft)"),
    }
    // Solver: attacking in-range Y validates (X unforced).
    validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(1)))], &[])
        .expect("attacking in-range Y must validate (X unforced)");
    // Reach-guard: attacking nothing FAILS — the in-range requirement
    // still forces an attack.
    assert!(
        validate_attack_declaration(runner.state(), &[], &[]).is_err(),
        "empty declaration must fail while in-range members exist (guard)"
    );
}

/// V-P2-21: Coat of Arms counts in-range only, per CONTROLLER range
/// (CR 801.11-engine, G1 via object counts). Production entry: a real
/// Coat of Arms cast on a 6-seat range-1 board, both CR examples:
/// (a) Alex's (P0) creatures count in-range sharers only;
/// (b) Rob's (P5, right of Alex, in-range) creatures count per ALEX's
/// range — including P1 (Alex's left, out of ROB's range) — the
/// observer-identity proof. P4 holds a non-Bear so (b) discriminates the
/// observer (per-Rob would count P4's seat instead of P1's creature).
/// Revert-failing: drop the count gate and every bonus counts all five
/// others; key on the recipient and (b) goes red.
#[test]
fn coat_of_arms_counts_in_range_per_controller_range() {
    use crate::game::object_reads::Reader;

    let mut scenario = six_seat_range_one();
    let coat = scenario
        .add_artifact_to_hand_from_oracle(p(0), "Coat of Arms", COAT_OF_ARMS)
        .id();
    // Every seat a Bear — except P4, whose Elk breaks the (b) symmetry.
    let mut bears = Vec::new();
    for seat in 0..6u8 {
        let id = if seat == 4 {
            scenario
                .add_creature(p(seat), "Runeclaw Elk", 2, 2)
                .with_subtypes(vec!["Elk"])
                .id()
        } else {
            scenario
                .add_creature(p(seat), "Runeclaw Bear", 2, 2)
                .with_subtypes(vec!["Bear"])
                .id()
        };
        bears.push(id);
    }
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner
        .state_mut()
        .all_creature_types
        .push("Bear".to_string());
    runner
        .state_mut()
        .all_creature_types
        .push("Elk".to_string());
    // Geometry check: P1 (Alex's left) is out of Rob's (P5) range.
    assert!(!in_range_set(runner.state(), p(5)).contains(&p(1)));
    assert!(in_range_set(runner.state(), p(0)).contains(&p(1)));
    // Coat of Arms costs {5} (generic).
    set_mana_cost(runner.state_mut(), coat, vec![], 5);
    add_mana(runner.state_mut(), p(0), ManaType::Colorless, 5);
    let outcome = runner.cast(coat).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Coat of Arms must settle at Priority, got {:?}",
        outcome.final_waiting_for()
    );
    let pt = |state: &GameState, id: ObjectId| {
        (
            state.objects[&id].power(Reader::Outside),
            state.objects[&id].toughness(Reader::Outside),
        )
    };
    // (a) Alex's bear: in-range Bears P5+P1 = +2/+2 (NOT P2/P3).
    assert_eq!(
        pt(outcome.state(), bears[0]),
        (Some(4), Some(4)),
        "P0's bear must be 4/4 (in-range sharers only)"
    );
    // (b) Rob's bear: per ALEX's range — P0+P1 = +2/+2 — including P1,
    // who is out of Rob's own range. Per-Rob it would be P0 only (+1).
    assert_eq!(
        pt(outcome.state(), bears[5]),
        (Some(4), Some(4)),
        "P5's bear must be 4/4 per ALEX's range (observer-identity proof)"
    );
    // Guards: P1's bear counts P5+P0 = +2/+2; out-of-range P2/P3 bears
    // receive nothing (affected set is G1-gated per 801.10).
    assert_eq!(
        pt(outcome.state(), bears[1]),
        (Some(4), Some(4)),
        "P1's bear must be 4/4 (guard)"
    );
    for seat in [2usize, 3] {
        assert_eq!(
            pt(outcome.state(), bears[seat]),
            (Some(2), Some(2)),
            "P{seat}'s bear (out-of-range) must be unboosted"
        );
    }
    // Hostile witness: P2/P3 Bears are ignored SHARERS (first branch: the
    // live gate on the counted object) — P0's exact +2 proves it, since a
    // global count would be +4 (P1+P2+P3+P5 Bears).
}

/// V-P2-22: PlayerCount-Opponent counts in-range opponents (CR 801.11,
/// G9; Undaunted-shape, mechanic-level). Direct pin: 5-seat range-1,
/// count == 2 (P1, P4), not 4. Cost-shape sibling via `opponents().len()`.
/// Revert-failing: drop the G9 gate and the count is 4.
#[test]
fn player_count_opponent_counts_in_range_only() {
    use crate::game::quantity::QuantityContext;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ctx = QuantityContext::new(probe);
    let count = quantity::resolve_player_count(runner.state(), &PlayerFilter::Opponent, p(0), ctx);
    assert_eq!(count, 2, "in-range opponents must number 2, not 4");
    // Cost-shape sibling (Undaunted "for each opponent"): opponents().len().
    assert_eq!(
        players::opponents(runner.state(), p(0)).len(),
        2,
        "opponents().len() must agree (cost shape)"
    );
    // Hostile: P2/P3 are ALIVE yet excluded — liveness passes, so the
    // range branch refuses them (first branch: range filter after
    // liveness). Eliminate in-range P1 pre-count: set drops to {P4}.
    runner.state_mut().players[1].is_eliminated = true;
    let ctx = QuantityContext::new(probe);
    let count = quantity::resolve_player_count(runner.state(), &PlayerFilter::Opponent, p(0), ctx);
    assert_eq!(
        count, 1,
        "eliminated in-range foe excluded; out-of-range still out"
    );
}

/// V-P2-23: PlayerCounter sums over in-range players (CR 801.11, G9 via
/// `scoped_players`). Poison spread: P1=2 (in), P3=5 (out) → total 2.
/// Controller-scope self read unaffected (guard).
/// Revert-failing: drop the gate and the total is 7.
#[test]
fn player_counter_sums_in_range_poison_only() {
    use crate::types::ability::CountScope;
    use crate::types::player::PlayerCounterKind;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    set_poison(runner.state_mut(), p(1), 2);
    set_poison(runner.state_mut(), p(3), 5);
    let expr = QuantityExpr::Ref {
        qty: QuantityRef::PlayerCounter {
            kind: PlayerCounterKind::Poison,
            scope: CountScope::Opponents,
        },
    };
    let total = quantity::resolve_quantity(runner.state(), &expr, p(0), probe);
    assert_eq!(
        total, 2,
        "out-of-range poison must be excluded from the total"
    );
    // Guard: Controller-scope self read (P0 holds 1) is unaffected.
    set_poison(runner.state_mut(), p(0), 1);
    let expr = QuantityExpr::Ref {
        qty: QuantityRef::PlayerCounter {
            kind: PlayerCounterKind::Poison,
            scope: CountScope::Controller,
        },
    };
    let total = quantity::resolve_quantity(runner.state(), &expr, p(0), probe);
    assert_eq!(
        total, 1,
        "self-scope poison read must be unaffected (guard)"
    );
}

/// V-P2-24: EventContextPlayerCount inherits via the scope gate (CR
/// 801.11, G8 — no new code). Batched damage trigger naming an in-range
/// and an out-of-range damaged foe counts 1.
/// Revert-failing: drop the scope gate and the count is 2.
#[test]
fn event_context_player_count_excludes_out_of_range_damaged_foe() {
    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Batched trigger events naming P1 (in) and P3 (out). The count
    // authority is event-kind-agnostic (player extraction + scope gate);
    // CardsDrawn stages the batch without damage plumbing.
    runner.state_mut().current_trigger_events = vec![
        GameEvent::CardsDrawn {
            player_id: p(1),
            count: 1,
            hand_slot: None,
        },
        GameEvent::CardsDrawn {
            player_id: p(3),
            count: 1,
            hand_slot: None,
        },
    ];
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![],
        probe,
        p(0),
    );
    let expr = QuantityExpr::Ref {
        qty: QuantityRef::EventContextPlayerCount {
            filter: PlayerFilter::Opponent,
        },
    };
    let count = quantity::resolve_quantity_with_targets(runner.state(), &expr, &ability);
    assert_eq!(
        count, 1,
        "only the in-range damaged foe must count (P1, not P3)"
    );
}

/// V-P2-25: ControlledByEachPlayer extremum over in-range candidates
/// (CR 801.11, G9). Balance-shape Min/Max over opponents' battlefields on
/// a 5-seat range-1 board: P1=2 lands, P4=3 (in); P2=1 (out, STRICT min,
/// ignored even though extremal), P3=5 (out). Min=2, Max=3.
/// Revert-failing: drop the candidate gate and Min=1/Max=5.
#[test]
fn controlled_by_each_player_extremum_over_in_range_only() {
    use crate::types::ability::{AggregateFunction, PlayerRelation, TypeFilter, TypedFilter};
    use crate::types::mana::ManaColor;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    for _ in 0..2 {
        scenario.add_basic_land(p(1), ManaColor::Green);
    }
    for _ in 0..3 {
        scenario.add_basic_land(p(4), ManaColor::Green);
    }
    scenario.add_basic_land(p(2), ManaColor::Green);
    for _ in 0..5 {
        scenario.add_basic_land(p(3), ManaColor::Green);
    }
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![],
        probe,
        p(0),
    );
    let lands = TargetFilter::Typed(TypedFilter {
        type_filters: vec![TypeFilter::Land],
        ..Default::default()
    });
    // Hostile first branch: the candidate filter precedes the per-candidate
    // count — P2's strict-minimum 1 land is ignored (out-of-range).
    let min_expr = QuantityExpr::Ref {
        qty: QuantityRef::ControlledByEachPlayer {
            filter: lands.clone(),
            aggregate: AggregateFunction::Min,
            relation: PlayerRelation::Opponent,
        },
    };
    let min = quantity::resolve_quantity_with_targets(runner.state(), &min_expr, &ability);
    assert_eq!(min, 2, "Min must range over in-range only (P1=2, not P2=1)");
    let max_expr = QuantityExpr::Ref {
        qty: QuantityRef::ControlledByEachPlayer {
            filter: lands,
            aggregate: AggregateFunction::Max,
            relation: PlayerRelation::Opponent,
        },
    };
    let max = quantity::resolve_quantity_with_targets(runner.state(), &max_expr, &ability);
    assert_eq!(max, 3, "Max must range over in-range only (P4=3, not P3=5)");
}

/// V-P2-26: QuantityCheck reads in-range values via the
/// printed-normalizing condition entry (CR 801.11, G9). "You control more
/// creatures than each opponent": P0=3, in-range max 2 (P1=2, P4=1),
/// out-of-range P2=5 — in-range TRUE, global FALSE. Rebound hostile: the
/// same ability rebound to seat P1 (original P0) still reads printed.
/// Revert-failing: drop the gates and the condition reads global (false).
#[test]
fn quantity_check_condition_reads_in_range_values_printed_keyed() {
    use crate::game::effects::evaluate_condition;
    use crate::types::ability::{
        AbilityCondition, AggregateFunction, Comparator, PlayerRelation, TypeFilter, TypedFilter,
    };

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    for _ in 0..2 {
        scenario.add_vanilla(p(0), 2, 2);
    }
    scenario.add_vanilla(p(1), 2, 2);
    scenario.add_vanilla(p(1), 2, 2);
    scenario.add_vanilla(p(4), 2, 2);
    for _ in 0..5 {
        scenario.add_vanilla(p(2), 2, 2);
    }
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // P0 controls 3 (probe + 2); P1 2; P4 1; P2 5 (out-of-range).
    let creatures_you_control = QuantityExpr::Ref {
        qty: QuantityRef::ObjectCount {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                controller: Some(crate::types::ability::ControllerRef::You),
                ..Default::default()
            }),
        },
    };
    let foes_max = QuantityExpr::Ref {
        qty: QuantityRef::ControlledByEachPlayer {
            filter: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Creature],
                ..Default::default()
            }),
            aggregate: AggregateFunction::Max,
            relation: PlayerRelation::Opponent,
        },
    };
    let condition = AbilityCondition::QuantityCheck {
        lhs: creatures_you_control,
        comparator: Comparator::GT,
        rhs: foes_max,
    };
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![],
        probe,
        p(0),
    );
    assert!(
        evaluate_condition(&condition, runner.state(), &ability),
        "3 > in-range max 2 must hold (global max 5 would fail)"
    );
    // Hostile: rebound to seat P1 (original P0) — the condition entry
    // normalizes to printed (first branch: condition_ability @4681), so
    // "you control" is still P0's 3 and the verdict stays TRUE.
    let mut rebound = ability.clone();
    rebound.controller = p(1);
    rebound.original_controller = Some(p(0));
    assert!(
        evaluate_condition(&condition, runner.state(), &rebound),
        "rebound ability must still key on printed P0 (guard)"
    );
}

/// V-P2-27: per-player scalar aggregates gate to in-range (CR 801.11,
/// G9). HandSize-Max over opponents with an out-of-range larger hand
/// ignored; history variant keeps same-turn-departed via frozen-set
/// membership (CR 800.4i).
/// Revert-failing: drop the aggregate gates and Max is the out-of-range
/// 9 / the departed tally drops out.
#[test]
fn per_player_scalar_aggregates_gate_to_in_range() {
    use crate::types::ability::{AggregateFunction, PlayerScope, TurnWindow};

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    // P2 eliminated BEFORE the snapshot = pre-turn departed.
    scenario.state.players[2].is_eliminated = true;
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Hands: P1=2, P4=3 (in); P2=9 (out, larger — ignored).
    // NOTE: `create_object` already seats hand cards (no manual push —
    // pushing again would double-seat).
    for (seat, cards) in [(1u8, 2usize), (4, 3), (2, 9)] {
        for n in 0..cards {
            let next_id = runner.state().next_object_id;
            crate::game::zones::create_object(
                runner.state_mut(),
                crate::types::identifiers::CardId(next_id),
                p(seat),
                format!("P{seat} Card {n}"),
                Zone::Hand,
            );
        }
    }
    let ability = ResolvedAbility::new(
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Player,
        },
        vec![],
        probe,
        p(0),
    );
    let expr = QuantityExpr::Ref {
        qty: QuantityRef::HandSize {
            player: PlayerScope::Opponent {
                aggregate: AggregateFunction::Max,
            },
        },
    };
    let max = quantity::resolve_quantity_with_targets(runner.state(), &expr, &ability);
    assert_eq!(
        max, 3,
        "larger out-of-range hand (9) must be ignored; Max=3"
    );
    // History hostile: P4 departs SAME-TURN with a life-lost tally of 5;
    // P2 (pre-turn departed) tallies 9. LifeLost-Max over opponents keeps
    // P4's 5 (frozen-set membership, not liveness) and drops P2's 9.
    runner.state_mut().players[4].is_eliminated = true;
    runner.state_mut().players[4].life_lost_this_turn = 5;
    runner.state_mut().players[2].life_lost_this_turn = 9;
    runner.state_mut().players[1].life_lost_this_turn = 3;
    let expr = QuantityExpr::Ref {
        qty: QuantityRef::LifeLost {
            player: PlayerScope::Opponent {
                aggregate: AggregateFunction::Max,
            },
            window: TurnWindow::ThisTurn,
        },
    };
    let max = quantity::resolve_quantity_with_targets(runner.state(), &expr, &ability);
    assert_eq!(
        max, 5,
        "same-turn-departed tally stays (membership); pre-turn drops"
    );
}

/// V-P2-28: departed-vs-snapshot rule pin (CR 801.2c + CR 800.4i).
/// Life-history PlayerCount: same-turn departed INCLUDED (frozen set),
/// pre-turn departed EXCLUDED (snapshot absence).
#[test]
fn departed_membership_follows_frozen_snapshot_not_liveness() {
    use crate::game::quantity::QuantityContext;

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    // P2 departs BEFORE the turn begins (pre-turn departed).
    scenario.state.players[2].is_eliminated = true;
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // P1 departs AFTER the snapshot (same-turn departed).
    runner.state_mut().players[1].is_eliminated = true;
    runner.state_mut().players[1].life_lost_this_turn = 2;
    runner.state_mut().players[2].life_lost_this_turn = 9;
    runner.state_mut().players[4].life_lost_this_turn = 1;
    // P1-discipline: TurnStarted fired (begin_limited asserts) + snapshot
    // membership asserted directly.
    let set = in_range_set(runner.state(), p(0));
    assert!(
        set.contains(&p(1)),
        "same-turn departed stays in the frozen set"
    );
    assert!(!set.contains(&p(2)), "pre-turn departed never in the set");
    // OpponentLostLife is life-history: eliminated candidates admitted,
    // then membership-gated → {P1, P4}, not P2.
    let ctx = QuantityContext::new(probe);
    let count =
        quantity::resolve_player_count(runner.state(), &PlayerFilter::OpponentLostLife, p(0), ctx);
    assert_eq!(
        count, 2,
        "same-turn departed counts; pre-turn departed does not"
    );
}

/// V-P2-29: creatures attack only in-range opponents; none in range
/// means can't attack (CR 801.3, G10 pairing + universe). 5-seat range-1:
/// P0's bear pairs with P1/P4 only. A range-0 P0 bear has an empty map.
/// Revert-failing: drop the pairing gate and P2/P3 pair.
#[test]
fn attacks_pair_only_in_range_and_empty_map_when_none_in_range() {
    use crate::game::combat::{
        get_valid_attack_targets, validate_attack_declaration, AttackTarget,
    };

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Universe over the (solo) attacking team = P0's range.
    let universe = get_valid_attack_targets(runner.state());
    assert_eq!(
        universe.iter().collect::<BTreeSet<_>>(),
        BTreeSet::from([&AttackTarget::Player(p(1)), &AttackTarget::Player(p(4))]),
        "universe must be in-range players only, got {universe:?}"
    );
    // Per-pair: Y validates, X refused, self refused (hostile: the
    // active-team check precedes range — self is in its own set yet never
    // listed).
    validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(1)))], &[])
        .expect("in-range pairing must validate (guard)");
    assert!(
        validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(3)))], &[])
            .is_err(),
        "out-of-range pairing must be refused"
    );
    assert!(
        validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(0)))], &[])
            .is_err(),
        "self-pairing must be refused by the active-team check first"
    );
    // Production entry: declare through the DeclareAttackers action.
    runner.state_mut().phase = Phase::DeclareAttackers;
    runner.state_mut().combat = Some(crate::game::combat::CombatState::default());
    let valid_attacker_ids = crate::game::combat::get_valid_attacker_ids(runner.state());
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: p(0),
        declarer_valid_attacker_ids: valid_attacker_ids.clone(),
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attacker_ids,
        valid_attack_targets: get_valid_attack_targets(runner.state()),
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bear, AttackTarget::Player(p(1)))],
            bands: vec![],
        })
        .expect("in-range declaration must complete");
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .unwrap()
            .attackers
            .iter()
            .any(|info| info.object_id == bear),
        "bear must be listed as attacking"
    );
}

/// V-P2-29 sibling: with no opponents in range, creatures can't attack —
/// a range-0 attacker's universe is empty and every pairing is refused.
#[test]
fn attacker_with_no_in_range_opponent_cannot_attack() {
    use crate::game::combat::{
        get_valid_attack_targets, validate_attack_declaration, AttackTarget,
    };

    let mut scenario = n_seat_limited(5, 1, BTreeMap::from([(p(0), 0)]));
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert!(
        get_valid_attack_targets(runner.state()).is_empty(),
        "range-0 universe must be empty"
    );
    assert!(
        validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(1)))], &[])
            .is_err(),
        "range-0 attacker must pair with nobody"
    );
}

/// V-P2-30: battle protector rule diverges from object_in_range
/// (CR 801.3/508.7e, G10 Battle arm). Siege (a) controlled by the
/// attacker but protected out-of-range is UNATTACKABLE; (b) protected
/// in-range is attackable. Companion: (a) IS in-range for effects
/// (CR 801.2d via controller) — the divergence pinned in one test.
/// Revert-failing: use object_in_range for battles and (a) attacks.
#[test]
fn battle_attackability_keys_on_protector_not_controller() {
    use crate::game::combat::{validate_attack_declaration, AttackTarget};

    fn stage_siege(
        state: &mut GameState,
        controller: PlayerId,
        protector: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = crate::game::zones::create_object(
            state,
            crate::types::identifiers::CardId(state.next_object_id),
            controller,
            name.to_string(),
            Zone::Battlefield,
        );
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types
            .core_types
            .push(crate::types::card_type::CoreType::Battle);
        obj.card_types.subtypes.push("Siege".to_string());
        obj.base_card_types = obj.card_types.clone();
        // Printed defense + counters keep the staged Siege on the
        // battlefield (CR 704.5v SBA bins a zero-defense battle at game
        // start; the SBA reads the `defense` field).
        obj.set_defense(Some(5));
        obj.counters_mut(crate::game::object_reads::Reader::Outside)
            .insert(crate::types::counter::CounterType::Defense, 5);
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Player(protector));
        id
    }

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    // (a) P0 controls; P3 (out-of-range) protects. (b) P1 protects.
    let far_siege = stage_siege(&mut scenario.state, p(0), p(3), "Far Siege");
    let near_siege = stage_siege(&mut scenario.state, p(2), p(1), "Near Siege");
    let walker = scenario
        .add_planeswalker_from_oracle(p(1), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // (a) UNATTACKABLE despite self-control: protector out-of-range.
    assert!(
        validate_attack_declaration(
            runner.state(),
            &[(bear, AttackTarget::Battle(far_siege))],
            &[]
        )
        .is_err(),
        "self-controlled Siege with out-of-range protector must be unattackable"
    );
    // (b) attackable: protector in-range (guard).
    validate_attack_declaration(
        runner.state(),
        &[(bear, AttackTarget::Battle(near_siege))],
        &[],
    )
    .expect("in-range-protected Siege must be attackable");
    // PW-controller sibling: P1's walker is attackable (guard).
    validate_attack_declaration(
        runner.state(),
        &[(bear, AttackTarget::Planeswalker(walker))],
        &[],
    )
    .expect("in-range-controller PW must be attackable");
    // Companion divergence: (a) IS in-range for EFFECTS via its
    // controller (CR 801.2d) — combat never calls object_in_range.
    let snapshot = runner.state().range_snapshot.clone().unwrap();
    assert!(
        range::object_in_range(runner.state(), &snapshot, p(0), far_siege),
        "self-controlled Siege must be in-range for effects (801.2d)"
    );
}

/// V-P2-31: 508.7e reselect refusal + enumeration (G10 writer + entry
/// fn). A listed attacker reselecting to out-of-range destinations is
/// Refused; in-range Reselected; reselect-to-same Unchanged (no journal).
/// Revert-failing: drop the writer/entry gates and P3 is accepted.
#[test]
fn reselect_attack_target_refuses_out_of_range_destinations() {
    use crate::game::combat::{
        reselect_attack_target, valid_reselect_attack_targets, AttackTarget, CombatState,
        ReselectOutcome,
    };

    let mut scenario = five_seat_range_one();
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let far_walker = scenario
        .add_planeswalker_from_oracle(p(3), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let far_siege = {
        let next_id = scenario.state.next_object_id;
        let id = crate::game::zones::create_object(
            &mut scenario.state,
            crate::types::identifiers::CardId(next_id),
            p(0),
            "Far Siege".to_string(),
            Zone::Battlefield,
        );
        let obj = scenario.state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Battle);
        obj.card_types.subtypes.push("Siege".to_string());
        obj.base_card_types = obj.card_types.clone();
        obj.set_defense(Some(5));
        obj.counters_mut(crate::game::object_reads::Reader::Outside)
            .insert(crate::types::counter::CounterType::Defense, 5);
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Player(p(3)));
        id
    };
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Declare the bear attacking P1 through the production action.
    runner.state_mut().phase = Phase::DeclareAttackers;
    runner.state_mut().combat = Some(CombatState::default());
    let valid_attacker_ids = crate::game::combat::get_valid_attacker_ids(runner.state());
    runner.state_mut().waiting_for = WaitingFor::DeclareAttackers {
        player: p(0),
        declarer_valid_attacker_ids: valid_attacker_ids.clone(),
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attacker_ids,
        valid_attack_targets: crate::game::combat::get_valid_attack_targets(runner.state()),
        valid_attack_targets_by_attacker: None,
        attacker_constraints: Default::default(),
    };
    runner
        .act(GameAction::DeclareAttackers {
            attacks: vec![(bear, AttackTarget::Player(p(1)))],
            bands: vec![],
        })
        .expect("declaration completes");
    // Enumeration: out-of-range destinations absent, in-range present.
    let listed = valid_reselect_attack_targets(runner.state(), bear);
    assert!(
        !listed.contains(&AttackTarget::Player(p(3))),
        "out-of-range player absent from reselect enumeration, got {listed:?}"
    );
    assert!(
        !listed.contains(&AttackTarget::Planeswalker(far_walker)),
        "out-of-range PW absent, got {listed:?}"
    );
    assert!(
        !listed.contains(&AttackTarget::Battle(far_siege)),
        "out-of-range-protector battle absent, got {listed:?}"
    );
    assert!(
        listed.contains(&AttackTarget::Player(p(4))),
        "in-range P4 present (guard), got {listed:?}"
    );
    // Writer: out-of-range reselections refused (both 508.7e clauses).
    assert_eq!(
        reselect_attack_target(runner.state_mut(), bear, AttackTarget::Player(p(3))),
        ReselectOutcome::Refused,
        "reselect to out-of-range player refused"
    );
    assert_eq!(
        reselect_attack_target(
            runner.state_mut(),
            bear,
            AttackTarget::Planeswalker(far_walker)
        ),
        ReselectOutcome::Refused,
        "reselect to out-of-range PW refused"
    );
    assert_eq!(
        reselect_attack_target(runner.state_mut(), bear, AttackTarget::Battle(far_siege)),
        ReselectOutcome::Refused,
        "reselect to out-of-range-protector battle refused"
    );
    // Hostile: reselect-to-same is Unchanged (relation-equality precedes
    // range; nothing journaled).
    assert_eq!(
        reselect_attack_target(runner.state_mut(), bear, AttackTarget::Player(p(1))),
        ReselectOutcome::Unchanged,
        "reselect-to-same must be Unchanged (guard)"
    );
    // Reach-guard: in-range reselection journals the new relation.
    assert_eq!(
        reselect_attack_target(runner.state_mut(), bear, AttackTarget::Player(p(4))),
        ReselectOutcome::Reselected,
        "in-range reselect must succeed (guard)"
    );
    let info = runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .find(|info| info.object_id == bear)
        .unwrap();
    assert_eq!(info.attack_target, AttackTarget::Player(p(4)));
    assert_eq!(info.defending_player, p(4));
}

/// V-P2-32: entry-attacking destinations exclude out-of-range (CR 801.3,
/// G10 entry fn, controller param). Myriad-shaped: players, PWs, and
/// battles gated; outside combat the set is empty (non-combat entry
/// unaffected).
/// Revert-failing: drop the entry conjunct and all defenders list.
#[test]
fn entry_attack_destinations_exclude_out_of_range() {
    use crate::game::combat::{valid_entry_attack_targets, AttackTarget, CombatState};
    use crate::types::ability::EntryAttackDestination;

    let mut scenario = five_seat_range_one();
    let _bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let near_walker = scenario
        .add_planeswalker_from_oracle(p(1), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let far_walker = scenario
        .add_planeswalker_from_oracle(p(3), "Jace", "Jace", 8, "[\u{2212}3]: Draw a card.")
        .id();
    let near_siege = {
        let next_id = scenario.state.next_object_id;
        let id = crate::game::zones::create_object(
            &mut scenario.state,
            crate::types::identifiers::CardId(next_id),
            p(2),
            "Near Siege".to_string(),
            Zone::Battlefield,
        );
        let obj = scenario.state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Battle);
        obj.base_card_types = obj.card_types.clone();
        obj.set_defense(Some(5));
        obj.counters_mut(crate::game::object_reads::Reader::Outside)
            .insert(crate::types::counter::CounterType::Defense, 5);
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Player(p(1)));
        id
    };
    let far_siege = {
        let next_id = scenario.state.next_object_id;
        let id = crate::game::zones::create_object(
            &mut scenario.state,
            crate::types::identifiers::CardId(next_id),
            p(0),
            "Far Siege".to_string(),
            Zone::Battlefield,
        );
        let obj = scenario.state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Battle);
        obj.base_card_types = obj.card_types.clone();
        obj.set_defense(Some(5));
        obj.counters_mut(crate::game::object_reads::Reader::Outside)
            .insert(crate::types::counter::CounterType::Defense, 5);
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Player(p(3)));
        id
    };
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // Outside combat: empty (non-combat entry unaffected).
    let outside =
        valid_entry_attack_targets(runner.state(), p(0), &EntryAttackDestination::AnyDefender);
    assert!(
        outside.is_empty(),
        "no entry destinations outside combat, got {outside:?}"
    );
    // In combat (myriad-shaped window): in-range only.
    runner.state_mut().combat = Some(CombatState::default());
    let destinations =
        valid_entry_attack_targets(runner.state(), p(0), &EntryAttackDestination::AnyDefender);
    for present in [
        AttackTarget::Player(p(1)),
        AttackTarget::Player(p(4)),
        AttackTarget::Planeswalker(near_walker),
        AttackTarget::Battle(near_siege),
    ] {
        assert!(
            destinations.contains(&present),
            "in-range {present:?} must list, got {destinations:?}"
        );
    }
    for absent in [
        AttackTarget::Player(p(2)),
        AttackTarget::Player(p(3)),
        AttackTarget::Planeswalker(far_walker),
        AttackTarget::Battle(far_siege),
    ] {
        assert!(
            !destinations.contains(&absent),
            "out-of-range {absent:?} must not list, got {destinations:?}"
        );
    }
}

/// V-P2-33: shared-team-turns defender universe is the attacking-team
/// union (G10 corner-proofing). Synthetic 2HG + asymmetric ranges (P0
/// r0, teammate P1 r1): P2 (teammate-range-only) is LISTED while P0's
/// own pairing to P2 is refused — the universe safely over-approximates
/// and the per-pair gate enforces.
/// Revert-failing: active-only universe drops P2; no per-pair gate lets
/// P0's bear attack P2.
#[test]
fn shared_team_turns_universe_unions_attacking_team_range() {
    use crate::game::combat::{
        get_valid_attack_targets, validate_attack_declaration, AttackTarget,
    };

    // 2HG: {P0, P1} vs {P2, P3}. P0 r0 (self-only), P1 r1.
    let mut config = FormatConfig::two_headed_giant();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range: 1,
        player_overrides: BTreeMap::from([(p(0), 0)]),
    }));
    let mut scenario = GameScenario::new_with_format(config, 4, 42);
    let bear = scenario.add_creature(p(0), "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    assert_eq!(
        players::teammates(runner.state(), p(0)),
        vec![p(1)],
        "2HG teams must be {{P0,P1}} vs {{P2,P3}}"
    );
    assert_eq!(in_range_set(runner.state(), p(0)), BTreeSet::from([p(0)]));
    assert!(in_range_set(runner.state(), p(1)).contains(&p(2)));
    assert!(!in_range_set(runner.state(), p(0)).contains(&p(2)));
    // Universe: P2 listed via the teammate's range (union).
    let universe = get_valid_attack_targets(runner.state());
    assert!(
        universe.contains(&AttackTarget::Player(p(2))),
        "teammate-range-only P2 must list in the union, got {universe:?}"
    );
    // Per-pair: P0's own bear cannot attack P2 (over-approximation is safe).
    assert!(
        validate_attack_declaration(runner.state(), &[(bear, AttackTarget::Player(p(2)))], &[])
            .is_err(),
        "P0's bear must not pair with teammate-range-only P2"
    );
}

/// V-P2-34: apnap/turn rotation is NOT gated (negative pin — ordering is
/// not reachability). On a range-1 board the full ring rotates; the
/// pairing gates stay active on the SAME board (reach-guard).
/// Revert-failing: any rotation gate turns this red.
#[test]
fn turn_rotation_ignores_range_while_pairing_stays_gated() {
    use crate::game::combat::{get_valid_attack_targets, AttackTarget};

    let mut scenario = five_seat_range_one();
    scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    // APNAP order spans the full ring, out-of-range seats included.
    let order = players::apnap_order(runner.state());
    assert_eq!(
        order.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(2), p(3), p(4)]),
        "APNAP must span the full ring, got {order:?}"
    );
    // next_player walks the full ring.
    let mut walked = vec![p(0)];
    let mut seat = p(0);
    for _ in 0..4 {
        seat = players::next_player(runner.state(), seat);
        walked.push(seat);
    }
    assert_eq!(
        walked.iter().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([p(0), p(1), p(2), p(3), p(4)]),
        "turn order must walk the full ring, walked {walked:?}"
    );
    // The turn passes around the ring (production turn entry).
    let mut turn_events = Vec::new();
    turns::start_next_turn(runner.state_mut(), &mut turn_events);
    assert_eq!(runner.state().active_player, p(1), "turn must pass to P1");
    assert!(
        runner.state().range_snapshot.is_some(),
        "snapshot re-taken on the new turn"
    );
    // Reach-guard: pairing gates are ACTIVE on this same board.
    let universe = get_valid_attack_targets(runner.state());
    assert!(
        !universe.contains(&AttackTarget::Player(p(3))),
        "ordering global while reachability scoped — P3 still unattackable by P1"
    );
}

/// V-P2-38: Corrupted static grants only from in-range poisoned foes
/// (CR 801.11-engine, G12 layers arms). Production entry: a real
/// Bonepicker Skirge ("Flying. Corrupted — As long as an opponent has
/// three or more poison counters, this creature has deathtouch and
/// lifelink.") on a 5-seat range-1 board.
/// Revert-failing: drop a G12 conjunct and (a)/(c) wrongly grant.
#[test]
fn corrupted_static_grants_only_from_in_range_poisoned_foes() {
    use crate::game::object_reads::Reader;
    use crate::types::keywords::Keyword;
    let _ = Reader::Outside;

    let mut scenario = five_seat_range_one();
    // Bonepicker Skirge is a 2/2 for {2}{B} (MTGJSON).
    let skirge = scenario
        .add_creature_from_oracle(p(0), "Bonepicker Skirge", 2, 2, BONEPICKER_SKIRGE)
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let has_both = |state: &GameState| {
        let obj = state.objects.get(&skirge).unwrap();
        obj.has_keyword(&Keyword::Deathtouch) && obj.has_keyword(&Keyword::Lifelink)
    };
    let flush = |runner: &mut GameRunner| {
        crate::game::layers::mark_layers_full(runner.state_mut());
        layers::flush_layers(runner.state_mut());
    };
    // (a) Only out-of-range foes at 3+: no grant.
    set_poison(runner.state_mut(), p(2), 3);
    set_poison(runner.state_mut(), p(3), 4);
    flush(&mut runner);
    assert!(
        !has_both(runner.state()),
        "out-of-range-only poison must grant nothing"
    );
    // Below-threshold in-range poison grants nothing (guard).
    set_poison(runner.state_mut(), p(1), 2);
    flush(&mut runner);
    assert!(
        !has_both(runner.state()),
        "in-range poison below 3 must grant nothing (guard)"
    );
    // (b) In-range foe at 3+: grants both (guard).
    set_poison(runner.state_mut(), p(1), 3);
    flush(&mut runner);
    assert!(
        has_both(runner.state()),
        "in-range 3+ poison must grant deathtouch and lifelink (guard)"
    );
    // Sibling: PlayerIsPoisoned{Opponent{Max}} still reads via the G7
    // opponents authority — out-of-range-only poison reads false.
    set_poison(runner.state_mut(), p(1), 0);
    let sibling = crate::types::ability::StaticCondition::PlayerIsPoisoned {
        player: crate::types::ability::PlayerScope::Opponent {
            aggregate: crate::types::ability::AggregateFunction::Max,
        },
    };
    assert!(
        !layers::evaluate_condition(runner.state(), &sibling, p(0), skirge),
        "opponent-poisoned sibling must inherit the G7 gate (false here)"
    );
    set_poison(runner.state_mut(), p(4), 1);
    assert!(
        layers::evaluate_condition(runner.state(), &sibling, p(0), skirge),
        "in-range poisoned foe must read true (guard)"
    );
    set_poison(runner.state_mut(), p(4), 0);
    // Hostile: the same board under UNLIMITED config grants from the
    // out-of-range seats (None-transparent; first branch: the opt wrapper).
    let mut plain = GameScenario::new_n_player(5, 42);
    let plain_skirge = plain
        .add_creature_from_oracle(p(0), "Bonepicker Skirge", 2, 2, BONEPICKER_SKIRGE)
        .id();
    let mut plain_runner = plain.build();
    engine::start_game_skip_mulligan(plain_runner.state_mut());
    assert!(plain_runner.state().range_snapshot.is_none());
    set_poison(plain_runner.state_mut(), p(3), 3);
    crate::game::layers::mark_layers_full(plain_runner.state_mut());
    layers::flush_layers(plain_runner.state_mut());
    let obj = plain_runner.state().objects.get(&plain_skirge).unwrap();
    assert!(
        obj.has_keyword(&Keyword::Deathtouch) && obj.has_keyword(&Keyword::Lifelink),
        "unlimited board must grant from any poisoned foe (None-transparent)"
    );
}

/// V-P2-38 leg (c): AnyPlayerAttackedYouLastTurn unit pin — the G12
/// conjunct on the existential arm. Out-of-range-only attackers read
/// false; an in-range attacker reads true.
#[test]
fn any_player_attacked_you_last_turn_scoped_to_in_range() {
    use crate::types::ability::{AttackedYouScope, StaticCondition};
    use std::collections::{HashMap, HashSet};

    let mut scenario = five_seat_range_one();
    let probe = scenario.add_vanilla(p(0), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let condition = StaticCondition::AnyPlayerAttackedYouLastTurn {
        scope: AttackedYouScope::AnyPlayer,
    };
    // Out-of-range-only attacked-you-last-turn: P2 and P3 attacked P0.
    *runner.state_mut().attacked_defenders_last_turn =
        HashMap::from([(p(2), HashSet::from([p(0)])), (p(3), HashSet::from([p(0)]))]);
    assert!(
        !layers::evaluate_condition(runner.state(), &condition, p(0), probe),
        "out-of-range-only attackers must read false"
    );
    // In-range attacker added: true (guard).
    runner
        .state_mut()
        .attacked_defenders_last_turn
        .insert(p(1), HashSet::from([p(0)]));
    assert!(
        layers::evaluate_condition(runner.state(), &condition, p(0), probe),
        "in-range attacker must read true (guard)"
    );
}

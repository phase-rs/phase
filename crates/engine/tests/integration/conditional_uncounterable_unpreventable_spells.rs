//! A spell's own line joining "this spell can't be countered" and "the damage can't be
//! prevented" under one gate.
//!
//! Banefire: "If X is 5 or more, this spell can't be countered and the damage can't be
//! prevented." Its rulings: a counterspell still targets it, resolves and does everything
//! else; the number checked is the one chosen for X, not the mana spent or the damage dealt.
//! Demonfire: "Hellbent — If you have no cards in hand, …" with the same two halves.
//!
//! Both halves are static abilities of the spell. They function on the stack (CR 113.6), are
//! read live (CR 611.3a) and end with the spell (CR 608.2n).

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, CastingVariant, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const BANEFIRE: &str = "Banefire deals X damage to any target.\nIf X is 5 or more, this spell can't be countered and the damage can't be prevented.";
const DEMONFIRE: &str = "Demonfire deals X damage to any target. If a creature dealt damage this way would die this turn, exile it instead.\nHellbent — If you have no cards in hand, this spell can't be countered and the damage can't be prevented.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn real(scenario: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    let db = crate::support::shared_card_db().expect("integration card database");
    scenario.add_real_card(player, name, zone, db)
}

/// An {X}{R} sorcery in P0's hand, built from its verbatim Oracle text.
fn x_red_sorcery(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, text)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .with_color(vec![ManaColor::Red])
        .id()
}

fn banefire(scenario: &mut GameScenario) -> ObjectId {
    x_red_sorcery(scenario, "Banefire", BANEFIRE)
}

fn demonfire(scenario: &mut GameScenario) -> ObjectId {
    x_red_sorcery(scenario, "Demonfire", DEMONFIRE)
}

fn fund(scenario: &mut GameScenario, player: PlayerId, color: ManaType, amount: usize) {
    scenario.with_mana_pool(
        player,
        vec![ManaUnit::new(color, ObjectId(0), false, vec![]); amount],
    );
}

/// P1's Absorb ({W}{U}{U}) in hand, with the mana to cast it.
fn absorb(scenario: &mut GameScenario) -> ObjectId {
    fund(scenario, P1, ManaType::White, 1);
    fund(scenario, P1, ManaType::Blue, 2);
    real(scenario, P1, "Absorb", Zone::Hand)
}

/// P1's Endure ({3}{W}{W}) in hand, with the mana to cast it.
fn endure(scenario: &mut GameScenario) -> ObjectId {
    fund(scenario, P1, ManaType::White, 5);
    real(scenario, P1, "Endure", Zone::Hand)
}

/// Pass priority until `done`, keeping a copy's targets. Any other prompt is a failure.
fn drive(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..60 {
        if done(runner.state()) {
            return events;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::CopyRetarget { .. } => GameAction::KeepAllCopyTargets,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        events.extend(runner.act(action).expect("drive action").events);
    }
    panic!("the game did not reach the expected point");
}

fn on_stack(state: &GameState, id: ObjectId) -> bool {
    state.stack.iter().any(|entry| entry.id == id)
}

/// Resolve the stack down through `spell`, stopping at the next priority.
fn resolve(runner: &mut GameRunner, spell: ObjectId) -> Vec<GameEvent> {
    assert!(on_stack(runner.state(), spell), "reach guard: on the stack");
    drive(runner, |state| {
        !on_stack(state, spell) && matches!(state.waiting_for, WaitingFor::Priority { .. })
    })
}

/// Resolve everything, ending with an empty stack and a priority window.
fn settle(runner: &mut GameRunner) -> Vec<GameEvent> {
    drive(runner, |state| {
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
    })
}

/// P0 passes, so P1 holds priority.
fn hand_priority_to_p1(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ),
        "{:?}",
        runner.state().waiting_for
    );
}

/// P1 casts Endure ("Prevent all damage that would be dealt to you and permanents you
/// control this turn.") in P0's main phase, and it resolves.
fn resolve_endure(runner: &mut GameRunner, endure: ObjectId) {
    hand_priority_to_p1(runner);
    runner.cast(endure).commit();
    resolve(runner, endure);
    assert_eq!(runner.state().objects[&endure].zone, Zone::Graveyard);
}

/// P1 responds with a counterspell aimed at `spell`; it targets legally and resolves.
fn respond_with_counter(
    runner: &mut GameRunner,
    counterspell: ObjectId,
    spell: ObjectId,
) -> Vec<GameEvent> {
    hand_priority_to_p1(runner);
    runner.cast(counterspell).target_object(spell).commit();
    let events = resolve(runner, counterspell);
    assert_eq!(runner.state().objects[&counterspell].zone, Zone::Graveyard);
    events
}

fn countered(events: &[GameEvent], spell: ObjectId) -> bool {
    events.iter().any(
        |event| matches!(event, GameEvent::SpellCountered { object_id, .. } if *object_id == spell),
    )
}

fn prevented(events: &[GameEvent]) -> Vec<u32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { amount, .. } => Some(*amount),
            _ => None,
        })
        .collect()
}

/// The position and amount of each hit `source` dealt to `target`.
fn dealt(events: &[GameEvent], source: ObjectId, target: ObjectId) -> Vec<(usize, u32)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(to),
                amount,
                ..
            } if *source_id == source && *to == target => Some((index, *amount)),
            _ => None,
        })
        .collect()
}

/// The position and count of each removal of `kind` counters from `host`.
fn removed(events: &[GameEvent], host: ObjectId, kind: &CounterType) -> Vec<(usize, u32)> {
    events
        .iter()
        .enumerate()
        .filter_map(|(index, event)| match event {
            GameEvent::CounterRemoved {
                object_id,
                counter_type,
                count,
                ..
            } if *object_id == host && counter_type == kind => Some((index, *count)),
            _ => None,
        })
        .collect()
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn marked(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// CR 101.2: at X=5 Absorb still targets Banefire, resolves and gains 3 life, but doesn't
/// counter it. At X=4 it does.
#[test]
fn banefire_cant_be_countered_only_at_five_or_more() {
    for (x, stays, life_after) in [(5, true, 18), (4, false, 23)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, x + 1);
        let absorb = absorb(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(banefire).x(x as u32).target_player(P1).commit();
        let events = respond_with_counter(&mut runner, absorb, banefire);

        assert_eq!(countered(&events, banefire), !stays, "X={x}");
        assert_eq!(on_stack(runner.state(), banefire), stays, "X={x}");
        assert_eq!(runner.life(P1), 23, "X={x}: Absorb's life gain happens");
        settle(&mut runner);
        assert_eq!(runner.life(P1), life_after, "X={x}");
        assert_eq!(
            runner.state().objects[&banefire].zone,
            Zone::Graveyard,
            "X={x}"
        );
    }
}

/// CR 615.12: at X=5 Endure prevents none of the damage to its controller; at X=4 all of it.
#[test]
fn banefire_damage_to_a_player_cant_be_prevented_only_at_five_or_more() {
    for (x, life, preventions) in [(5, 15, vec![]), (4, 20, vec![4])] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, x + 1);
        let endure = endure(&mut scenario);
        let mut runner = scenario.build();
        resolve_endure(&mut runner, endure);
        runner.cast(banefire).x(x as u32).target_player(P1).commit();
        let events = settle(&mut runner);
        assert_eq!(runner.life(P1), life, "X={x}");
        assert_eq!(prevented(&events), preventions, "X={x}");
    }
}

/// CR 615.12: the recipient doesn't matter. Wall of Stone (0/8) and Gideon Jura (loyalty 6,
/// CR 120.3c) under Endure.
#[test]
fn banefire_damage_to_permanents_cant_be_prevented_only_at_five_or_more() {
    for (x, wall_damage, loyalty) in [(5, 5, 1), (4, 0, 6)] {
        for name in ["Wall of Stone", "Gideon Jura"] {
            let mut scenario = main_phase();
            let banefire = banefire(&mut scenario);
            fund(&mut scenario, P0, ManaType::Red, x + 1);
            let endure = endure(&mut scenario);
            let target = real(&mut scenario, P1, name, Zone::Battlefield);
            let mut runner = scenario.build();
            resolve_endure(&mut runner, endure);
            if name == "Gideon Jura" {
                assert_eq!(counters(&runner, target, &CounterType::Loyalty), 6);
            }
            runner
                .cast(banefire)
                .x(x as u32)
                .target_object(target)
                .commit();
            settle(&mut runner);
            assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
            if name == "Gideon Jura" {
                assert_eq!(
                    counters(&runner, target, &CounterType::Loyalty),
                    loyalty,
                    "X={x}"
                );
            } else {
                assert_eq!(marked(&runner, target), wall_damage, "X={x}");
            }
        }
    }
}

/// Ruling: Banefire checks the number chosen for X, not the mana spent (CR 107.3a). Two Ruby
/// Medallions ("Red spells you cast cost {1} less to cast.") let X=5 be cast for 4 mana.
#[test]
fn banefire_reads_the_chosen_x_not_the_mana_spent() {
    for counter in [true, false] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        for _ in 0..2 {
            real(&mut scenario, P0, "Ruby Medallion", Zone::Battlefield);
        }
        fund(&mut scenario, P0, ManaType::Red, 4);
        let response = if counter {
            absorb(&mut scenario)
        } else {
            endure(&mut scenario)
        };
        let mut runner = scenario.build();
        if !counter {
            resolve_endure(&mut runner, response);
        }
        assert_eq!(runner.state().players[0].mana_pool.total(), 4);
        runner.cast(banefire).x(5).target_player(P1).commit();
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);
        if counter {
            let events = respond_with_counter(&mut runner, response, banefire);
            assert!(!countered(&events, banefire));
            assert!(on_stack(runner.state(), banefire));
        }
        settle(&mut runner);
        assert_eq!(runner.life(P1), if counter { 18 } else { 15 });
    }
}

/// Ruling: nor does it check the damage it will deal. Furnace of Rath doubles X=4 to 8, and
/// Endure still prevents it whichever of the two P1 applies first (CR 616.1).
#[test]
fn banefire_reads_the_chosen_x_not_the_damage_dealt() {
    for order in [None, Some(0), Some(1)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, 5);
        real(&mut scenario, P0, "Furnace of Rath", Zone::Battlefield);
        let endure = endure(&mut scenario);
        let mut runner = scenario.build();
        if order.is_some() {
            resolve_endure(&mut runner, endure);
        }
        runner.cast(banefire).x(4).target_player(P1).commit();
        if let Some(index) = order {
            drive(&mut runner, |state| {
                matches!(
                    state.waiting_for,
                    WaitingFor::ReplacementChoice { player: P1, .. }
                )
            });
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("P1 orders Furnace of Rath and Endure");
        }
        settle(&mut runner);
        let life = if order.is_some() { 20 } else { 12 };
        assert_eq!(runner.life(P1), life, "order {order:?}");
    }
}

/// CR 122.1c + CR 615.5 + CR 615.12: unpreventable damage still takes the shield counter's
/// additional effect, immediately after the damage.
#[test]
fn unpreventable_banefire_damage_precedes_the_shield_counter_removal() {
    for (x, damage) in [(5, 5), (4, 0)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, x + 1);
        let wall = real(&mut scenario, P1, "Wall of Stone", Zone::Battlefield);
        scenario.with_counter(wall, CounterType::Shield, 1);
        let mut runner = scenario.build();
        runner
            .cast(banefire)
            .x(x as u32)
            .target_object(wall)
            .commit();
        let events = settle(&mut runner);

        assert_eq!(marked(&runner, wall), damage, "X={x}");
        assert_eq!(counters(&runner, wall, &CounterType::Shield), 0, "X={x}");
        let removals = removed(&events, wall, &CounterType::Shield);
        let [(removal, 1)] = removals.as_slice() else {
            panic!("X={x}: expected one shield counter removal, got {removals:?}");
        };
        let hits = dealt(&events, banefire, wall);
        if x == 5 {
            let [(hit, 5)] = hits.as_slice() else {
                panic!("expected one 5-damage hit, got {hits:?}");
            };
            assert!(hit < removal, "damage at {hit}, removal at {removal}");
        } else {
            assert!(hits.is_empty(), "{hits:?}");
        }
    }
}

/// CR 702.16e + CR 615.12: protection's prevention is disabled too. Jade Monolith redirects
/// Banefire to P0, who has protection from Banefire through Runed Halo.
#[test]
fn unpreventable_banefire_damage_ignores_protection_after_a_redirect() {
    for (x, life, preventions) in [(5, 15, vec![]), (4, 20, vec![4])] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, x + 2);
        let wall = real(&mut scenario, P1, "Wall of Stone", Zone::Battlefield);
        let monolith = real(&mut scenario, P0, "Jade Monolith", Zone::Battlefield);
        let halo = real(&mut scenario, P0, "Runed Halo", Zone::Battlefield);
        let mut runner = scenario.build();
        // Direct placement never runs the as-enters choice.
        runner
            .state_mut()
            .objects
            .get_mut(&halo)
            .expect("Runed Halo")
            .chosen_attributes
            .push(ChosenAttribute::CardName("Banefire".to_string()));

        runner
            .cast(banefire)
            .x(x as u32)
            .target_object(wall)
            .commit();
        runner.activate(monolith, 0).target_object(wall).resolve();
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DamageSourceChoice { player: P0, .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseDamageSource { source: banefire })
            .expect("name Banefire as the source");
        let events = settle(&mut runner);

        assert_eq!(runner.life(P0), life, "X={x}");
        assert_eq!(prevented(&events), preventions, "X={x}");
        assert_eq!(marked(&runner, wall), 0, "X={x}: redirected");
    }
}

/// CR 615.12: "the damage" is this spell's only, and the shield it met isn't reduced. Healing
/// Salve's 3-point shield is whole for the Lightning Bolt that follows Banefire at X=5, and
/// used up at X=4.
#[test]
fn unpreventable_banefire_damage_leaves_the_shield_for_the_next_source() {
    for (x, after_banefire, after_bolt) in [(5, 15, 15), (4, 19, 16)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        let bolt = real(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
        fund(&mut scenario, P0, ManaType::Red, x + 2);
        let salve = real(&mut scenario, P1, "Healing Salve", Zone::Hand);
        fund(&mut scenario, P1, ManaType::White, 1);
        let mut runner = scenario.build();
        hand_priority_to_p1(&mut runner);
        runner.cast(salve).modes(&[1]).target_player(P1).commit();
        resolve(&mut runner, salve);

        runner.cast(banefire).x(x as u32).target_player(P1).commit();
        settle(&mut runner);
        assert_eq!(runner.life(P1), after_banefire, "X={x}");
        runner.cast(bolt).target_player(P1).commit();
        settle(&mut runner);
        assert_eq!(runner.life(P1), after_bolt, "X={x}");
    }
}

/// CR 400.7: nothing outlives the spell. Banefire at X=5 is cast again this turn at X=4 with
/// the flashback Past in Flames gave it, and Endure prevents the second one.
#[test]
fn a_recast_banefire_answers_for_its_own_x() {
    let mut scenario = main_phase();
    let banefire = banefire(&mut scenario);
    let past = real(&mut scenario, P0, "Past in Flames", Zone::Hand);
    fund(&mut scenario, P0, ManaType::Red, 6 + 4 + 5);
    let endure = endure(&mut scenario);
    let mut runner = scenario.build();
    resolve_endure(&mut runner, endure);

    runner.cast(banefire).x(5).target_player(P1).commit();
    settle(&mut runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(runner.state().objects[&banefire].zone, Zone::Graveyard);
    runner.cast(past).commit();
    settle(&mut runner);

    runner
        .cast(banefire)
        .casting_variant(CastingVariant::Flashback)
        .x(4)
        .target_player(P1)
        .commit();
    assert!(on_stack(runner.state(), banefire), "the same ObjectId");
    assert_eq!(runner.state().objects[&banefire].cost_x_paid, Some(4));
    let events = settle(&mut runner);
    assert_eq!(runner.life(P1), 15);
    assert_eq!(prevented(&events), vec![4]);
}

/// P0 casts Banefire at P1 and copies it with Reverberate; the copy is on top. Returns it.
fn copy_banefire(
    runner: &mut GameRunner,
    banefire: ObjectId,
    reverberate: ObjectId,
    x: u32,
) -> ObjectId {
    runner.cast(banefire).x(x).target_player(P1).commit();
    copy_with(runner, banefire, reverberate)
}

/// The player with priority copies `spell` with Reverberate, keeping its targets.
fn copy_with(runner: &mut GameRunner, spell: ObjectId, reverberate: ObjectId) -> ObjectId {
    runner.cast(reverberate).target_object(spell).commit();
    resolve(runner, reverberate);
    assert_eq!(runner.state().stack.len(), 2, "the spell and its copy");
    let copy = runner
        .state()
        .stack
        .iter()
        .next_back()
        .expect("the copy")
        .id;
    assert_ne!(copy, spell);
    copy
}

/// CR 707.10: a copy has the value of X and both halves.
#[test]
fn a_copy_of_banefire_keeps_x_and_both_halves() {
    for (x, stays, life) in [(5, true, 13), (4, false, 19)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        let reverberate = real(&mut scenario, P0, "Reverberate", Zone::Hand);
        fund(&mut scenario, P0, ManaType::Red, x + 3);
        let absorb = absorb(&mut scenario);
        let mut runner = scenario.build();
        let copy = copy_banefire(&mut runner, banefire, reverberate, x as u32);
        let events = respond_with_counter(&mut runner, absorb, copy);
        assert_eq!(countered(&events, copy), !stays, "X={x}");
        assert_eq!(on_stack(runner.state(), copy), stays, "X={x}");
        settle(&mut runner);
        assert_eq!(runner.life(P1), life, "X={x}");
    }

    let mut scenario = main_phase();
    let banefire = banefire(&mut scenario);
    let reverberate = real(&mut scenario, P0, "Reverberate", Zone::Hand);
    fund(&mut scenario, P0, ManaType::Red, 8);
    let endure = endure(&mut scenario);
    let mut runner = scenario.build();
    resolve_endure(&mut runner, endure);
    copy_banefire(&mut runner, banefire, reverberate, 5);
    settle(&mut runner);
    assert_eq!(runner.life(P1), 10, "neither the copy nor the original");
}

/// CR 107.3b: cast without paying its mana cost (Omniscience), the only legal X is 0.
#[test]
fn a_free_banefire_has_x_zero_and_can_be_countered() {
    let mut scenario = main_phase();
    let banefire = banefire(&mut scenario);
    real(&mut scenario, P0, "Omniscience", Zone::Battlefield);
    let absorb = absorb(&mut scenario);
    let mut runner = scenario.build();
    runner
        .cast(banefire)
        .free_cast()
        .x(0)
        .target_player(P1)
        .commit();
    assert_eq!(
        runner.state().objects[&banefire].cost_x_paid.unwrap_or(0),
        0
    );
    let events = respond_with_counter(&mut runner, absorb, banefire);
    assert!(countered(&events, banefire));
    settle(&mut runner);
    assert_eq!(runner.life(P1), 23);
}

/// CR 611.3a: hellbent is read as the damage would be dealt. P0 empties its hand after
/// casting Demonfire, or keeps the Lightning Bolt.
#[test]
fn demonfire_reads_the_hand_as_it_deals_damage() {
    for (casts_bolt, life) in [(true, 18), (false, 20)] {
        let mut scenario = main_phase();
        let demonfire = demonfire(&mut scenario);
        let bolt = real(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
        let bears = real(&mut scenario, P0, "Grizzly Bears", Zone::Battlefield);
        fund(&mut scenario, P0, ManaType::Red, 4);
        let endure = endure(&mut scenario);
        let mut runner = scenario.build();
        runner.cast(demonfire).x(2).target_player(P1).commit();
        resolve_endure(&mut runner, endure);
        if casts_bolt {
            runner.cast(bolt).target_object(bears).commit();
            resolve(&mut runner, bolt);
        }
        assert_eq!(runner.state().players[0].hand.is_empty(), casts_bolt);
        assert!(on_stack(runner.state(), demonfire));
        settle(&mut runner);
        assert_eq!(runner.life(P1), life, "casts Bolt: {casts_bolt}");
    }
}

/// CR 109.5: "you" is the current controller of the object the ability is on. P0 is hellbent,
/// so its Demonfire can't be countered; P1 holds cards, so P1's copy of it can.
#[test]
fn demonfire_and_its_copy_each_read_their_own_controllers_hand() {
    let mut scenario = main_phase();
    let demonfire = demonfire(&mut scenario);
    fund(&mut scenario, P0, ManaType::Red, 3);
    let reverberate = real(&mut scenario, P1, "Reverberate", Zone::Hand);
    let first = real(&mut scenario, P1, "Counterspell", Zone::Hand);
    let second = real(&mut scenario, P1, "Counterspell", Zone::Hand);
    real(&mut scenario, P1, "Grizzly Bears", Zone::Hand);
    fund(&mut scenario, P1, ManaType::Red, 2);
    fund(&mut scenario, P1, ManaType::Blue, 4);
    let mut runner = scenario.build();
    runner.cast(demonfire).x(2).target_player(P1).commit();
    hand_priority_to_p1(&mut runner);
    let copy = copy_with(&mut runner, demonfire, reverberate);
    assert_eq!(runner.state().objects[&copy].controller, P1);

    let events = respond_with_counter(&mut runner, first, copy);
    assert!(countered(&events, copy));
    let events = respond_with_counter(&mut runner, second, demonfire);
    assert!(!countered(&events, demonfire));
    assert!(on_stack(runner.state(), demonfire));
    settle(&mut runner);
    assert_eq!(runner.life(P1), 18);
}

/// CR 614.1a + CR 615.12: Demonfire's exile rider follows the damage Endure can't prevent.
#[test]
fn hellbent_demonfire_exiles_a_shielded_creature() {
    for (hellbent, zone) in [(true, Zone::Exile), (false, Zone::Battlefield)] {
        let mut scenario = main_phase();
        let demonfire = demonfire(&mut scenario);
        if !hellbent {
            real(&mut scenario, P0, "Lightning Bolt", Zone::Hand);
        }
        fund(&mut scenario, P0, ManaType::Red, 3);
        let endure = endure(&mut scenario);
        let bears = real(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
        let mut runner = scenario.build();
        resolve_endure(&mut runner, endure);
        runner.cast(demonfire).x(2).target_object(bears).commit();
        settle(&mut runner);
        assert_eq!(
            runner.state().objects[&bears].zone,
            zone,
            "hellbent: {hellbent}"
        );
    }
}

/// CR 615.5 + CR 615.12: Protean Hydra still loses that many counters to damage it can't
/// prevent, after the damage.
#[test]
fn unpreventable_banefire_damage_still_removes_protean_hydras_counters() {
    for (x, damage, left) in [(5, 5, 7), (4, 0, 8)] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        fund(&mut scenario, P0, ManaType::Red, x + 1);
        let hydra = real(&mut scenario, P1, "Protean Hydra", Zone::Battlefield);
        scenario.with_counter(hydra, CounterType::Plus1Plus1, 12);
        let mut runner = scenario.build();
        assert_eq!(counters(&runner, hydra, &CounterType::Plus1Plus1), 12);
        runner
            .cast(banefire)
            .x(x as u32)
            .target_object(hydra)
            .commit();
        let events = settle(&mut runner);

        assert_eq!(runner.state().phase, Phase::PreCombatMain);
        assert_eq!(marked(&runner, hydra), damage, "X={x}");
        assert_eq!(
            counters(&runner, hydra, &CounterType::Plus1Plus1),
            left,
            "X={x}"
        );
        let removals = removed(&events, hydra, &CounterType::Plus1Plus1);
        let first_removal = removals.first().expect("the counters come off").0;
        let hits = dealt(&events, banefire, hydra);
        if x == 5 {
            let [(hit, 5)] = hits.as_slice() else {
                panic!("expected one 5-damage hit, got {hits:?}");
            };
            assert!(*hit < first_removal, "{hits:?} {removals:?}");
        } else {
            assert!(hits.is_empty(), "{hits:?}");
        }
    }
}

/// CR 101.2 + CR 106.6: Boseiju's mana makes Banefire uncounterable below X=5, where its own
/// gated prohibition stops nothing.
#[test]
fn boseiju_mana_makes_a_small_banefire_uncounterable() {
    for boseiju_mana in [true, false] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        let boseiju = real(
            &mut scenario,
            P0,
            "Boseiju, Who Shelters All",
            Zone::Battlefield,
        );
        fund(
            &mut scenario,
            P0,
            ManaType::Red,
            if boseiju_mana { 4 } else { 5 },
        );
        let absorb = absorb(&mut scenario);
        let mut runner = scenario.build();
        if boseiju_mana {
            runner
                .state_mut()
                .objects
                .get_mut(&boseiju)
                .expect("Boseiju")
                .tapped = false;
            runner
                .act(GameAction::ActivateAbility {
                    source_id: boseiju,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("tap Boseiju for mana");
            assert_eq!(runner.life(P0), 18, "Boseiju's 2 life");
        }
        assert_eq!(runner.state().players[0].mana_pool.total(), 5);
        runner.cast(banefire).x(4).target_player(P1).commit();
        assert_eq!(runner.state().players[0].mana_pool.total(), 0);

        let events = respond_with_counter(&mut runner, absorb, banefire);
        assert_eq!(countered(&events, banefire), !boseiju_mana);
        assert_eq!(on_stack(runner.state(), banefire), boseiju_mana);
        settle(&mut runner);
        assert_eq!(runner.life(P1), if boseiju_mana { 19 } else { 23 });
    }
}

/// CR 101.2: the same for Overmaster's "The next instant or sorcery spell you cast this turn
/// can't be countered."
#[test]
fn overmaster_makes_a_small_banefire_uncounterable() {
    for casts_overmaster in [true, false] {
        let mut scenario = main_phase();
        let banefire = banefire(&mut scenario);
        let overmaster = real(&mut scenario, P0, "Overmaster", Zone::Hand);
        scenario.add_card_to_library_top(P0, "Forest");
        fund(&mut scenario, P0, ManaType::Red, 6);
        let absorb = absorb(&mut scenario);
        let mut runner = scenario.build();
        if casts_overmaster {
            runner.cast(overmaster).commit();
            settle(&mut runner);
        }
        runner.cast(banefire).x(4).target_player(P1).commit();
        let events = respond_with_counter(&mut runner, absorb, banefire);
        assert_eq!(countered(&events, banefire), !casts_overmaster);
        assert_eq!(on_stack(runner.state(), banefire), casts_overmaster);
        settle(&mut runner);
        assert_eq!(runner.life(P1), if casts_overmaster { 19 } else { 23 });
    }
}

/// P0 resolves Overmaster, casts `name` at P1 and copies it with Reverberate. P1 aims one
/// Counterspell at the copy and another at the original, which Overmaster protects.
fn counter_the_copy_then_the_overmastered_original(
    name: &str,
    x: Option<u32>,
    copy_stays: bool,
    life: i32,
) {
    let mut scenario = main_phase();
    let overmaster = real(&mut scenario, P0, "Overmaster", Zone::Hand);
    let spell = real(&mut scenario, P0, name, Zone::Hand);
    let reverberate = real(&mut scenario, P0, "Reverberate", Zone::Hand);
    scenario.add_card_to_library_top(P0, "Forest");
    fund(
        &mut scenario,
        P0,
        ManaType::Red,
        4 + x.unwrap_or(0) as usize,
    );
    let first = real(&mut scenario, P1, "Counterspell", Zone::Hand);
    let second = real(&mut scenario, P1, "Counterspell", Zone::Hand);
    fund(&mut scenario, P1, ManaType::Blue, 4);
    let mut runner = scenario.build();
    runner.cast(overmaster).commit();
    settle(&mut runner);

    let mut cast = runner.cast(spell).target_player(P1);
    if let Some(x) = x {
        cast = cast.x(x);
    }
    cast.commit();
    assert!(
        runner.state().objects[&spell]
            .static_definitions
            .iter_all()
            .any(|definition| definition.mode == StaticMode::CantBeCountered
                && definition.condition.is_none()),
        "{name} X={x:?}: reach guard: Overmaster's grant is on the original"
    );
    let copy = copy_with(&mut runner, spell, reverberate);

    let events = respond_with_counter(&mut runner, first, copy);
    assert_eq!(
        countered(&events, copy),
        !copy_stays,
        "{name} X={x:?}: copy"
    );
    assert_eq!(on_stack(runner.state(), copy), copy_stays, "{name} X={x:?}");
    let events = respond_with_counter(&mut runner, second, spell);
    assert!(!countered(&events, spell), "{name} X={x:?}: original");
    assert!(on_stack(runner.state(), spell), "{name} X={x:?}");
    settle(&mut runner);
    assert_eq!(runner.life(P1), life, "{name} X={x:?}");
}

/// CR 707.2 + CR 707.10: a copy of Banefire has its X and its own gated prohibition, but not
/// the one Overmaster gave the spell that was cast.
#[test]
fn a_copy_of_an_overmastered_banefire_has_only_banefires_own_protection() {
    for (x, copy_stays, life) in [(4, false, 16), (5, true, 10)] {
        counter_the_copy_then_the_overmastered_original("Banefire", Some(x), copy_stays, life);
    }
}

/// CR 707.2 + CR 707.10: the same for a spell with no counter text of its own.
#[test]
fn a_copy_of_an_overmastered_lightning_bolt_can_be_countered() {
    counter_the_copy_then_the_overmastered_original("Lightning Bolt", None, false, 17);
}

/// CR 707.2: a printed "This spell can't be countered." is rules text, so the copy has it.
#[test]
fn a_copy_of_volcanic_fallout_keeps_its_printed_protection() {
    let mut scenario = main_phase();
    let fallout = real(&mut scenario, P0, "Volcanic Fallout", Zone::Hand);
    let reverberate = real(&mut scenario, P0, "Reverberate", Zone::Hand);
    fund(&mut scenario, P0, ManaType::Red, 5);
    let absorb = absorb(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(fallout).commit();
    let copy = copy_with(&mut runner, fallout, reverberate);
    let events = respond_with_counter(&mut runner, absorb, copy);
    assert!(!countered(&events, copy));
    assert!(on_stack(runner.state(), copy));
    settle(&mut runner);
    assert_eq!(runner.life(P1), 19, "20 + 3 from Absorb - 2 - 2");
}

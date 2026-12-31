//! CR 510.2 + CR 603.2c + CR 120.1: "Whenever one or more creatures you control
//! deal combat damage to one or more players" triggers once per combat damage
//! step in which at least one creature its controller controls deals combat
//! damage to at least one player — however many players were hit — and never on
//! combat damage dealt only to creatures, planeswalkers or battles, nor on
//! noncombat damage. Each firing keeps only the damage its own source filter
//! matched (CR 608.2c).
//!
//! Both printed members of the class are loaded from the card database with
//! `add_real_card`, so the parsed abilities under test are the production
//! parse. Verbatim Oracle text (Scryfall):
//!
//!   Contaminant Grafter: "Trample, toxic 1 / Whenever one or more creatures
//!     you control deal combat damage to one or more players, proliferate. /
//!     Corrupted — At the beginning of your end step, if an opponent has three
//!     or more poison counters, draw a card, then you may put a land card from
//!     your hand onto the battlefield."
//!   The Destined Thief: "The Destined Thief can't be blocked. / {U}, {T}:
//!     Another target creature you control can't be blocked this turn. /
//!     Whenever one or more creatures you control deal combat damage to one or
//!     more players, draw a card, then discard a card. If you have a full
//!     party, instead draw three cards."
//!
//! Every other card is a printed card from the integration fixture: Grizzly
//! Bears, Centaur Courser, Goblin Piker and Fugitive Wizard (vanilla), Fencing
//! Ace (double strike), Ramunap Excavator (a Cleric whose land-play permission
//! never comes up), Jace Beleren (no ability is activated), Island (P0's
//! library and opening hand), Colossal Dreadmaw (6/6 trample), Harm's Way and
//! the Plains that pays for it, Prodigal Pyromancer ("{T}: This creature deals 1
//! damage to any target."), Invasion of Zendikar (a Siege with defense 3; its
//! enters trigger never fires, as it starts on the battlefield) and Hordewing
//! Skaab ("Whenever one or more Zombies you control deal combat damage to one
//! or more of your opponents, you may draw cards equal to the number of
//! opponents dealt damage this way. If you do, discard that many cards."). The
//! Thief's {U} is paid from a seeded mana pool.
//!
//! Grafter's Corrupted end-step ability (draw, then optionally put a land onto
//! the battlefield, CR 603.4) is covered by `corrupted_intervening_if.rs`.
//!
//! Trample audit (CR 702.19b): V6 has the controller assign lethal damage to
//! the blocker and choose to assign Contaminant Grafter's excess damage to
//! the defending player. The negative legs keep Grafter at home and attack
//! with Grizzly Bears, which has no trample.

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const CONTAMINANT_GRAFTER: &str = "Contaminant Grafter";
const THE_DESTINED_THIEF: &str = "The Destined Thief";
const GRIZZLY_BEARS: &str = "Grizzly Bears";
const LIBRARY_SIZE: usize = 10;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture must be present")
}

fn add(scenario: &mut GameScenario, owner: PlayerId, name: &str) -> ObjectId {
    scenario.add_real_card(owner, name, Zone::Battlefield, db())
}

/// A game at P0's precombat main phase with `players` seats, a library of
/// Islands for P0 (The Destined Thief draws) and one Island in P0's hand, so a
/// discard after a draw is a real choice between two cards.
fn board(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 12_140);
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..LIBRARY_SIZE {
        scenario.add_real_card(P0, "Island", Zone::Library, db());
    }
    scenario.add_real_card(P0, "Island", Zone::Hand, db());
    scenario
}

fn firings(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .count()
}

/// The stored trigger event of every `source` firing on the stack.
fn firing_contexts(runner: &GameRunner, source: ObjectId) -> Vec<Option<GameEvent>> {
    runner
        .state()
        .stack
        .iter()
        .filter_map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility {
                source_id,
                trigger_event,
                ..
            } if *source_id == source => Some(trigger_event.clone()),
            _ => None,
        })
        .collect()
}

/// Whether `events` record a `source` ability triggering or resolving. A
/// driver that resolves the stack can resolve a firing before the test reads
/// the stack, so the resolution is checked as well as the trigger.
fn fired_in(events: &[GameEvent], source: ObjectId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::AbilityTriggered { source_id, .. }
                | GameEvent::EffectResolved { source_id, .. } if *source_id == source
        )
    })
}

/// One combat damage record: the player, its per-source amounts sorted by
/// source, and its total.
type CombatRecord = (PlayerId, Vec<(ObjectId, u32)>, u32);

/// Every `CombatDamageDealtToPlayer` record in `events`, sorted by player.
fn combat_records(events: &[GameEvent]) -> Vec<CombatRecord> {
    let mut records: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CombatDamageDealtToPlayer {
                player_id,
                source_amounts,
                total_damage,
                ..
            } => {
                let mut amounts = source_amounts.clone();
                amounts.sort();
                Some((*player_id, amounts, *total_damage))
            }
            _ => None,
        })
        .collect();
    records.sort();
    records
}

/// The incarnations the raw combat records in `events` hold for `source`.
fn incarnations_of(events: &[GameEvent], source: ObjectId) -> Vec<ObjectIncarnationRef> {
    let mut found: Vec<ObjectIncarnationRef> = Vec::new();
    for event in events {
        if let GameEvent::CombatDamageDealtToPlayer {
            source_incarnations,
            ..
        } = event
        {
            for incarnation in source_incarnations {
                if incarnation.object_id == source && !found.contains(incarnation) {
                    found.push(*incarnation);
                }
            }
        }
    }
    assert_eq!(found.len(), 1, "one incarnation of {source:?}: {found:?}");
    found
}

/// Make P1 the active player with priority in its precombat main phase.
fn give_p1_the_turn(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
}

fn poison(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].poison_counters
}

fn counters(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn hand(runner: &GameRunner) -> usize {
    runner.state().players[0].hand.len()
}

fn library(runner: &GameRunner) -> usize {
    runner.state().players[0].library.len()
}

fn graveyard(runner: &GameRunner) -> usize {
    runner.state().players[0].graveyard.len()
}

/// Give a real planeswalker its printed loyalty on the battlefield.
fn set_loyalty(runner: &mut GameRunner, id: ObjectId, loyalty: u32) {
    let object = runner.state_mut().objects.get_mut(&id).expect("the walker");
    object.set_loyalty(Some(loyalty));
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, loyalty);
}

/// Pass priority, declaring no attackers or blockers, until `stop`.
fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameRunner) -> bool) {
    for _ in 0..400 {
        if stop(runner) {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("no blockers");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected decision: {other:?}"),
        }
    }
    panic!(
        "never reached the stop condition: phase={:?} waiting_for={:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
}

/// Declare `attacks` at the first attack declaration.
fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    drive_until(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner
        .declare_attackers(attacks)
        .expect("declare attackers");
}

/// Drive to the block declaration.
fn reach_blocks(runner: &mut GameRunner) {
    drive_until(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. })
    });
}

/// CR 509.1b: a block declaration that disobeys a restriction is illegal, so
/// the engine rejects it and still waits for the same declaration.
fn assert_block_rejected(runner: &mut GameRunner, blocker: ObjectId, attacker: ObjectId) {
    assert!(
        runner
            .act(GameAction::DeclareBlockers {
                assignments: vec![(blocker, attacker)],
            })
            .is_err(),
        "blocking {attacker:?} with {blocker:?} must be illegal"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ));
}

/// Continue combat — answering each block declaration with the `blocks`
/// (blocker, attacker) pairs whose blocker that player controls, and each
/// damage assignment with lethal damage to every blocker and the rest to the
/// player (CR 510.1c + CR 702.19b) — until `source` has a firing on the stack
/// (returns its count) or combat is over (returns 0).
fn collect(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)], source: ObjectId) -> usize {
    collect_events(runner, blocks, source).0
}

/// [`collect`], also returning every event the driven actions produced.
fn collect_events(
    runner: &mut GameRunner,
    blocks: &[(ObjectId, ObjectId)],
    source: ObjectId,
) -> (usize, Vec<GameEvent>) {
    let mut events = Vec::new();
    for _ in 0..64 {
        let fired = firings(runner, source);
        if fired > 0 {
            return (fired, events);
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::DeclareBlockers { player, .. } => {
                let assignments = blocks
                    .iter()
                    .copied()
                    .filter(|(blocker, _)| runner.state().objects[blocker].controller == player)
                    .collect();
                let result = runner
                    .act(GameAction::DeclareBlockers { assignments })
                    .expect("declare blockers");
                events.extend(result.events);
            }
            WaitingFor::AssignCombatDamage {
                total_damage,
                blockers,
                trample,
                ..
            } => {
                let mut left = total_damage;
                let assignments = blockers
                    .iter()
                    .map(|slot| {
                        let share = slot.lethal_minimum.min(left);
                        left -= share;
                        (slot.blocker_id, share)
                    })
                    .collect();
                let trample_damage = if trample.is_some() { left } else { 0 };
                let result = runner
                    .act(GameAction::AssignCombatDamage {
                        mode: Default::default(),
                        assignments,
                        trample_damage,
                        controller_damage: 0,
                    })
                    .expect("assign combat damage");
                events.extend(result.events);
            }
            WaitingFor::Priority { .. }
                if matches!(
                    runner.state().phase,
                    Phase::EndCombat | Phase::PostCombatMain
                ) =>
            {
                return (0, events);
            }
            WaitingFor::Priority { .. } => {
                let result = runner.act(GameAction::PassPriority).expect("pass priority");
                events.extend(result.events);
            }
            other => panic!("unexpected decision: {other:?}"),
        }
    }
    panic!("combat never finished");
}

/// Resolve the stack, proliferating onto `proliferate_pick`, accepting each
/// optional effect and discarding the first offered card at each discard
/// prompt. Returns the number of discard prompts answered.
fn settle(runner: &mut GameRunner, proliferate_pick: &[TargetRef]) -> usize {
    let mut discards = 0;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::ProliferateChoice { .. } => {
                runner
                    .act(GameAction::SelectTargets {
                        targets: proliferate_pick.to_vec(),
                    })
                    .expect("proliferate choice");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept the optional effect");
            }
            WaitingFor::DiscardChoice { cards, count, .. } => {
                discards += 1;
                runner
                    .act(GameAction::SelectCards {
                        cards: cards.into_iter().take(count).collect(),
                    })
                    .expect("discard");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            _ => break,
        }
    }
    assert!(runner.state().stack.is_empty(), "the stack must settle");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "settled at {:?}",
        runner.state().waiting_for
    );
    discards
}

/// V1. CR 510.2 + CR 603.2c: combat damage to two opponents in one step is one
/// trigger event, so Contaminant Grafter fires once and proliferates once.
/// Control: both attackers at the same opponent also fire once.
#[test]
fn grafter_fires_once_when_two_players_are_hit_in_one_step() {
    for (bears_defender, label) in [(P2, "two players hit"), (P1, "one player hit twice")] {
        let mut scenario = board(3);
        let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
        let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
        let holder = add(&mut scenario, P0, GRIZZLY_BEARS);
        scenario.with_counter(holder, CounterType::Plus1Plus1, 1);
        let mut runner = scenario.build();
        let (p1_life, p2_life) = (runner.life(P1), runner.life(P2));

        declare(
            &mut runner,
            &[
                (grafter, AttackTarget::Player(P1)),
                (bears, AttackTarget::Player(bears_defender)),
            ],
        );
        assert_eq!(collect(&mut runner, &[], grafter), 1, "{label}");

        // CR 702.164c: toxic gives P1 one poison counter in addition to the
        // life loss (CR 120.3a); the reach guard proves Grafter's combat
        // damage reached P1.
        assert_eq!(poison(&runner, P1), 1, "{label}");
        if bears_defender == P2 {
            assert_eq!(runner.life(P1), p1_life - 5, "{label}");
            assert_eq!(runner.life(P2), p2_life - 2, "{label}");
            assert_eq!(
                poison(&runner, P2),
                0,
                "{label}: Grizzly Bears has no toxic"
            );
        } else {
            assert_eq!(runner.life(P1), p1_life - 7, "{label}");
        }

        // CR 701.34a: one proliferate adds exactly one counter of each kind.
        settle(&mut runner, &[TargetRef::Object(holder)]);
        assert_eq!(
            counters(&runner, holder, CounterType::Plus1Plus1),
            2,
            "{label}"
        );
        assert_eq!(firings(&runner, grafter), 0, "{label}");
    }
}

// V2. CR 120.1: combat damage dealt only to a creature or a planeswalker is not
// damage to a player, so Contaminant Grafter does not fire. Grafter stays home
// in the negative legs. CR 702.19b allows a blocked trampler's controller
// to assign excess damage to the player after assigning lethal damage to
// blockers. Each leg has its own regression test. Leg (c) is the paired positive.

/// V2(a). Grizzly Bears is blocked by P1's Grizzly Bears and both die: its
/// only combat damage is dealt to a creature.
#[test]
fn grafter_ignores_combat_damage_dealt_only_to_a_blocker() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
    let blocker = add(&mut scenario, P1, GRIZZLY_BEARS);
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    declare(&mut runner, &[(bears, AttackTarget::Player(P1))]);
    assert_eq!(collect(&mut runner, &[(blocker, bears)], grafter), 0);
    assert_eq!(runner.state().objects[&blocker].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), p1_life);
    assert_eq!(poison(&runner, P1), 0);
    assert!(runner.state().stack.is_empty());
}

/// V2(b). Grizzly Bears attacks P1's Jace Beleren, unblocked. It has no
/// trample, so none of its damage can be assigned to the defending player
/// (CR 702.19f), and CR 306.8 turns the damage into loyalty loss.
#[test]
fn grafter_ignores_combat_damage_dealt_only_to_a_planeswalker() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
    let jace = add(&mut scenario, P1, "Jace Beleren");
    let mut runner = scenario.build();
    set_loyalty(&mut runner, jace, 3);
    let p1_life = runner.life(P1);

    declare(&mut runner, &[(bears, AttackTarget::Planeswalker(jace))]);
    assert_eq!(collect(&mut runner, &[], grafter), 0);
    assert_eq!(counters(&runner, jace, CounterType::Loyalty), 1);
    assert_eq!(runner.life(P1), p1_life);
    assert_eq!(poison(&runner, P1), 0);
    assert!(runner.state().stack.is_empty());
}

/// V2(c). Paired positive: Grafter hits P1 unblocked and fires once.
#[test]
fn grafter_fires_when_it_hits_a_player_unblocked() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    declare(&mut runner, &[(grafter, AttackTarget::Player(P1))]);
    assert_eq!(collect(&mut runner, &[], grafter), 1);
    assert_eq!(runner.life(P1), p1_life - 5);
    assert_eq!(poison(&runner, P1), 1);
}

/// V3. "Creatures you control" deal combat damage on the opponent's turn only
/// as blockers, and damage to an attacking creature is not damage to a player
/// (CR 120.1): Grafter, at home and not in combat, does not fire. Leg (b): the
/// opponent's unblocked creature hits Grafter's controller — a player, but not
/// dealt damage by a creature Grafter's controller controls — and Grafter does
/// not fire either. Trample has no effect for a blocker (CR 702.19a).
#[test]
fn grafter_ignores_its_controllers_blocks_and_the_opponents_hits() {
    for blocked in [true, false] {
        let mut scenario = board(2);
        let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
        let courser = add(&mut scenario, P0, "Centaur Courser");
        let attacker = add(&mut scenario, P1, GRIZZLY_BEARS);
        let mut runner = scenario.build();
        give_p1_the_turn(&mut runner);
        let p0_life = runner.life(P0);

        declare(&mut runner, &[(attacker, AttackTarget::Player(P0))]);
        let blocks: &[(ObjectId, ObjectId)] = if blocked { &[(courser, attacker)] } else { &[] };
        assert_eq!(
            collect(&mut runner, blocks, grafter),
            0,
            "blocked={blocked}"
        );
        if blocked {
            assert_eq!(runner.state().objects[&attacker].zone, Zone::Graveyard);
            assert_eq!(runner.life(P0), p0_life);
        } else {
            assert_eq!(runner.life(P0), p0_life - 2);
        }
        assert!(runner.state().stack.is_empty());
    }
}

/// V4. CR 510.4: with a double striker in combat there are two combat damage
/// steps, each its own trigger event — one Grafter firing per step.
#[test]
fn grafter_fires_once_in_each_combat_damage_step() {
    let mut scenario = board(3);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let ace = add(&mut scenario, P0, "Fencing Ace");
    let holder = add(&mut scenario, P0, GRIZZLY_BEARS);
    scenario.with_counter(holder, CounterType::Plus1Plus1, 1);
    let mut runner = scenario.build();
    let (p1_life, p2_life) = (runner.life(P1), runner.life(P2));

    declare(
        &mut runner,
        &[
            (ace, AttackTarget::Player(P1)),
            (grafter, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(collect(&mut runner, &[], grafter), 1, "first-strike step");
    assert_eq!(runner.life(P1), p1_life - 1);
    assert_eq!(runner.life(P2), p2_life);
    settle(&mut runner, &[TargetRef::Object(holder)]);
    assert_eq!(counters(&runner, holder, CounterType::Plus1Plus1), 2);

    assert_eq!(collect(&mut runner, &[], grafter), 1, "regular step");
    assert_eq!(runner.life(P1), p1_life - 2);
    assert_eq!(runner.life(P2), p2_life - 5);
    settle(&mut runner, &[TargetRef::Object(holder)]);
    assert_eq!(counters(&runner, holder, CounterType::Plus1Plus1), 3);
}

/// V6. Trample and toxic: a blocked Contaminant Grafter assigns lethal damage
/// to its blocker and the excess to the defending player (CR 702.19b). That
/// excess is combat damage to a player, so Grafter fires, and toxic 1 gives
/// P1 a poison counter (CR 702.164c). Proliferate then chooses a player as
/// well as a permanent: P1's poison counter and the +1/+1 counter each grow by
/// one (CR 701.34a).
#[test]
fn blocked_grafter_tramples_over_poisons_and_proliferates_a_player() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let holder = add(&mut scenario, P0, GRIZZLY_BEARS);
    scenario.with_counter(holder, CounterType::Plus1Plus1, 1);
    let blocker = add(&mut scenario, P1, GRIZZLY_BEARS);
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    declare(&mut runner, &[(grafter, AttackTarget::Player(P1))]);
    assert_eq!(collect(&mut runner, &[(blocker, grafter)], grafter), 1);
    assert_eq!(runner.state().objects[&blocker].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), p1_life - 3, "5 power minus 2 lethal");
    assert_eq!(poison(&runner, P1), 1);

    settle(
        &mut runner,
        &[TargetRef::Object(holder), TargetRef::Player(P1)],
    );
    assert_eq!(poison(&runner, P1), 2);
    assert_eq!(counters(&runner, holder, CounterType::Plus1Plus1), 2);
}

/// V5. The class's second member, The Destined Thief: one loot (CR 121.1 +
/// CR 701.9a) for a step that hits two players, and no firing for a step whose
/// only combat damage is dealt to a blocker. Its own type line is one party
/// member, below a full party (CR 700.8), so it draws one card and discards.
#[test]
fn destined_thief_loots_once_per_step_and_ignores_blocked_damage() {
    {
        let mut scenario = board(3);
        let thief = add(&mut scenario, P0, THE_DESTINED_THIEF);
        let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
        let mut runner = scenario.build();
        let (hand_before, graveyard_before) = (hand(&runner), graveyard(&runner));

        declare(
            &mut runner,
            &[
                (thief, AttackTarget::Player(P1)),
                (bears, AttackTarget::Player(P2)),
            ],
        );
        assert_eq!(collect(&mut runner, &[], thief), 1);
        assert_eq!(settle(&mut runner, &[]), 1, "one discard");
        assert_eq!(library(&runner), LIBRARY_SIZE - 1);
        assert_eq!(hand(&runner), hand_before);
        assert_eq!(graveyard(&runner), graveyard_before + 1);
    }
    {
        let mut scenario = board(2);
        let thief = add(&mut scenario, P0, THE_DESTINED_THIEF);
        let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
        let blocker = add(&mut scenario, P1, GRIZZLY_BEARS);
        let mut runner = scenario.build();

        declare(&mut runner, &[(bears, AttackTarget::Player(P1))]);
        assert_eq!(collect(&mut runner, &[(blocker, bears)], thief), 0);
        assert_eq!(runner.state().objects[&blocker].zone, Zone::Graveyard);
        assert!(runner.state().stack.is_empty());
        assert_eq!(library(&runner), LIBRARY_SIZE);
    }
}

/// V7. "The Destined Thief can't be blocked": blocking it is illegal
/// (CR 509.1b), while the same blocker may legally block Grizzly Bears beside
/// it (the reach guard). The unblocked Thief's damage to P1 then fires its
/// trigger.
#[test]
fn destined_thief_cannot_be_blocked() {
    let mut scenario = board(2);
    let thief = add(&mut scenario, P0, THE_DESTINED_THIEF);
    let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
    let courser = add(&mut scenario, P1, "Centaur Courser");
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    declare(
        &mut runner,
        &[
            (thief, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P1)),
        ],
    );
    reach_blocks(&mut runner);
    assert_block_rejected(&mut runner, courser, thief);
    assert_eq!(collect(&mut runner, &[(courser, bears)], thief), 1);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), p1_life - 2, "only the Thief connects");
}

/// V8. "{U}, {T}: Another target creature you control can't be blocked this
/// turn." After the activation the Thief is tapped and cannot attack, and the
/// targeted Grizzly Bears cannot be blocked (CR 509.1b), while the untargeted
/// Goblin Piker can (the reach guard). The Bears' combat damage to P1 fires the
/// Thief's trigger even though the Thief is not in combat.
#[test]
fn destined_thief_makes_another_creature_unblockable() {
    let mut scenario = board(2);
    let thief = add(&mut scenario, P0, THE_DESTINED_THIEF);
    let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
    let piker = add(&mut scenario, P0, "Goblin Piker");
    let courser = add(&mut scenario, P1, "Centaur Courser");
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![])],
    );
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    runner.activate(thief, 0).target_object(bears).resolve();
    assert_eq!(
        runner.state().players[0].mana_pool.total(),
        0,
        "{{U}} was paid",
    );
    assert!(runner.state().objects[&thief].tapped, "{{T}} was paid");
    assert!(runner.state().stack.is_empty());

    declare(
        &mut runner,
        &[
            (bears, AttackTarget::Player(P1)),
            (piker, AttackTarget::Player(P1)),
        ],
    );
    reach_blocks(&mut runner);
    assert_block_rejected(&mut runner, courser, bears);
    assert_eq!(collect(&mut runner, &[(courser, piker)], thief), 1);
    assert_eq!(runner.state().objects[&piker].zone, Zone::Graveyard);
    assert_eq!(runner.life(P1), p1_life - 2, "only the Bears connect");
}

/// V9. "If you have a full party, instead draw three cards": with a Cleric
/// (Ramunap Excavator), a Rogue (the Thief), a Warrior (Goblin Piker) and a
/// Wizard (Fugitive Wizard), P0 has a full party (CR 700.8 + CR 700.8c), so the
/// trigger draws three cards instead of drawing one and discarding: no discard
/// prompt opens although P0 holds cards it could discard.
#[test]
fn destined_thief_draws_three_with_a_full_party() {
    let mut scenario = board(2);
    let thief = add(&mut scenario, P0, THE_DESTINED_THIEF);
    add(&mut scenario, P0, "Ramunap Excavator");
    add(&mut scenario, P0, "Goblin Piker");
    add(&mut scenario, P0, "Fugitive Wizard");
    let mut runner = scenario.build();
    let (hand_before, graveyard_before) = (hand(&runner), graveyard(&runner));

    declare(&mut runner, &[(thief, AttackTarget::Player(P1))]);
    assert_eq!(collect(&mut runner, &[], thief), 1);
    assert_eq!(settle(&mut runner, &[]), 0, "no discard");
    assert_eq!(library(&runner), LIBRARY_SIZE - 3);
    assert_eq!(hand(&runner), hand_before + 3);
    assert_eq!(graveyard(&runner), graveyard_before);
}

/// F1. CR 510.2 + CR 614.9 + CR 603.2c + CR 608.2c: P1 attacks with Colossal
/// Dreadmaw (6/6 trample) and P0 blocks with Contaminant Grafter. P1 casts
/// Harm's Way, choosing Grafter as the source and P0 as the new recipient. P1
/// may split Dreadmaw's damage as it likes (CR 702.19b); the driver assigns
/// lethal 5 to Grafter and 1 to P0. Harm's Way redirects two of Grafter's five
/// damage to P0, and that damage is still combat damage dealt by Grafter. The
/// step's record for P0 therefore holds both sources, 3 damage in all. Grafter
/// fires once, before state-based actions destroy it, and its firing keeps only
/// the damage its "creatures you control" filter matched: Grafter's 2.
#[test]
fn grafter_firing_keeps_only_its_own_redirected_damage() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let dreadmaw = add(&mut scenario, P1, "Colossal Dreadmaw");
    add(&mut scenario, P1, "Plains");
    let harms_way = scenario.add_real_card(P1, "Harm's Way", Zone::Hand, db());
    let mut runner = scenario.build();
    give_p1_the_turn(&mut runner);
    let p0_life = runner.life(P0);

    declare(&mut runner, &[(dreadmaw, AttackTarget::Player(P0))]);
    reach_blocks(&mut runner);
    runner
        .act(GameAction::DeclareBlockers {
            assignments: vec![(grafter, dreadmaw)],
        })
        .expect("Grafter blocks Dreadmaw");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    let cast = runner.cast(harms_way).target_player(P0).resolve();
    assert!(matches!(
        cast.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player, options, .. }
            if *player == P1 && options.contains(&grafter)
    ));
    runner
        .act(GameAction::ChooseDamageSource { source: grafter })
        .expect("choose Grafter as the source");
    assert_eq!(runner.state().objects[&harms_way].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());

    let (fired, events) = collect_events(&mut runner, &[], grafter);
    assert_eq!(fired, 1);
    let mut both = vec![(grafter, 2), (dreadmaw, 1)];
    both.sort();
    assert_eq!(combat_records(&events), vec![(P0, both, 3)], "raw record");
    assert_eq!(runner.life(P0), p0_life - 3);
    assert_eq!(
        runner.state().objects[&dreadmaw].damage_marked(Reader::Outside),
        3
    );
    assert_eq!(runner.state().objects[&grafter].zone, Zone::Graveyard);

    let contexts = firing_contexts(&runner, grafter);
    let [Some(GameEvent::CombatDamageDealtToPlayer {
        player_id,
        source_amounts,
        total_damage,
        source_incarnations,
    })] = contexts.as_slice()
    else {
        panic!("one Grafter firing carrying a combat record: {contexts:?}");
    };
    assert_eq!(*player_id, P0);
    assert_eq!(source_amounts, &vec![(grafter, 2)]);
    assert_eq!(*total_damage, 2);
    assert!(
        !source_incarnations.is_empty()
            && source_incarnations
                .iter()
                .all(|source| source.object_id == grafter),
        "{source_incarnations:?}"
    );
}

/// F2(a). CR 120.2b: Prodigal Pyromancer's "{T}: This creature deals 1 damage
/// to any target" is damage dealt by an ability, not combat damage. P1 loses
/// the life (CR 120.3a), and Grafter does not trigger, although the Pyromancer
/// is a creature P0 controls and P1 is a player.
#[test]
fn grafter_ignores_noncombat_damage_to_a_player() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let pyromancer = add(&mut scenario, P0, "Prodigal Pyromancer");
    let mut runner = scenario.build();
    let p1_life = runner.life(P1);

    let outcome = runner.activate(pyromancer, 0).target_player(P1).resolve();
    assert!(!fired_in(outcome.events(), grafter), "no Grafter firing");
    assert!(outcome.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            source_id,
            target: TargetRef::Player(player),
            amount: 1,
            is_combat: false,
            ..
        } if *source_id == pyromancer && *player == P1
    )));
    assert!(runner.state().objects[&pyromancer].tapped, "{{T}} was paid");
    assert_eq!(runner.life(P1), p1_life - 1);
    assert_eq!(firings(&runner, grafter), 0);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
}

/// F2(b). CR 120.1 + CR 120.3h: a battle is not a player. Grizzly Bears
/// attacks P0's Invasion of Zendikar, which P1 protects (CR 310.9b), and its
/// combat damage removes two of the three defense counters. Grafter does not
/// trigger.
#[test]
fn grafter_ignores_combat_damage_dealt_only_to_a_battle() {
    let mut scenario = board(2);
    let grafter = add(&mut scenario, P0, CONTAMINANT_GRAFTER);
    let bears = add(&mut scenario, P0, GRIZZLY_BEARS);
    let siege = add(&mut scenario, P0, "Invasion of Zendikar");
    let mut runner = scenario.build();
    let defense = counters(&runner, siege, CounterType::Defense);
    assert_eq!(defense, 3, "printed defense");
    let (p0_life, p1_life) = (runner.life(P0), runner.life(P1));

    declare(&mut runner, &[(bears, AttackTarget::Battle(siege))]);
    // CR 310.11 + CR 310.12a: a Siege with no protector gets one as a
    // state-based action, chosen from among its controller's opponents: P1.
    assert_eq!(runner.state().objects[&siege].protector(), Some(P1));
    let (fired, events) = collect_events(&mut runner, &[], grafter);
    assert_eq!(fired, 0);
    assert!(!fired_in(&events, grafter), "no Grafter firing");
    assert!(
        combat_records(&events).is_empty(),
        "no player was dealt damage"
    );
    assert_eq!(counters(&runner, siege, CounterType::Defense), defense - 2);
    assert_eq!(runner.life(P0), p0_life);
    assert_eq!(runner.life(P1), p1_life);
    assert!(runner.state().stack.is_empty());
}

/// F1, second card. CR 603.2c + CR 608.2c: Hordewing Skaab reads the firing's
/// records ("draw cards equal to the number of opponents dealt damage this
/// way"). Hordewing Skaab and Grizzly Bears both hit P1, and another Grizzly
/// Bears hits P2. Only P1 was dealt damage by a Zombie, so the firing keeps
/// P1's record narrowed to Hordewing Skaab's 3 damage, and P0 draws one card
/// and then discards one.
#[test]
fn hordewing_skaab_firing_keeps_only_zombie_damage() {
    let mut scenario = board(3);
    let skaab = add(&mut scenario, P0, "Hordewing Skaab");
    let bears_p1 = add(&mut scenario, P0, GRIZZLY_BEARS);
    let bears_p2 = add(&mut scenario, P0, GRIZZLY_BEARS);
    let mut runner = scenario.build();
    let (hand_before, graveyard_before) = (hand(&runner), graveyard(&runner));

    declare(
        &mut runner,
        &[
            (skaab, AttackTarget::Player(P1)),
            (bears_p1, AttackTarget::Player(P1)),
            (bears_p2, AttackTarget::Player(P2)),
        ],
    );
    let (fired, events) = collect_events(&mut runner, &[], skaab);
    assert_eq!(fired, 1);
    let mut p1_sources = vec![(skaab, 3), (bears_p1, 2)];
    p1_sources.sort();
    assert_eq!(
        combat_records(&events),
        vec![(P1, p1_sources, 5), (P2, vec![(bears_p2, 2)], 2)],
        "raw records"
    );
    assert_eq!(
        firing_contexts(&runner, skaab),
        vec![Some(GameEvent::CombatDamageDealtToPlayer {
            player_id: P1,
            source_amounts: vec![(skaab, 3)],
            total_damage: 3,
            source_incarnations: incarnations_of(&events, skaab),
        })]
    );

    assert_eq!(settle(&mut runner, &[]), 1, "one discard");
    assert_eq!(library(&runner), LIBRARY_SIZE - 1, "one opponent counted");
    assert_eq!(hand(&runner), hand_before);
    assert_eq!(graveyard(&runner), graveyard_before + 1);
}

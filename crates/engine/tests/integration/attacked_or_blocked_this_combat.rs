//! "At end of combat, if this creature attacked or blocked this combat, …"
//! (CR 511.2 + CR 603.4): the condition reads which exact object attacked or
//! blocked in the current combat, not what is still in combat. Every attack and
//! block here is a declared one.
//!
//! Every card is built from its verbatim Oracle text (MTGJSON AtomicCards) and
//! driven through public actions (`DeclareAttackers`, `DeclareBlockers`,
//! `PassPriority`, casts, activations and `CrewVehicle`). Grizzly Bears, Memnite
//! and Yoked Ox have no rules text.

use engine::game::combat::{AttackTarget, BlockHistoryPair, CombatState};
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TriggerCondition;
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

const HOME_GUARD: &str = "At end of combat, if this creature attacked or blocked this combat, put a -0/-1 counter on this creature and create a 0/1 white Deserter creature token.";
const DRAGSTER: &str = "At end of combat, if this Vehicle attacked or blocked this combat, put a velocity counter on it. Then if it has two or more velocity counters on it, sacrifice it and draw two cards.\nCrew 2 (Tap any number of creatures you control with total power 2 or more: This Vehicle becomes an artifact creature until end of turn.)";
const DREADMAW: &str = "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)";
const RECONNAISSANCE: &str = "{0}: Remove target attacking creature you control from combat and untap it. (If you activate during end of combat, the creature will untap after it deals combat damage.)";
const LABYRINTH_OF_SKOPHOS: &str =
    "{T}: Add {C}.\n{4}, {T}: Remove target attacking or blocking creature from combat.";
/// Labyrinth's removal ability is its second line.
const LABYRINTH_REMOVE: usize = 1;
const RELENTLESS_ASSAULT: &str = "Untap all creatures that attacked this turn. After this main phase, there is an additional combat phase followed by an additional main phase.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const SHATTER: &str = "Destroy target artifact.";
const CLOUDSHIFT: &str =
    "Exile target creature you control, then return that card to the battlefield under your control.";
const MIRROR_MATCH: &str = "Cast this spell only during the declare blockers step.\nFor each creature attacking you or a planeswalker you control, create a token that's a copy of that creature and that's blocking that creature. Exile those tokens at end of combat.";

// ── Board helpers ───────────────────────────────────────────────────────

/// A precombat main phase with both libraries stocked, so no draw ends the game.
fn scenario() -> GameScenario {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        s.with_library_top(player, &["Forest", "Forest", "Forest", "Forest"]);
    }
    s
}

fn home_guard(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature_from_oracle(player, "Kjeldoran Home Guard", 1, 6, HOME_GUARD)
        .with_subtypes(vec!["Human", "Soldier"])
        .id()
}

fn bears(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Grizzly Bears", 2, 2).id()
}

fn dragster(s: &mut GameScenario, velocity_counters: u32) -> ObjectId {
    let id = s
        .add_creature(P0, "Daredevil Dragster", 4, 4)
        .as_artifact()
        .with_subtypes(vec!["Vehicle"])
        .from_oracle_text(DRAGSTER)
        .id();
    s.with_counter(id, velocity(), velocity_counters);
    id
}

fn free_spell(
    s: &mut GameScenario,
    player: PlayerId,
    name: &str,
    is_instant: bool,
    text: &str,
) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, name, is_instant, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn velocity() -> CounterType {
    CounterType::Generic("velocity".to_string())
}

// ── Driving helpers ─────────────────────────────────────────────────────

/// Pass priority, ordering simultaneous triggers as offered, until `done` holds.
/// Any other prompt is a failure. Returns the events those actions emitted.
fn pass_until(
    runner: &mut GameRunner,
    label: &str,
    done: impl Fn(&GameState) -> bool,
) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..96 {
        if done(runner.state()) {
            return events;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("{label}: unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).expect("advance the game").events);
    }
    panic!("{label}: never reached; phase {:?}", runner.state().phase);
}

fn has_priority(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// Declare `attackers` in the `combat`-th combat phase of the turn.
fn attack(runner: &mut GameRunner, combat: u32, attackers: &[ObjectId]) {
    pass_until(runner, "declare attackers", |s| {
        matches!(s.waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    assert_eq!(
        runner
            .state()
            .steps_started_this_turn
            .count(Phase::BeginCombat),
        combat,
        "the expected combat phase"
    );
    let defender = if runner.state().active_player == P0 {
        P1
    } else {
        P0
    };
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(defender)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("declare attackers");
}

/// Declare `blocks` (blocker, attacker) and stop at the active player's priority
/// in the declare blockers step.
fn block(runner: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
    pass_until(runner, "declare blockers", |s| {
        matches!(s.waiting_for, WaitingFor::DeclareBlockers { .. })
    });
    runner.declare_blockers(blocks).expect("declare blockers");
    pass_until(runner, "declare blockers priority", |s| {
        s.phase == Phase::DeclareBlockers && has_priority(s)
    });
}

/// Stop at the first priority window of the end of combat step.
fn to_end_of_combat(runner: &mut GameRunner) -> Vec<GameEvent> {
    pass_until(runner, "end of combat", |s| {
        s.phase == Phase::EndCombat && has_priority(s)
    })
}

/// Run into the postcombat main phase with an empty stack.
fn finish_combat(runner: &mut GameRunner) -> Vec<GameEvent> {
    pass_until(runner, "postcombat main", |s| {
        s.phase == Phase::PostCombatMain && s.stack.is_empty() && has_priority(s)
    })
}

/// Cast Relentless Assault from the postcombat main phase: cast before the attack,
/// it would untap nothing.
fn cast_relentless_assault(runner: &mut GameRunner, assault: ObjectId) {
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    runner.cast(assault).resolve();
    assert_eq!(zone(runner, assault), Zone::Graveyard, "it resolved");
}

/// CR 702.122a: tap `crewer` to crew `vehicle`, and let the ability resolve.
fn crew(runner: &mut GameRunner, vehicle: ObjectId, crewer: ObjectId) {
    for creature_ids in [vec![], vec![crewer]] {
        runner
            .act(GameAction::CrewVehicle {
                vehicle_id: vehicle,
                creature_ids,
            })
            .expect("crew the Vehicle");
    }
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&vehicle]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "the crewed Vehicle is a creature"
    );
}

/// Resolve `spell`, cast at `target` while a triggered ability waits below it.
fn respond(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    let below = runner.state().stack.len();
    let _ = runner.cast(spell).target_object(target).commit();
    assert_eq!(
        runner.state().stack.len(),
        below + 1,
        "the response is on the stack"
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        below,
        "only the response resolved"
    );
}

// ── Observations ────────────────────────────────────────────────────────

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn hand(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn counters(runner: &GameRunner, id: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn incarnation(runner: &GameRunner, id: ObjectId) -> ObjectIncarnationRef {
    ObjectIncarnationRef::from_object(&runner.state().objects[&id])
}

fn combat(runner: &GameRunner) -> &CombatState {
    runner.state().combat.as_ref().expect("in combat")
}

fn declared_blockers(runner: &GameRunner) -> Vec<ObjectIncarnationRef> {
    combat(runner)
        .creature_blocked_attackers_this_combat
        .iter()
        .map(|pair| pair.blocker)
        .collect()
}

/// The sources of the triggered abilities on the stack.
fn trigger_sources(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .stack
        .iter()
        .map(|entry| match &entry.kind {
            StackEntryKind::TriggeredAbility { source_id, .. } => *source_id,
            other => panic!("expected only triggered abilities, got {other:?}"),
        })
        .collect()
}

/// Whether `id` carries the end of combat ability with its printed condition.
fn carries_the_trigger(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .trigger_definitions
        .iter_all()
        .any(|entry| {
            let trigger = entry.definition();
            trigger.mode == TriggerMode::Phase
                && trigger.phase == Some(Phase::EndCombat)
                && trigger.condition
                    == Some(TriggerCondition::Or {
                        conditions: vec![
                            TriggerCondition::SourceAttackedThisCombat,
                            TriggerCondition::SourceBlockedThisCombat,
                        ],
                    })
        })
}

/// The controllers of the Deserter tokens, each checked to be a 0/1 white creature.
fn deserter_controllers(runner: &GameRunner) -> Vec<PlayerId> {
    runner
        .state()
        .battlefield
        .iter()
        .map(|id| &runner.state().objects[id])
        .filter(|object| object.card_types.subtypes.iter().any(|s| s == "Deserter"))
        .map(|object| {
            assert!(object.is_token);
            assert!(object.card_types.core_types.contains(&CoreType::Creature));
            assert_eq!(object.power(Reader::Outside), Some(0));
            assert_eq!(object.toughness(Reader::Outside), Some(1));
            assert_eq!(object.color, vec![ManaColor::White]);
            object.controller
        })
        .collect()
}

/// The Home Guard's ability resolved exactly once: one -0/-1 counter (CR 122.1a)
/// and one Deserter for its controller.
fn assert_home_guard_result(runner: &GameRunner, guard: ObjectId, label: &str) {
    let object = &runner.state().objects[&guard];
    assert_eq!(object.zone, Zone::Battlefield, "{label}");
    assert_eq!(
        counters(
            runner,
            guard,
            CounterType::PowerToughness {
                power: 0,
                toughness: -1
            }
        ),
        1,
        "{label}: one -0/-1 counter"
    );
    assert_eq!(object.toughness(Reader::Outside), Some(5), "{label}");
    assert_eq!(
        deserter_controllers(runner),
        vec![object.controller],
        "{label}: one Deserter"
    );
}

/// The Home Guard's ability never triggered: a full-toughness creature without
/// counters, and no Deserter.
fn assert_home_guard_untouched(runner: &GameRunner, guard: ObjectId, label: &str) {
    let object = &runner.state().objects[&guard];
    assert_eq!(object.zone, Zone::Battlefield, "{label}");
    assert!(object.counters(Reader::Outside).is_empty(), "{label}");
    assert_eq!(object.toughness(Reader::Outside), Some(6), "{label}");
    assert!(deserter_controllers(runner).is_empty(), "{label}");
}

// ── R1 to R5, R15: attacked, blocked, neither, or gone ──────────────────

#[derive(Clone, Copy, PartialEq)]
enum GuardRole {
    Attacks,
    Blocks,
    StaysOut,
}

#[derive(Clone, Copy)]
enum Outcome {
    Triggers,
    Silent,
    /// CR 511.2: a creature that has left the battlefield has no ability left to
    /// trigger as the end of combat step begins.
    Dies,
}

struct CombatRow {
    label: &'static str,
    guard: PlayerId,
    role: GuardRole,
    /// P0's other creature, which attacks.
    attacker: Option<(&'static str, i32, i32)>,
    /// P1's other creature, which blocks the only attacker.
    blocker: Option<(&'static str, i32, i32, &'static str)>,
    outcome: Outcome,
}

/// CR 603.4 + CR 508.1a + CR 509.1a: the ability triggers when its own source is
/// the creature declared as an attacker or a blocker, and not for another creature.
#[test]
fn home_guard_triggers_only_after_its_own_attack_or_block() {
    let bears = Some(("Grizzly Bears", 2, 2));
    for row in [
        CombatRow {
            label: "it attacks unblocked",
            guard: P0,
            role: GuardRole::Attacks,
            attacker: None,
            blocker: None,
            outcome: Outcome::Triggers,
        },
        CombatRow {
            label: "it blocks a creature that dies",
            guard: P1,
            role: GuardRole::Blocks,
            attacker: Some(("Memnite", 1, 1)),
            blocker: None,
            outcome: Outcome::Triggers,
        },
        CombatRow {
            label: "it does not block",
            guard: P1,
            role: GuardRole::StaysOut,
            attacker: bears,
            blocker: None,
            outcome: Outcome::Silent,
        },
        CombatRow {
            label: "it stays home while another creature attacks",
            guard: P0,
            role: GuardRole::StaysOut,
            attacker: bears,
            blocker: None,
            outcome: Outcome::Silent,
        },
        CombatRow {
            label: "it stays out while another creature blocks",
            guard: P1,
            role: GuardRole::StaysOut,
            attacker: bears,
            blocker: Some(("Yoked Ox", 0, 4, "")),
            outcome: Outcome::Silent,
        },
        CombatRow {
            label: "it attacks and dies",
            guard: P0,
            role: GuardRole::Attacks,
            attacker: None,
            blocker: Some(("Colossal Dreadmaw", 6, 6, DREADMAW)),
            outcome: Outcome::Dies,
        },
    ] {
        let label = row.label;
        let mut s = scenario();
        let guard = home_guard(&mut s, row.guard);
        let other_attacker = row
            .attacker
            .map(|(name, power, toughness)| s.add_creature(P0, name, power, toughness).id());
        let other_blocker = row.blocker.map(|(name, power, toughness, text)| {
            s.add_creature_from_oracle(P1, name, power, toughness, text)
                .id()
        });
        let mut runner = s.build();

        let attacker = match row.role {
            GuardRole::Attacks => guard,
            GuardRole::Blocks | GuardRole::StaysOut => other_attacker.expect("another attacker"),
        };
        let blocker = match row.role {
            GuardRole::Blocks => Some(guard),
            GuardRole::Attacks | GuardRole::StaysOut => other_blocker,
        };
        let declared_attacker = incarnation(&runner, attacker);
        let declared_blocks: Vec<_> = blocker
            .map(|id| BlockHistoryPair {
                blocker: incarnation(&runner, id),
                attacker: declared_attacker,
            })
            .into_iter()
            .collect();
        attack(&mut runner, 1, &[attacker]);
        if row.guard == P1 || blocker.is_some() {
            let blocks: Vec<_> = blocker.map(|id| (id, attacker)).into_iter().collect();
            block(&mut runner, &blocks);
        }
        to_end_of_combat(&mut runner);

        // Reach: this combat's declarations are on record.
        let ledger = combat(&runner);
        assert!(
            ledger
                .attacking_incarnations_this_combat
                .contains(&declared_attacker),
            "{label}: the attack is recorded"
        );
        let recorded_blocks: Vec<_> = ledger
            .creature_blocked_attackers_this_combat
            .iter()
            .copied()
            .collect();
        assert_eq!(recorded_blocks, declared_blocks, "{label}: the blocks");
        if row.role == GuardRole::Blocks {
            assert_eq!(
                zone(&runner, attacker),
                Zone::Graveyard,
                "{label}: the blocked creature is gone before the ability resolves"
            );
        }

        match row.outcome {
            Outcome::Triggers => {
                assert_eq!(trigger_sources(&runner), vec![guard], "{label}");
                finish_combat(&mut runner);
                assert_home_guard_result(&runner, guard, label);
            }
            Outcome::Silent => {
                assert!(runner.state().stack.is_empty(), "{label}: no trigger");
                finish_combat(&mut runner);
                assert_home_guard_untouched(&runner, guard, label);
            }
            Outcome::Dies => {
                assert_eq!(zone(&runner, guard), Zone::Graveyard, "{label}");
                assert!(runner.state().stack.is_empty(), "{label}: no trigger");
                finish_combat(&mut runner);
                assert!(deserter_controllers(&runner).is_empty(), "{label}");
            }
        }
    }
}

// ── R6, R7: removed from combat ─────────────────────────────────────────

/// CR 506.4: a creature removed from combat stops being an attacking or blocking
/// creature, but it did attack or block this combat.
#[test]
fn home_guard_triggers_after_being_removed_from_combat() {
    // Reconnaissance removes the attacking Home Guard.
    let mut s = scenario();
    let guard = home_guard(&mut s, P0);
    let reconnaissance = s
        .add_enchantment_from_oracle(P0, "Reconnaissance", RECONNAISSANCE)
        .id();
    let mut runner = s.build();
    attack(&mut runner, 1, &[guard]);
    runner
        .activate(reconnaissance, 0)
        .target_object(guard)
        .resolve();
    assert!(combat(&runner)
        .attackers
        .iter()
        .all(|attacker| attacker.object_id != guard));
    assert_eq!(zone(&runner, guard), Zone::Battlefield);
    assert_ne!(runner.state().phase, Phase::EndCombat);
    to_end_of_combat(&mut runner);
    assert_eq!(trigger_sources(&runner), vec![guard]);
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "removed attacker");

    // Labyrinth of Skophos removes the blocking Home Guard.
    let mut s = scenario();
    let guard = home_guard(&mut s, P1);
    let attacker = bears(&mut s, P0);
    let labyrinth = s
        .add_land_from_oracle(P0, "Labyrinth of Skophos", LABYRINTH_OF_SKOPHOS)
        .id();
    let mut runner = s.build();
    attack(&mut runner, 1, &[attacker]);
    block(&mut runner, &[(guard, attacker)]);
    assert!(combat(&runner).blocker_to_attacker.contains_key(&guard));
    // CR 500.5: mana empties between steps, so the payment is funded here.
    for _ in 0..4 {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    runner
        .activate(labyrinth, LABYRINTH_REMOVE)
        .target_object(guard)
        .resolve();
    assert!(!combat(&runner).blocker_to_attacker.contains_key(&guard));
    assert_eq!(zone(&runner, guard), Zone::Battlefield);
    assert_ne!(runner.state().phase, Phase::EndCombat);
    to_end_of_combat(&mut runner);
    assert_eq!(trigger_sources(&runner), vec![guard]);
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "removed blocker");
}

// ── R8, R14: "this combat" ends with the combat ─────────────────────────

/// CR 500.8: an added combat phase is a new combat, in which a Home Guard that
/// attacked only in the first one has not attacked.
#[test]
fn an_attack_in_an_earlier_combat_does_not_count() {
    let mut s = scenario();
    let guard = home_guard(&mut s, P0);
    let other = bears(&mut s, P0);
    let assault = free_spell(&mut s, P0, "Relentless Assault", false, RELENTLESS_ASSAULT);
    let mut runner = s.build();
    attack(&mut runner, 1, &[guard]);
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "first combat");

    cast_relentless_assault(&mut runner, assault);
    attack(&mut runner, 2, &[other]);
    to_end_of_combat(&mut runner);
    assert!(combat(&runner)
        .attacking_incarnations_this_combat
        .contains(&incarnation(&runner, other)));
    assert!(runner.state().stack.is_empty(), "no trigger");
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "after the second combat");
}

/// The blocking twin: the turn's block history keeps the first combat's block,
/// and the second combat's history does not hold it.
#[test]
fn a_block_in_an_earlier_combat_does_not_count() {
    let mut s = scenario();
    let guard = home_guard(&mut s, P1);
    let attacker = bears(&mut s, P0);
    let assault = free_spell(&mut s, P0, "Relentless Assault", false, RELENTLESS_ASSAULT);
    let mut runner = s.build();
    attack(&mut runner, 1, &[attacker]);
    block(&mut runner, &[(guard, attacker)]);
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "first combat");

    cast_relentless_assault(&mut runner, assault);
    attack(&mut runner, 2, &[attacker]);
    block(&mut runner, &[]);
    to_end_of_combat(&mut runner);
    let current = incarnation(&runner, guard);
    assert!(combat(&runner)
        .attacking_incarnations_this_combat
        .contains(&incarnation(&runner, attacker)));
    assert!(runner
        .state()
        .creature_blocked_attackers_this_turn
        .iter()
        .any(|pair| pair.blocker == current));
    assert!(!declared_blockers(&runner).contains(&current));
    assert!(runner.state().stack.is_empty(), "no trigger");
    finish_combat(&mut runner);
    assert_home_guard_result(&runner, guard, "after the second combat");
}

// ── R9: the source leaves with the trigger on the stack ─────────────────

/// Ruling: "You put the Deserter token onto the battlefield even if you can't put
/// a -0/-1 counter on Kjeldoran Home Guard." CR 603.4: the recheck asks about the
/// object that attacked or blocked, which is still true after it has left.
#[test]
fn home_guard_returned_in_response_still_leaves_a_deserter() {
    for controller in [P0, P1] {
        let mut s = scenario();
        let guard = home_guard(&mut s, controller);
        let other = bears(&mut s, P0);
        let unsummon = free_spell(&mut s, P0, "Unsummon", true, UNSUMMON);
        let mut runner = s.build();
        if controller == P0 {
            attack(&mut runner, 1, &[guard]);
        } else {
            attack(&mut runner, 1, &[other]);
            block(&mut runner, &[(guard, other)]);
        }
        to_end_of_combat(&mut runner);
        assert_eq!(trigger_sources(&runner), vec![guard]);
        respond(&mut runner, unsummon, guard);
        assert_eq!(zone(&runner, guard), Zone::Hand);
        assert_eq!(trigger_sources(&runner), vec![guard], "still on the stack");
        finish_combat(&mut runner);
        assert_eq!(deserter_controllers(&runner), vec![controller]);
        assert_eq!(zone(&runner, guard), Zone::Hand);
        assert!(runner.state().objects[&guard]
            .counters(Reader::Outside)
            .is_empty());
    }
}

// ── R10: entered blocking ───────────────────────────────────────────────

/// CR 509.4: a creature put onto the battlefield blocking is "blocking" but never
/// "blocked", so Mirror Match's copy of the Home Guard makes no Deserter. The copy
/// has the ability (CR 707.2).
#[test]
fn a_copy_that_entered_blocking_never_blocked() {
    let mut s = scenario();
    let guard = home_guard(&mut s, P1);
    let mirror = free_spell(&mut s, P0, "Mirror Match", true, MIRROR_MATCH);
    let mut runner = s.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    attack(&mut runner, 1, &[guard]);
    pass_until(&mut runner, "P0's window", |s| {
        s.phase == Phase::DeclareBlockers
            && matches!(s.waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    runner.cast(mirror).resolve();

    assert_ne!(runner.state().phase, Phase::EndCombat);
    let copies: Vec<_> = combat(&runner)
        .blocker_to_attacker
        .iter()
        .filter(|(_, attackers)| attackers.contains(&guard))
        .map(|(blocker, _)| *blocker)
        .collect();
    let [copy] = copies[..] else {
        panic!("one copy blocks the Home Guard, got {copies:?}");
    };
    let object = &runner.state().objects[&copy];
    assert!(object.is_token);
    assert_eq!(object.controller, P0);
    assert!(carries_the_trigger(&runner, copy));
    assert!(declared_blockers(&runner)
        .iter()
        .all(|blocker| blocker.object_id != copy));

    let mut events = to_end_of_combat(&mut runner);
    assert!(
        trigger_sources(&runner).contains(&guard),
        "the attacking original triggers"
    );
    assert!(
        !trigger_sources(&runner).contains(&copy),
        "the copy does not"
    );
    events.extend(finish_combat(&mut runner));
    assert_home_guard_result(&runner, guard, "the attacking original");
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. } if *object_id == copy
        )),
        "the copy is exiled at end of combat"
    );
}

// ── R16: a new object ───────────────────────────────────────────────────

/// CR 400.7: a blocker that is exiled and returned is a new object, which never
/// blocked.
#[test]
fn a_blocker_that_re_entered_never_blocked() {
    let mut s = scenario();
    let guard = home_guard(&mut s, P1);
    let attacker = bears(&mut s, P0);
    let cloudshift = free_spell(&mut s, P1, "Cloudshift", true, CLOUDSHIFT);
    let mut runner = s.build();
    attack(&mut runner, 1, &[attacker]);
    block(&mut runner, &[(guard, attacker)]);
    let blocked_as = incarnation(&runner, guard);
    pass_until(&mut runner, "P1's window", |s| {
        s.phase == Phase::DeclareBlockers
            && matches!(s.waiting_for, WaitingFor::Priority { player } if player == P1)
    });
    runner.cast(cloudshift).target_object(guard).resolve();

    to_end_of_combat(&mut runner);
    assert_eq!(zone(&runner, guard), Zone::Battlefield);
    assert!(carries_the_trigger(&runner, guard));
    assert_eq!(declared_blockers(&runner), vec![blocked_as]);
    assert_eq!(blocked_as.object_id, guard);
    assert!(blocked_as.incarnation < incarnation(&runner, guard).incarnation);
    assert!(runner.state().stack.is_empty(), "no trigger");
    finish_combat(&mut runner);
    assert_home_guard_untouched(&runner, guard, "the returned creature");
}

// ── R11 to R13: Daredevil Dragster ──────────────────────────────────────

/// CR 608.2c: the counter comes first, then "if it has two or more" is checked, so
/// the first attack only adds a counter and the second one cashes it in.
#[test]
fn dragster_sacrifices_itself_on_its_second_velocity_counter() {
    let mut s = scenario();
    let vehicle = dragster(&mut s, 0);
    let crewer = bears(&mut s, P0);
    let assault = free_spell(&mut s, P0, "Relentless Assault", false, RELENTLESS_ASSAULT);
    let mut runner = s.build();
    crew(&mut runner, vehicle, crewer);

    attack(&mut runner, 1, &[vehicle]);
    to_end_of_combat(&mut runner);
    assert_eq!(trigger_sources(&runner), vec![vehicle]);
    let before = hand(&runner, P0);
    finish_combat(&mut runner);
    assert_eq!(zone(&runner, vehicle), Zone::Battlefield);
    assert_eq!(counters(&runner, vehicle, velocity()), 1);
    assert_eq!(hand(&runner, P0), before, "no draw yet");

    cast_relentless_assault(&mut runner, assault);
    attack(&mut runner, 2, &[vehicle]);
    to_end_of_combat(&mut runner);
    assert_eq!(trigger_sources(&runner), vec![vehicle]);
    let before = hand(&runner, P0);
    finish_combat(&mut runner);
    assert_eq!(zone(&runner, vehicle), Zone::Graveyard, "sacrificed");
    assert_eq!(hand(&runner, P0), before + 2, "two cards");
}

/// Rulings: a Dragster that leaves with its ability on the stack gets no counter.
/// With one velocity counter it draws nothing; with two it draws two cards even
/// though it can't be sacrificed. CR 608.2h: the gate reads its last known
/// information.
#[test]
fn dragster_destroyed_in_response_counts_the_counters_it_had() {
    for (starting_counters, drawn) in [(1, 0), (2, 2)] {
        let mut s = scenario();
        let vehicle = dragster(&mut s, starting_counters);
        let crewer = bears(&mut s, P0);
        let shatter = free_spell(&mut s, P0, "Shatter", true, SHATTER);
        let mut runner = s.build();
        crew(&mut runner, vehicle, crewer);
        attack(&mut runner, 1, &[vehicle]);
        to_end_of_combat(&mut runner);
        assert_eq!(trigger_sources(&runner), vec![vehicle]);
        assert_eq!(
            counters(&runner, vehicle, velocity()),
            starting_counters,
            "the counters it leaves with"
        );
        respond(&mut runner, shatter, vehicle);
        assert_eq!(zone(&runner, vehicle), Zone::Graveyard);
        assert_eq!(
            trigger_sources(&runner),
            vec![vehicle],
            "still on the stack"
        );
        let before = hand(&runner, P0);
        finish_combat(&mut runner);
        assert_eq!(
            hand(&runner, P0),
            before + drawn,
            "{starting_counters} velocity counter(s)"
        );
        assert_eq!(
            counters(&runner, vehicle, velocity()),
            0,
            "no counter on the destroyed Dragster"
        );
    }
}

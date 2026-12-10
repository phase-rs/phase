//! CR 603.7b + CR 514.2 — a filter-based zone-change delayed trigger with a
//! stated "this turn" duration ends at the creating turn's cleanup (#11961,
//! phase 1).
//!
//! CR 603.7b: "A delayed triggered ability will trigger only once—the next time
//! its trigger event occurs—unless it has a stated duration, such as 'this
//! turn.'" CR 514.2: in the cleanup step "all 'until end of turn' and 'this
//! turn' effects end." So "When that creature dies this turn, …" fires on a
//! death in the creating turn and never on a later one.
//!
//! Virulent Wound ruling: "If the creature is not put into a graveyard on the
//! turn Virulent Wound resolves, its controller won't get a poison counter."
//!
//! The persistent guard keeps the other half of CR 603.7b: with no stated
//! duration the trigger waits for its event on any turn. Ugin, the Ineffable
//! ruling: "If the Spirit leaves the battlefield for any reason, you'll put the
//! exiled card into your hand, even if Ugin left the battlefield before that
//! happened."

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

// ---------------------------------------------------------------- Oracle text
// Verbatim Oracle text (MTGJSON). A paraphrase can take a different parser
// branch and go green while the real card stays broken.

const VIRULENT_WOUND: &str = "Put a -1/-1 counter on target creature. When that creature dies this turn, its controller gets a poison counter.";

const WAR_BARGE: &str = "{3}: Target creature gains islandwalk until end of turn. When this artifact leaves the battlefield this turn, destroy that creature. A creature destroyed this way can't be regenerated. (A creature with islandwalk can't be blocked as long as defending player controls an Island.)";

const SCINTILLATING_ENCORE: &str = "Target creature you control perpetually gets +2/+0. When that creature dies this turn, return it to the battlefield tapped under its owner's control.";

const UGIN_THE_INEFFABLE: &str = "Colorless spells you cast cost {2} less to cast.\n[+1]: Exile the top card of your library face down and look at it. Create a 2/2 colorless Spirit creature token. When that token leaves the battlefield, put the exiled card into your hand.\n[\u{2212}3]: Destroy target permanent that's one or more colors.";

const MURDER: &str = "Destroy target creature.";

const SHATTER: &str = "Destroy target artifact.";

// ---------------------------------------------------------------- Harness

fn new_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Both players draw on the turns this file passes through.
    for i in 0..40 {
        scenario.add_card_to_library_top(P0, &format!("Filler {i}"));
        scenario.add_card_to_library_top(P1, &format!("Filler {i}"));
    }
    scenario
}

fn colorless(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

/// Cast `spell` at `target` through the real cast pipeline and drain the stack,
/// returning the events emitted while the spell resolved.
fn cast_at(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) -> Vec<GameEvent> {
    let events = runner
        .cast(spell)
        .target_object(target)
        .resolve()
        .events()
        .to_vec();
    runner.advance_until_stack_empty();
    events
}

fn moved_to(events: &[GameEvent], object: ObjectId, zone: Zone) -> bool {
    events.iter().any(|e| {
        matches!(
            e,
            GameEvent::ZoneChanged { object_id, to, .. } if *object_id == object && *to == zone
        )
    })
}

/// Pass through the real turn driver — the opponent's whole turn included — to
/// the precombat main phase of P0's next turn. Every cleanup step in between
/// runs (CR 514).
fn pass_to_p0_next_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..400 {
        if runner.state().turn_number >= start + 2 && runner.state().phase == Phase::PreCombatMain {
            assert_eq!(runner.state().active_player, P0);
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            other => panic!("unexpected prompt while passing turns: {other:?}"),
        }
    }
    panic!(
        "never reached P0's next precombat main phase (turn {}, phase {:?})",
        runner.state().turn_number,
        runner.state().phase
    );
}

// ---------------------------------------------------------------- Virulent Wound (WhenDies)

fn virulent_wound_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let victim = scenario.add_creature(P1, "Centaur Courser", 3, 3).id();
    let wound = scenario
        .add_spell_to_hand_from_oracle(P0, "Virulent Wound", true, VIRULENT_WOUND)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    (scenario.build(), victim, wound, murder)
}

/// R1: a same-turn death gives the creature's controller a poison counter.
#[test]
fn virulent_wound_same_turn_death_gives_its_controller_a_poison_counter() {
    let (mut runner, victim, wound, murder) = virulent_wound_board();
    cast_at(&mut runner, wound, victim);

    let events = cast_at(&mut runner, murder, victim);
    assert!(
        moved_to(&events, victim, Zone::Graveyard),
        "reach-guard: Murder must kill the creature"
    );
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

/// R2: a death on a later turn gives nothing — the unfired "this turn" trigger
/// ended at the creating turn's cleanup.
#[test]
fn virulent_wound_later_turn_death_gives_nothing() {
    let (mut runner, victim, wound, murder) = virulent_wound_board();
    cast_at(&mut runner, wound, victim);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_to_p0_next_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, murder, victim);
    assert!(
        moved_to(&events, victim, Zone::Graveyard),
        "reach-guard: Murder must kill the creature on the later turn"
    );
    assert_eq!(runner.state().players[1].poison_counters, 0);
}

// ---------------------------------------------------------------- War Barge (WhenLeavesPlayFiltered)

fn war_barge_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let barge = scenario
        .add_artifact_from_oracle(P0, "War Barge", WAR_BARGE)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P0, "Shatter", true, SHATTER)
        .id();
    scenario.with_mana_pool(P0, colorless(3));
    let mut runner = scenario.build();
    runner.activate(barge, 0).target_object(bears).resolve();
    runner.advance_until_stack_empty();
    (runner, barge, bears, shatter)
}

/// R3: the Barge leaving the battlefield the same turn destroys the creature.
#[test]
fn war_barge_leaving_the_same_turn_destroys_that_creature() {
    let (mut runner, barge, bears, shatter) = war_barge_board();

    let events = cast_at(&mut runner, shatter, barge);
    assert!(
        moved_to(&events, barge, Zone::Graveyard),
        "reach-guard: Shatter must destroy the Barge"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

/// R4: the Barge leaving on a later turn destroys nothing. The condition watches
/// the source while the payload hits the target.
#[test]
fn war_barge_leaving_on_a_later_turn_destroys_nothing() {
    let (mut runner, barge, bears, shatter) = war_barge_board();
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_to_p0_next_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, shatter, barge);
    assert!(
        moved_to(&events, barge, Zone::Graveyard),
        "reach-guard: Shatter must destroy the Barge on the later turn"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
}

// ---------------------------------------------------------------- Scintillating Encore (WhenDies, returning payload)

fn scintillating_encore_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = new_scenario();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let encore = scenario
        .add_spell_to_hand_from_oracle(P0, "Scintillating Encore", true, SCINTILLATING_ENCORE)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    cast_at(&mut runner, encore, bears);
    assert_eq!(
        runner.state().objects[&bears].power,
        Some(4),
        "reach-guard: the perpetual +2/+0 must have resolved"
    );
    (runner, bears, murder)
}

/// R5: a same-turn death returns the creature tapped under its owner's control.
#[test]
fn scintillating_encore_same_turn_death_returns_it_tapped() {
    let (mut runner, bears, murder) = scintillating_encore_board();

    let events = cast_at(&mut runner, murder, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the creature"
    );
    let returned = &runner.state().objects[&bears];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert!(returned.tapped);
    assert_eq!(returned.controller, P0);
}

/// R6: a death on a later turn returns nothing.
#[test]
fn scintillating_encore_later_turn_death_returns_nothing() {
    let (mut runner, bears, murder) = scintillating_encore_board();
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "reach-guard: the delayed trigger must be installed"
    );

    pass_to_p0_next_turn(&mut runner);
    assert!(
        runner.state().delayed_triggers.is_empty(),
        "CR 514.2: the 'this turn' trigger must end at its turn's cleanup"
    );

    let events = cast_at(&mut runner, murder, bears);
    assert!(
        moved_to(&events, bears, Zone::Graveyard),
        "reach-guard: Murder must kill the creature on the later turn"
    );
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
}

// ---------------------------------------------------------------- Persistent guard (no stated duration)

/// R7: Ugin's "When that token leaves the battlefield" states no duration, so it
/// survives every cleanup and still fires on a later turn.
#[test]
fn ugin_token_watcher_without_stated_duration_fires_on_a_later_turn() {
    let mut scenario = new_scenario();
    let ugin = scenario
        .add_planeswalker_from_oracle(P0, "Ugin, the Ineffable", "Ugin", 4, UGIN_THE_INEFFABLE)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();

    runner.activate(ugin, 0).resolve();
    runner.advance_until_stack_empty();
    let state = runner.state();
    let exiled: Vec<ObjectId> = state
        .exile
        .iter()
        .copied()
        .filter(|id| state.objects[id].owner == P0)
        .collect();
    let [exiled] = exiled.as_slice() else {
        panic!("reach-guard: +1 must exile exactly one card, got {exiled:?}");
    };
    let exiled = *exiled;
    let spirit = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].is_token)
        .expect("reach-guard: +1 must create the Spirit token");
    assert_eq!(state.delayed_triggers.len(), 1);

    pass_to_p0_next_turn(&mut runner);
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7b: a trigger with no stated duration must survive cleanup"
    );

    let events = cast_at(&mut runner, murder, spirit);
    assert!(
        moved_to(&events, spirit, Zone::Graveyard),
        "reach-guard: Murder must kill the Spirit on the later turn"
    );
    assert!(runner.state().players[0].hand.contains(&exiled));
}

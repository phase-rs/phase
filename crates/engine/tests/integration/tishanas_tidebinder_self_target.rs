//! CR 115.5: "A spell or ability on the stack is an illegal target for itself."
//!
//! A triggered ability is put on the stack first and its targets are chosen
//! afterwards: CR 603.3 makes it the topmost stack object, and CR 603.3d runs
//! the rest of the process as for casting a spell (CR 601.2c–d). So while a
//! trigger's targets are chosen, its own stack entry exists, and it must never
//! be offered as a target for itself. Every other ability on the stack stays a
//! legal target, including another trigger from the same source (CR 603.2d),
//! other players' triggers placed in APNAP order (CR 603.3b + CR 101.4), and a
//! trigger whose source is in the command zone (CR 408.1 + CR 113.6b).
//!
//! Class: triggered abilities that target an ability on the stack and whose
//! filter admits their own (still target-less) entry — Tishana's Tidebinder,
//! Ertai Resurrected (mode 1), Sister of Silence, Subcommander T'Pol (mode 1),
//! Overcharged Amalgam and Mizzium Meddler. The tests drive the plain
//! (Tidebinder, Sister of Silence) and modal (Ertai Resurrected) construction
//! paths. Activated abilities and spells that target abilities are on the
//! stack while their targets are chosen too (CR 602.2a, CR 601.2a); CR 115.5
//! already excluded them before this change (a spell by its own object id; the
//! engine adds an activated ability to its stack only after its targets are
//! chosen), and they are pinned unchanged. So are copy-and-retarget
//! (CR 707.10c; CR 608.2n leaves the copying ability on the stack while it
//! resolves) and the resolution-time legality recheck (CR 608.2b).
//!
//! Tishana's Tidebinder's rider reads a permanent (CR 109.2); a card in the
//! command zone is not a permanent (CR 408.1), so countering a commander's
//! Eminence trigger installs nothing. Tishana's Tidebinder is not legendary, so
//! it is never a commander here (CR 903.3).
//!
//! Every Oracle text below is verbatim from Scryfall, self-references exactly
//! as printed. Supporting cards come from the committed integration fixture.

use engine::game::casting::activated_ability_definitions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const TIDEBINDER: &str = "Flash\nWhen this creature enters, counter up to one target activated or triggered ability. If an ability of an artifact, creature, or planeswalker is countered this way, that permanent loses all abilities for as long as this creature remains on the battlefield. (Mana abilities can't be targeted.)";

const SISTER_OF_SILENCE: &str = "Flash\nPsychic Abomination — When this creature enters, counter target instant spell, sorcery spell, activated ability, or triggered ability.";

const ERTAI_RESURRECTED: &str = "Flash\nWhen Ertai Resurrected enters, choose up to one —\n• Counter target spell, activated ability, or triggered ability. Its controller draws a card.\n• Destroy another target creature or planeswalker. Its controller draws a card.";

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(9_999), false, vec![]); count]
}

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_tidebinder(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(player, "Tishana's Tidebinder", 3, 2, TIDEBINDER)
        .id()
}

fn add_ertai(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Ertai Resurrected", 3, 2, ERTAI_RESURRECTED)
        .id()
}

fn add_sister(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Sister of Silence", 3, 3, SISTER_OF_SILENCE)
        .id()
}

fn add_bottle_gnomes(scenario: &mut GameScenario) -> ObjectId {
    let db = shared_card_db().expect("integration card fixture must load");
    scenario.add_real_card(P0, "Bottle Gnomes", Zone::Battlefield, db)
}

/// CR 602.2: activate `source`'s ability at `index` with no target and return
/// the new stack entry's id.
fn activate(runner: &mut GameRunner, source: ObjectId, index: usize) -> ObjectId {
    let before = runner.state().stack.len();
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation must be accepted");
    assert_eq!(
        runner.state().stack.len(),
        before + 1,
        "reach-guard: the activated ability is on the stack"
    );
    let entry = runner.state().stack.back().expect("activated ability");
    assert!(matches!(
        entry.kind,
        StackEntryKind::ActivatedAbility { .. }
    ));
    entry.id
}

/// Bottle Gnomes: "Sacrifice this creature: You gain 3 life."
fn activate_gnomes(runner: &mut GameRunner, gnomes: ObjectId) -> ObjectId {
    activate(runner, gnomes, 0)
}

/// CR 601.2: announce a spell with no targets declared up front.
fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast must be accepted");
}

fn pass(runner: &mut GameRunner) -> Vec<GameEvent> {
    runner
        .act(GameAction::PassPriority)
        .expect("passing priority must be accepted")
        .events
}

/// Pass priority until a prompt other than priority opens. Panics if the stack
/// empties first, so a test that expects a prompt can never skip it.
fn pass_until_prompt(runner: &mut GameRunner) {
    for _ in 0..40 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        assert!(
            !runner.state().stack.is_empty(),
            "the stack emptied before the expected prompt opened"
        );
        pass(runner);
    }
    panic!("no prompt opened");
}

/// Pass priority until the stack is empty, panicking at any prompt. Returns
/// whether a triggered ability from `trigger_source` was ever on the stack at a
/// priority window, and the events the passes produced.
fn pass_until_empty_without_prompt(
    runner: &mut GameRunner,
    trigger_source: ObjectId,
) -> (bool, Vec<GameEvent>) {
    let mut trigger_seen = false;
    let mut events = Vec::new();
    for _ in 0..40 {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "no prompt may open here, got {:?}",
            runner.state().waiting_for
        );
        trigger_seen |= runner.state().stack.iter().any(|entry| {
            matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                && entry.source_id == trigger_source
        });
        if runner.state().stack.is_empty() {
            return (trigger_seen, events);
        }
        events.extend(pass(runner));
    }
    panic!("the stack never emptied");
}

/// The open target prompt's offer for the current slot.
fn offer(runner: &GameRunner) -> Vec<TargetRef> {
    let (WaitingFor::TriggerTargetSelection { selection, .. }
    | WaitingFor::TargetSelection { selection, .. }) = &runner.state().waiting_for
    else {
        panic!(
            "expected a target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    selection.current_legal_targets.clone()
}

/// Asserts the trigger target prompt is open for `player`, that the entry under
/// construction is the topmost stack entry (CR 603.3 + CR 603.3d) and is a
/// triggered ability of `source`, and returns that entry's id.
fn open_trigger_prompt(runner: &GameRunner, player: PlayerId, source: ObjectId) -> ObjectId {
    let WaitingFor::TriggerTargetSelection {
        player: chooser, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected TriggerTargetSelection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, player, "the trigger's controller chooses");
    let pending = runner
        .state()
        .pending_trigger_entry
        .expect("a trigger is under construction");
    let top = runner
        .state()
        .stack
        .back()
        .expect("the trigger is on the stack");
    assert_eq!(
        top.id, pending,
        "CR 603.3 + CR 603.3d: the trigger whose targets are chosen is the topmost stack object"
    );
    assert!(matches!(top.kind, StackEntryKind::TriggeredAbility { .. }));
    assert_eq!(top.source_id, source, "the trigger under construction");
    pending
}

fn choose(runner: &mut GameRunner, target: Option<ObjectId>) {
    runner
        .act(GameAction::ChooseTarget {
            target: target.map(TargetRef::Object),
        })
        .expect("the target choice must be accepted");
}

fn objects(ids: &[ObjectId]) -> Vec<TargetRef> {
    ids.iter().copied().map(TargetRef::Object).collect()
}

fn assert_set_eq(actual: &[TargetRef], expected: &[ObjectId], what: &str) {
    let mut actual = actual.to_vec();
    let mut expected = objects(expected);
    actual.sort_by_key(|t| format!("{t:?}"));
    expected.sort_by_key(|t| format!("{t:?}"));
    assert_eq!(actual, expected, "{what}");
}

fn stack_ids(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().stack.iter().map(|entry| entry.id).collect()
}

/// The targets of the ability `entry_id` on the stack. Panics if the entry is
/// not on the stack, so an empty result always means "no targets".
fn targets_of(runner: &GameRunner, entry_id: ObjectId) -> Vec<TargetRef> {
    runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == entry_id)
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone())
        .unwrap_or_else(|| panic!("ability {entry_id:?} must be on the stack"))
}

/// Pass priority until the stack is empty, panicking at any prompt, and
/// return the events the passes produced.
fn resolve_stack(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..40 {
        if runner.state().stack.is_empty() {
            return events;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "no prompt may open here, got {:?}",
            runner.state().waiting_for
        );
        events.extend(pass(runner));
    }
    panic!("the stack never emptied");
}

/// The terminal outcome published for stack object `id`.
fn outcome_of(events: &[GameEvent], id: ObjectId) -> Option<StackResolutionOutcome> {
    events.iter().find_map(|event| match event {
        GameEvent::StackResolved { object_id, outcome } if *object_id == id => Some(*outcome),
        _ => None,
    })
}

/// The completion boundary: every pending object resolved, priority returned.
fn finish(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "priority must return, got {:?}",
        runner.state().waiting_for
    );
}

fn tidebinder_rider_installed(runner: &GameRunner, tidebinder: ObjectId) -> bool {
    runner
        .state()
        .transient_continuous_effects
        .iter()
        .any(|effect| effect.source_id == tidebinder)
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

fn draw_fodder(scenario: &mut GameScenario) {
    scenario.with_library_top(P0, &["Island", "Island", "Island"]);
}

/// Modal path: pass until Ertai's mode prompt opens for P0 and choose mode 0
/// (CR 603.3c + CR 700.2). Returns P0's hand size right before the choice.
fn choose_ertai_counter_mode(runner: &mut GameRunner, ertai: ObjectId) -> usize {
    pass_until_prompt(runner);
    let WaitingFor::AbilityModeChoice {
        player, source_id, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Ertai's AbilityModeChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "Ertai's controller chooses the mode");
    assert_eq!(*source_id, ertai);
    let hand = hand_size(runner, P0);
    runner
        .act(GameAction::SelectModes { indices: vec![0] })
        .expect("mode 0 must be accepted");
    hand
}

// --- V1: plain path, optional slot ---

/// V1 (revert-failing): with Bottle Gnomes' ability G on the stack, Tishana's
/// Tidebinder's trigger is offered exactly G (base: G and the trigger itself).
/// Accepting G counters it (CR 701.6a): P0 gains no life.
#[test]
fn tidebinder_trigger_is_offered_only_the_other_ability() {
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, tidebinder);
    pass_until_prompt(&mut runner);
    let pending = open_trigger_prompt(&runner, P0, tidebinder);
    let offered = offer(&runner);
    assert!(
        offered.contains(&TargetRef::Object(g)),
        "reach-guard: G is offered"
    );
    assert_eq!(
        offered,
        objects(&[g]),
        "CR 115.5: the trigger ({pending:?}) is not a legal target for itself"
    );

    choose(&mut runner, Some(g));
    finish(&mut runner);
    assert_eq!(
        runner.life(P0),
        life,
        "CR 701.6a: G was countered, so P0 gained no life"
    );
}

/// V1(b): declining the optional target leaves G alone; the trigger resolves
/// with no target and G resolves (+3 life).
#[test]
fn tidebinder_trigger_may_decline_and_the_ability_resolves() {
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, tidebinder);
    pass_until_prompt(&mut runner);
    let pending = open_trigger_prompt(&runner, P0, tidebinder);
    assert!(offer(&runner).contains(&TargetRef::Object(g)));

    choose(&mut runner, None);
    assert!(
        targets_of(&runner, pending).is_empty(),
        "CR 601.2c: \"up to one\" — the trigger went on the stack with no target"
    );
    let events = resolve_stack(&mut runner);
    assert_eq!(
        outcome_of(&events, pending),
        Some(StackResolutionOutcome::Resolved),
        "CR 608.2b: with zero targets chosen the trigger resolves (it is not removed)"
    );
    assert_eq!(
        outcome_of(&events, g),
        Some(StackResolutionOutcome::Resolved),
        "G resolved"
    );
    finish(&mut runner);
    assert_eq!(runner.life(P0), life + 3, "G resolved: P0 gained 3 life");
}

/// V1(d): Tidebinder alone. Its trigger's slot has no legal target before the
/// push, so no prompt opens; the trigger still goes on the stack ("up to one",
/// CR 601.2c) and resolves doing nothing.
#[test]
fn tidebinder_alone_opens_no_prompt() {
    let mut scenario = main_phase();
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let mut runner = scenario.build();

    cast(&mut runner, tidebinder);
    let (trigger_seen, _) = pass_until_empty_without_prompt(&mut runner, tidebinder);
    assert!(
        trigger_seen,
        "reach-guard: the trigger was put on the stack with no target"
    );
    assert!(runner.state().battlefield.contains(&tidebinder));
    finish(&mut runner);
}

// --- V2: plain path, required slot ---

/// V2 (revert-failing): Sister of Silence's required slot with two activated
/// abilities on the stack offers exactly those two (base: three, itself
/// included). Countering G1 lets G2 resolve once.
#[test]
fn sister_of_silence_trigger_is_offered_the_two_other_abilities() {
    let mut scenario = main_phase();
    let gnomes_1 = add_bottle_gnomes(&mut scenario);
    let gnomes_2 = add_bottle_gnomes(&mut scenario);
    let sister = add_sister(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g1 = activate_gnomes(&mut runner, gnomes_1);
    let g2 = activate_gnomes(&mut runner, gnomes_2);
    cast(&mut runner, sister);
    pass_until_prompt(&mut runner);
    let pending = open_trigger_prompt(&runner, P0, sister);
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        unreachable!();
    };
    assert!(
        !target_slots[selection.current_slot].optional,
        "Sister of Silence's slot is required"
    );
    let offered = offer(&runner);
    assert!(
        offered.contains(&TargetRef::Object(g1)) && offered.contains(&TargetRef::Object(g2)),
        "reach-guard: both abilities are offered: {offered:?}"
    );
    assert_set_eq(
        &offered,
        &[g1, g2],
        &format!("CR 115.5: the trigger ({pending:?}) is not a legal target for itself"),
    );

    choose(&mut runner, Some(g1));
    finish(&mut runner);
    assert_eq!(runner.life(P0), life + 3, "G1 countered, G2 resolved once");
}

/// V2(b), parity reference for V10: with one other ability the required slot
/// is filled before the push (no prompt). Green at base and after the fix.
#[test]
fn sister_of_silence_single_candidate_is_assigned_without_a_prompt() {
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let sister = add_sister(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, sister);
    let (trigger_seen, _) = pass_until_empty_without_prompt(&mut runner, sister);
    assert!(
        trigger_seen,
        "reach-guard: Sister's trigger went on the stack"
    );
    assert_eq!(
        runner.life(P0),
        life,
        "G was countered by the auto-assigned trigger"
    );
    finish(&mut runner);
}

/// V2(c): Sister of Silence with nothing else on the stack has no legal target
/// and is removed from the stack (CR 603.3d). It never targets itself.
#[test]
fn sister_of_silence_alone_is_removed_for_lack_of_a_target() {
    let mut scenario = main_phase();
    let sister = add_sister(&mut scenario);
    let mut runner = scenario.build();
    assert!(
        runner.state().objects[&sister]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| entry
                .definition
                .execute
                .as_deref()
                .is_some_and(|ability| matches!(*ability.effect, Effect::Counter { .. }))),
        "reach-guard: Sister of Silence's enters trigger parsed to a counter"
    );

    cast(&mut runner, sister);
    let (trigger_seen, events) = pass_until_empty_without_prompt(&mut runner, sister);
    assert!(
        !trigger_seen,
        "CR 603.3d: with no legal target the trigger is removed from the stack"
    );
    // The trigger did fire: right after Sister of Silence resolves, the only
    // trigger in this game (hers) gets its CR 603.3d terminal report, removal
    // for lack of a legal target. A trigger that never fired publishes nothing.
    let entered = events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::StackResolved {
                    object_id,
                    outcome: StackResolutionOutcome::Resolved,
                } if *object_id == sister
            )
        })
        .unwrap_or_else(|| panic!("reach-guard: Sister of Silence resolved: {events:?}"));
    let removed: Vec<_> = events[entered..]
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id != sister => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        removed,
        vec![StackResolutionOutcome::NoLegalTarget],
        "CR 603.3d: her trigger fired and was removed for lack of a legal target: {events:?}"
    );
    assert!(
        runner.state().battlefield.contains(&sister),
        "reach-guard: Sister of Silence resolved and entered"
    );
    finish(&mut runner);
}

// --- V3: same-source sibling (Panharmonicon) ---

/// V3 (revert-failing): Panharmonicon doubles Tidebinder's trigger (CR 603.2d).
/// Each instance excludes only itself: the first placed is offered G; the
/// second is offered G and the first (CR 115.5).
#[test]
fn doubled_tidebinder_triggers_each_exclude_only_themselves() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    scenario.add_real_card(P0, "Panharmonicon", Zone::Battlefield, db);
    let gnomes = add_bottle_gnomes(&mut scenario);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, tidebinder);
    pass_until_prompt(&mut runner);
    // CR 603.3b: both instances are P0's and identical, so either order offers
    // the same choices; the engine orders the group itself (measured at base)
    // and the first prompt after Tidebinder resolves is the first instance's
    // target prompt. `open_trigger_prompt` asserts that unconditionally.
    let t1 = open_trigger_prompt(&runner, P0, tidebinder);
    assert_eq!(
        offer(&runner),
        objects(&[g]),
        "CR 115.5: the first instance ({t1:?}) is not offered itself"
    );
    choose(&mut runner, Some(g));

    pass_until_prompt(&mut runner);
    let t2 = open_trigger_prompt(&runner, P0, tidebinder);
    assert_ne!(t1, t2, "two distinct instances");
    assert_eq!(
        stack_ids(&runner),
        vec![g, t1, t2],
        "the first instance stays on the stack below the second"
    );
    assert_set_eq(
        &offer(&runner),
        &[g, t1],
        "the sibling from the same source stays a legal target; only the second instance is excluded",
    );

    choose(&mut runner, None);
    finish(&mut runner);
    assert_eq!(runner.life(P0), life, "the first instance countered G");
}

// --- V4: four-player Commander, APNAP, command-zone source ---

/// V4 (revert-failing): P1 (active) casts a Vampire with Edgar Markov in the
/// command zone; Eminence triggers (E). P0 flashes Tidebinder; it enters
/// together with P2's Soul Warden trigger (SW2), placed in APNAP order from P1
/// (CR 603.3b + CR 101.4). P0's trigger is offered E and SW2, never itself.
/// Countering E installs no rider: Edgar is a card in the command zone, not a
/// permanent (CR 109.2 + CR 408.1).
#[test]
fn commander_multiplayer_triggers_stay_legal_and_own_trigger_is_excluded() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let edgar = scenario.add_real_card(P1, "Edgar Markov", Zone::Hand, db);
    scenario.with_commander(edgar);
    let vampire = scenario
        .add_creature_to_hand(P1, "Vampire Recruit", 1, 1)
        .with_subtypes(vec!["Vampire"])
        .id();
    scenario.add_real_card(P2, "Soul Warden", Zone::Battlefield, db);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    let p2_life = runner.life(P2);

    cast(&mut runner, vampire);
    let e = runner.state().stack.back().expect("Eminence trigger").id;
    assert_eq!(stack_ids(&runner).len(), 2, "the Vampire spell and E");
    let e_entry = runner.state().stack.back().unwrap();
    assert!(matches!(
        e_entry.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert_eq!(e_entry.source_id, edgar);
    assert_eq!(e_entry.controller, P1);
    assert_eq!(runner.state().objects[&edgar].zone, Zone::Command);

    for holder in [P1, P2, P3] {
        assert_eq!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: holder }
        );
        pass(&mut runner);
    }
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    cast(&mut runner, tidebinder);

    pass_until_prompt(&mut runner);
    let pending = open_trigger_prompt(&runner, P0, tidebinder);
    let ids = stack_ids(&runner);
    assert_eq!(ids.len(), 4, "the Vampire spell, E, SW2 and P0's trigger");
    let sw2 = ids[2];
    let sw2_entry = &runner.state().stack[2];
    assert_eq!(
        sw2_entry.controller, P2,
        "APNAP: P2's trigger was placed before P0's"
    );
    assert_eq!(ids, vec![vampire, e, sw2, pending]);
    let offered = offer(&runner);
    assert!(
        offered.contains(&TargetRef::Object(e)) && offered.contains(&TargetRef::Object(sw2)),
        "reach-guard: other players' triggers are offered: {offered:?}"
    );
    assert_set_eq(
        &offered,
        &[e, sw2],
        &format!("CR 115.5: P0's trigger ({pending:?}) is not a legal target for itself"),
    );

    choose(&mut runner, Some(e));
    finish(&mut runner);
    assert!(
        !tidebinder_rider_installed(&runner, tidebinder),
        "CR 109.2 + CR 408.1: no permanent was countered this way, so no rider"
    );
    assert_eq!(
        runner.state().objects[&edgar].zone,
        Zone::Command,
        "Edgar stays in the command zone"
    );
    let p1_tokens = runner
        .state()
        .battlefield
        .iter()
        .filter_map(|id| runner.state().objects.get(id))
        .filter(|obj| obj.is_token && obj.controller == P1)
        .count();
    assert_eq!(p1_tokens, 0, "E was countered: no Vampire token");
    assert!(runner.state().battlefield.contains(&vampire));
    assert_eq!(
        runner.life(P2),
        p2_life + 2,
        "Soul Warden: Tidebinder and the Vampire entered"
    );
}

// --- V5 / V10: modal path (Ertai Resurrected) ---

/// V5 (revert-failing): Ertai's mode 0 with two activated abilities on the
/// stack offers exactly those two (base: the trigger itself too).
#[test]
fn ertai_modal_trigger_is_offered_the_two_other_abilities() {
    let mut scenario = main_phase();
    let gnomes_1 = add_bottle_gnomes(&mut scenario);
    let gnomes_2 = add_bottle_gnomes(&mut scenario);
    let ertai = add_ertai(&mut scenario);
    draw_fodder(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g1 = activate_gnomes(&mut runner, gnomes_1);
    let g2 = activate_gnomes(&mut runner, gnomes_2);
    cast(&mut runner, ertai);
    let hand = choose_ertai_counter_mode(&mut runner, ertai);
    let pending = open_trigger_prompt(&runner, P0, ertai);
    let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        mode_labels,
        ..
    } = &runner.state().waiting_for
    else {
        unreachable!();
    };
    assert!(
        mode_labels.iter().any(Option::is_some),
        "reach-guard: the modal path built the prompt"
    );
    assert!(!target_slots[selection.current_slot].optional);
    let offered = offer(&runner);
    assert!(
        offered.contains(&TargetRef::Object(g1)) && offered.contains(&TargetRef::Object(g2)),
        "reach-guard: both abilities are offered: {offered:?}"
    );
    assert_set_eq(
        &offered,
        &[g1, g2],
        &format!("CR 115.5: the modal trigger ({pending:?}) is not a legal target for itself"),
    );

    choose(&mut runner, Some(g1));
    finish(&mut runner);
    assert_eq!(runner.life(P0), life + 3, "G1 countered, G2 resolved once");
    assert_eq!(
        hand_size(&runner, P0),
        hand + 1,
        "G1's controller (P0) drew a card"
    );
}

/// V5(a): Ertai's "spell" leg reaches the stack-spell candidates. With Opt and
/// G on the stack the offer is exactly {Opt, G}.
#[test]
fn ertai_modal_trigger_offers_spell_and_ability_but_not_itself() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    let opt = scenario.add_real_card(P0, "Opt", Zone::Hand, db);
    let gnomes = add_bottle_gnomes(&mut scenario);
    let ertai = add_ertai(&mut scenario);
    draw_fodder(&mut scenario);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));
    let mut runner = scenario.build();
    let life = runner.life(P0);

    cast(&mut runner, opt);
    assert_eq!(
        stack_ids(&runner),
        vec![opt],
        "reach-guard: Opt is on the stack"
    );
    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, ertai);
    let hand = choose_ertai_counter_mode(&mut runner, ertai);
    let pending = open_trigger_prompt(&runner, P0, ertai);
    let offered = offer(&runner);
    assert!(
        offered.contains(&TargetRef::Object(opt)) && offered.contains(&TargetRef::Object(g)),
        "reach-guard: the spell and the ability are offered: {offered:?}"
    );
    assert_set_eq(
        &offered,
        &[opt, g],
        &format!("CR 115.5: the modal trigger ({pending:?}) is not a legal target for itself"),
    );

    choose(&mut runner, Some(opt));
    finish(&mut runner);
    assert_eq!(
        runner.state().objects[&opt].zone,
        Zone::Graveyard,
        "CR 701.6a: Opt was countered"
    );
    assert_eq!(
        hand_size(&runner, P0),
        hand + 1,
        "Opt's controller (P0) drew Ertai's card; Opt itself drew nothing"
    );
    assert_eq!(runner.life(P0), life + 3, "G resolved");
}

/// V10 (revert-failing): Ertai's mode 0 with one other ability on the stack.
/// Excluding the trigger itself leaves G as the only legal choice, so the
/// required target is assigned without a prompt — as the plain path already
/// does (V2(b)). Base opened a prompt offering G and the trigger.
#[test]
fn ertai_modal_trigger_with_one_other_ability_assigns_it_without_a_prompt() {
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let ertai = add_ertai(&mut scenario);
    draw_fodder(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, ertai);
    let hand = choose_ertai_counter_mode(&mut runner, ertai);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "CR 603.3d + CR 115.5: G is the only legal target, so no prompt opens; got {:?}",
        runner.state().waiting_for
    );
    let top = runner.state().stack.back().expect("Ertai's trigger");
    assert_eq!(top.source_id, ertai);
    assert_eq!(targets_of(&runner, top.id), objects(&[g]));

    finish(&mut runner);
    assert_eq!(runner.life(P0), life, "G was countered");
    assert_eq!(
        hand_size(&runner, P0),
        hand + 1,
        "G's controller (P0) drew a card"
    );
}

/// V5(c) (revert-failing): Ertai alone, with an empty stack and an opposing
/// creature on the battlefield. The counter mode's only candidate would be the
/// trigger itself (CR 115.5), so that mode can't be chosen (CR 603.3c); the
/// destroy mode stays available and resolves.
#[test]
fn ertai_alone_offers_only_the_destroy_mode() {
    let mut scenario = main_phase();
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let ertai = add_ertai(&mut scenario);
    scenario.with_library_top(P1, &["Island"]);
    let mut runner = scenario.build();
    let p1_hand = hand_size(&runner, P1);

    cast(&mut runner, ertai);
    pass_until_prompt(&mut runner);
    let WaitingFor::AbilityModeChoice {
        player,
        source_id,
        mode_abilities,
        unavailable_modes,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Ertai's AbilityModeChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0, "Ertai's controller chooses the mode");
    assert_eq!(*source_id, ertai);
    assert_eq!(
        mode_abilities.len(),
        2,
        "reach-guard: both modes are listed"
    );
    assert_eq!(
        unavailable_modes,
        &vec![engine::types::game_state::UnavailableMode::no_legal_target(
            0
        )],
        "CR 115.5 + CR 603.3c: the counter mode's only candidate is the trigger itself"
    );

    runner
        .act(GameAction::SelectModes { indices: vec![1] })
        .expect("the destroy mode must be accepted");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { .. }
    ) {
        open_trigger_prompt(&runner, P0, ertai);
        assert_set_eq(&offer(&runner), &[bear], "the only other creature");
        choose(&mut runner, Some(bear));
    }
    finish(&mut runner);
    assert_eq!(
        runner.state().objects[&bear].zone,
        Zone::Graveyard,
        "the destroy mode resolved"
    );
    assert_eq!(
        hand_size(&runner, P1),
        p1_hand + 1,
        "the destroyed creature's controller (P1) drew a card"
    );
}

// --- V6 / V7: activated abilities and spells are unchanged ---

/// V6 (preservation): Azorius Guildmage's "{2}{U}: Counter target activated
/// ability." is created on the stack as it is activated (CR 602.2a) and is an
/// illegal target for itself (CR 115.5); the engine adds it to its stack only
/// after the target is chosen, so it is offered the two Bottle Gnomes abilities.
#[test]
fn azorius_guildmage_activation_offers_the_other_abilities() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    let gnomes_1 = add_bottle_gnomes(&mut scenario);
    let gnomes_2 = add_bottle_gnomes(&mut scenario);
    let guildmage = scenario.add_real_card(P0, "Azorius Guildmage", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 3));
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g1 = activate_gnomes(&mut runner, gnomes_1);
    let g2 = activate_gnomes(&mut runner, gnomes_2);
    let counter_index = activated_ability_definitions(runner.state(), guildmage)
        .into_iter()
        .find(|(_, ability)| matches!(ability.effect.as_ref(), Effect::Counter { .. }))
        .expect("Azorius Guildmage's counter ability")
        .0;
    runner
        .act(GameAction::ActivateAbility {
            source_id: guildmage,
            ability_index: counter_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Guildmage activation must be accepted");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "expected the Guildmage's target prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_set_eq(&offer(&runner), &[g1, g2], "the Gnomes abilities only");

    choose(&mut runner, Some(g1));
    finish(&mut runner);
    assert_eq!(runner.life(P0), life + 3, "G1 countered, G2 resolved");
}

/// V7 (preservation): Stifle is a spell (CR 601.2a); it is offered Soul
/// Warden's trigger and the Bottle Gnomes ability, never itself.
#[test]
fn stifle_offers_the_abilities_on_the_stack() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    let soul_warden = scenario.add_real_card(P0, "Soul Warden", Zone::Battlefield, db);
    let gnomes = add_bottle_gnomes(&mut scenario);
    let entering_gnomes = scenario.add_real_card(P0, "Bottle Gnomes", Zone::Hand, db);
    let stifle = scenario.add_real_card(P0, "Stifle", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 4));
    let mut runner = scenario.build();
    let life = runner.life(P0);

    cast(&mut runner, entering_gnomes);
    for _ in 0..10 {
        if runner
            .state()
            .stack
            .back()
            .is_some_and(|entry| entry.source_id == soul_warden)
        {
            break;
        }
        pass(&mut runner);
    }
    let sw = runner.state().stack.back().expect("Soul Warden's trigger");
    assert_eq!(
        sw.source_id, soul_warden,
        "reach-guard: Soul Warden triggered"
    );
    let sw = sw.id;
    let g = activate_gnomes(&mut runner, gnomes);

    cast(&mut runner, stifle);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "expected Stifle's target prompt, got {:?}",
        runner.state().waiting_for
    );
    let offered = offer(&runner);
    assert!(!offered.contains(&TargetRef::Object(stifle)));
    assert_set_eq(&offered, &[sw, g], "the trigger and the activated ability");

    choose(&mut runner, Some(sw));
    finish(&mut runner);
    assert_eq!(
        runner.life(P0),
        life + 3,
        "Soul Warden's trigger was countered; G resolved"
    );
}

// --- V8 / V9: copy-retarget and the resolution recheck are unchanged ---

/// V8 (preservation): Strionic Resonator copies Tidebinder's trigger T; while
/// the copy C's new targets are chosen (CR 707.10c), C is not offered itself
/// and G and T are.
#[test]
fn strionic_resonator_copy_is_not_offered_itself() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let resonator = scenario.add_real_card(P0, "Strionic Resonator", Zone::Battlefield, db);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    scenario.with_mana_pool(P0, mana(ManaType::Colorless, 2));
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, tidebinder);
    pass_until_prompt(&mut runner);
    let t = open_trigger_prompt(&runner, P0, tidebinder);
    choose(&mut runner, Some(g));
    assert_eq!(targets_of(&runner, t), objects(&[g]));

    runner
        .act(GameAction::ActivateAbility {
            source_id: resonator,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Resonator activation must be accepted");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        choose(&mut runner, Some(t));
    }
    let r = runner.state().stack.back().expect("Resonator's ability").id;
    assert_eq!(targets_of(&runner, r), objects(&[t]), "R targets T");

    pass_until_prompt(&mut runner);
    let WaitingFor::CopyRetarget {
        player,
        copy_id,
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the copy's retarget prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(
        runner.state().pending_trigger_entry.is_none(),
        "no trigger is under construction while a copy is retargeted"
    );
    let copy = *copy_id;
    let slot = &target_slots[*current_slot];
    let mut offered = slot.legal_alternatives.clone();
    offered.extend(slot.current.clone());
    // Membership only. CR 608.2n leaves R on the stack while it resolves, so R
    // is also a legal choice by the rules; the engine does not offer it today
    // (a pre-existing gap outside this change), so R is not asserted either way.
    assert!(
        !offered.contains(&TargetRef::Object(copy)),
        "CR 115.5: the copy is not a legal target for itself"
    );
    assert!(offered.contains(&TargetRef::Object(g)), "G stays legal");
    assert!(offered.contains(&TargetRef::Object(t)), "T stays legal");

    runner
        .act(GameAction::KeepAllCopyTargets)
        .expect("keeping the copy's target must be accepted");
    finish(&mut runner);
    assert_eq!(runner.life(P0), life, "G was countered");
}

/// V9 (preservation pin): T targets G; Stifle counters G first, so when T
/// would resolve its only target is illegal and T doesn't resolve (CR 608.2b):
/// its terminal outcome is `AllTargetsIllegal`, not `Resolved`. The
/// legal-target direction of the recheck is pinned by V1 (T counters G).
#[test]
fn tidebinder_trigger_with_an_illegal_target_does_not_resolve() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = main_phase();
    let gnomes = add_bottle_gnomes(&mut scenario);
    let tidebinder = add_tidebinder(&mut scenario, P0);
    let stifle = scenario.add_real_card(P0, "Stifle", Zone::Hand, db);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));
    let mut runner = scenario.build();
    let life = runner.life(P0);

    let g = activate_gnomes(&mut runner, gnomes);
    cast(&mut runner, tidebinder);
    pass_until_prompt(&mut runner);
    let t = open_trigger_prompt(&runner, P0, tidebinder);
    choose(&mut runner, Some(g));
    assert_eq!(
        targets_of(&runner, t),
        objects(&[g]),
        "reach-guard: T is on the stack targeting G"
    );

    cast(&mut runner, stifle);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, .. }
    ));
    choose(&mut runner, Some(g));
    let events = resolve_stack(&mut runner);
    assert_eq!(
        runner.state().objects[&stifle].zone,
        Zone::Graveyard,
        "reach-guard: Stifle resolved"
    );
    assert_eq!(
        outcome_of(&events, g),
        Some(StackResolutionOutcome::Countered),
        "reach-guard: Stifle countered G"
    );
    assert_eq!(
        outcome_of(&events, t),
        Some(StackResolutionOutcome::AllTargetsIllegal),
        "CR 608.2b: T's only target is gone, so T doesn't resolve"
    );
    finish(&mut runner);
    assert_eq!(runner.life(P0), life, "G was countered by Stifle");
}

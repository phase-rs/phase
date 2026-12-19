//! Ogre Geargrabber — "Whenever this creature attacks, gain control of target
//! Equipment an opponent controls until end of turn. Attach it to this
//! creature. When you lose control of that Equipment, unattach it."
//!
//! The last sentence is a delayed triggered ability (CR 603.7a) created as the
//! attack trigger resolves. Ogre is single-target, so "that Equipment" names
//! the one object the trigger targeted (CR 608.2c); the sentence states no
//! duration, so it waits for the next time P0 loses control of that Equipment,
//! on any turn (CR 603.7b; Ogre's ruling: it "triggers the next time you lose
//! control of the Equipment for any reason … The Equipment will become
//! unattached from whatever creature it happens to be attached to at that
//! time."). Its control-changing effect ends in the cleanup step (CR 514.2),
//! the delayed trigger is put on the stack there and players get priority
//! (CR 514.3a). Without the unattach, Bonesplitter would stay on Ogre after
//! control returns (CR 301.5d: an Equipment's controller and the equipped
//! creature's controller need not be the same).
//!
//! The watch is bound to the Equipment's occurrence when it was created
//! (CR 400.7 + CR 603.7c): an Equipment that left the battlefield and came back
//! is a new object, so the old watch never fires for it.
//!
//! Every row is driven through public actions only (`GameAction` via
//! `GameRunner::act`) after the scenario is built, by one strict driver that
//! panics on any prompt it was not scripted for. Verbatim MTGJSON Oracle text:
//!
//!   * `ogre_geargrabber_unattaches_the_stolen_equipment_when_control_returns`
//!     — PRIMARY REVERT DISCRIMINATOR (before: no delayed trigger, Bonesplitter
//!     stays on Ogre after cleanup).
//!   * `ogre_geargrabber_watch_outlives_the_turn_and_fires_when_a_later_steal_takes_the_equipment`
//!     — CR 603.7b: the watch is `Persistent`. P0's own kicked Thieving Skydiver
//!     holds control through the first cleanup (no trigger), and P1's Skydiver
//!     takes Bonesplitter on P1's turn: the watch fires then.
//!   * `ogre_geargrabber_watch_never_fires_for_the_equipment_returned_as_a_new_object`
//!     — CR 400.7: Shatter destroys the stolen Bonesplitter, Auriok Survivors
//!     returns it, Ogre steals it again: exactly one unattach trigger at that
//!     cleanup, and the first watch stays installed, inert.
//!   * `stolen_uniform_still_unattaches_at_cleanup_under_the_occurrence_gate`
//!     — non-regression for the occurrence-stamped `ThisTurn` slot watch.

use std::collections::VecDeque;

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    DelayedTriggerCondition, DelayedTriggerLifetime, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, StackEntryKind, TargetSelectionProgress, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::{ControlChangeSide, TriggerMode};
use engine::types::zones::Zone;

/// Ogre Geargrabber `{4}{R}{R}` Creature — Ogre Warrior 4/4 — verbatim MTGJSON
/// Oracle text.
const OGRE_GEARGRABBER: &str = "Whenever this creature attacks, gain control of target Equipment an opponent controls until end of turn. Attach it to this creature. When you lose control of that Equipment, unattach it.";

/// Bonesplitter `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";

/// Short Sword `{1}` Artifact — Equipment — verbatim MTGJSON Oracle text.
const SHORT_SWORD: &str = "Equipped creature gets +1/+1.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";

/// Thieving Skydiver `{1}{U}` Creature — Merfolk Rogue 2/1, keywords
/// `["Flying","Kicker"]` — verbatim MTGJSON Oracle text.
const THIEVING_SKYDIVER: &str = "Kicker {X}. X can't be 0. (You may pay an additional {X} as you cast this spell.)\nFlying\nWhen this creature enters, if it was kicked, gain control of target artifact with mana value X or less. If that artifact is an Equipment, attach it to this creature.";

/// Shatter `{1}{R}` Instant — verbatim MTGJSON Oracle text.
const SHATTER: &str = "Destroy target artifact.";

/// Auriok Survivors `{5}{W}` Creature — Human Soldier 4/6 — verbatim MTGJSON
/// Oracle text.
const AURIOK_SURVIVORS: &str = "When this creature enters, you may return target Equipment card from your graveyard to the battlefield. If you do, you may attach it to this creature.";

/// Stolen Uniform `{U}` Instant — verbatim MTGJSON Oracle text.
const STOLEN_UNIFORM: &str = "Choose target creature you control and target Equipment. Gain control of that Equipment until end of turn. Attach it to the chosen creature. When you lose control of that Equipment this turn, if it's attached to a creature you control, unattach it.";

/// Library cards per player, so every row survives its draw steps (CR 704.5b).
const LIBRARY: [&str; 4] = ["Island", "Island", "Island", "Island"];

/// When a scripted cast is made: the first priority window of `caster`, with an
/// empty stack, on `turn` in `phase`.
#[derive(Clone, Copy)]
struct CastWindow {
    turn: u32,
    phase: Phase,
}

/// One scripted spell cast.
struct PlannedCast {
    caster: PlayerId,
    spell: ObjectId,
    window: CastWindow,
}

/// What the driver answers and what it observed.
struct Script {
    /// P0 attacks P1 with this creature whenever P0 declares attackers.
    attacker: Option<ObjectId>,
    /// Target preference: every target prompt is answered with the first of
    /// these that is legal for the slot being chosen.
    prefer: Vec<ObjectId>,
    /// Spell casts, consumed in order.
    casts: VecDeque<PlannedCast>,
    /// Answers to "you may" prompts, consumed in order.
    optional: VecDeque<bool>,
    /// The source whose triggered abilities the cleanup record counts.
    watched_source: ObjectId,
    /// Per cleanup-step priority window: (turn, triggered abilities of
    /// `watched_source` on the stack).
    cleanup_windows: Vec<(u32, usize)>,
    /// Every control change observed: (turn, phase, object, old, new).
    control_changes: Vec<(u32, Phase, ObjectId, PlayerId, PlayerId)>,
}

impl Script {
    fn new(watched_source: ObjectId) -> Self {
        Script {
            attacker: None,
            prefer: Vec::new(),
            casts: VecDeque::new(),
            optional: VecDeque::new(),
            watched_source,
            cleanup_windows: Vec::new(),
            control_changes: Vec::new(),
        }
    }

    fn cast(&mut self, caster: PlayerId, spell: ObjectId, turn: u32, phase: Phase) {
        self.casts.push_back(PlannedCast {
            caster,
            spell,
            window: CastWindow { turn, phase },
        });
    }

    /// The most triggered abilities of `watched_source` seen on the stack in
    /// one cleanup-step priority window of `turn` (0 when none was seen).
    fn cleanup_triggers(&self, turn: u32) -> usize {
        self.cleanup_windows
            .iter()
            .filter(|(t, _)| *t == turn)
            .map(|(_, count)| *count)
            .max()
            .unwrap_or(0)
    }
}

fn pick_target(script: &Script, selection: &TargetSelectionProgress) -> TargetRef {
    script
        .prefer
        .iter()
        .map(|id| TargetRef::Object(*id))
        .find(|target| selection.current_legal_targets.contains(target))
        .unwrap_or_else(|| {
            panic!(
                "no scripted target is legal; legal = {:?}",
                selection.current_legal_targets
            )
        })
}

/// Drive the game with public actions until `stop` holds. Panics on any
/// prompt the script does not cover.
fn drive(runner: &mut GameRunner, script: &mut Script, stop: impl Fn(&GameState) -> bool) {
    for _ in 0..600 {
        let state = runner.state();
        if stop(state) {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { player } => {
                if state.phase == Phase::Cleanup {
                    let count = state
                        .stack
                        .iter()
                        .filter(|entry| {
                            entry.source_id == script.watched_source
                                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
                        })
                        .count();
                    script.cleanup_windows.push((state.turn_number, count));
                }
                let due = script.casts.front().is_some_and(|cast| {
                    cast.caster == *player
                        && state.stack.is_empty()
                        && state.turn_number == cast.window.turn
                        && state.phase == cast.window.phase
                });
                if due {
                    let cast = script.casts.pop_front().expect("due cast");
                    GameAction::CastSpell {
                        object_id: cast.spell,
                        card_id: state.objects[&cast.spell].card_id,
                        targets: vec![],
                        payment_mode: CastPaymentMode::Auto,
                    }
                } else {
                    GameAction::PassPriority
                }
            }
            WaitingFor::DeclareAttackers { player, .. } => {
                let attacks = match script.attacker {
                    Some(attacker)
                        if *player == P0 && state.objects[&attacker].zone == Zone::Battlefield =>
                    {
                        vec![(attacker, AttackTarget::Player(P1))]
                    }
                    Some(_) | None => vec![],
                };
                GameAction::DeclareAttackers {
                    attacks,
                    bands: vec![],
                }
            }
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::TriggerTargetSelection { selection, .. }
            | WaitingFor::TargetSelection { selection, .. } => GameAction::ChooseTarget {
                target: Some(pick_target(script, selection)),
            },
            WaitingFor::OptionalCostChoice { .. } => GameAction::DecideOptionalCost { index: 0 },
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 1 },
            WaitingFor::OptionalEffectChoice { .. } => GameAction::DecideOptionalEffect {
                accept: script
                    .optional
                    .pop_front()
                    .expect("an unscripted \"you may\" prompt"),
            },
            other => panic!(
                "unexpected prompt on turn {} in {:?}: {other:?}",
                state.turn_number, state.phase
            ),
        };
        let (turn, phase) = (state.turn_number, state.phase);
        let label = format!("{action:?}");
        let result = runner
            .act(action)
            .unwrap_or_else(|err| panic!("{label} refused on turn {turn} in {phase:?}: {err:?}"));
        for event in &result.events {
            if let GameEvent::ControllerChanged {
                object_id,
                old_controller,
                new_controller,
                ..
            } = event
            {
                script.control_changes.push((
                    turn,
                    phase,
                    *object_id,
                    *old_controller,
                    *new_controller,
                ));
            }
        }
    }
    panic!(
        "the stop condition was not reached; turn {} {:?} waiting_for = {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().waiting_for
    );
}

fn add_library(scenario: &mut GameScenario) {
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_library_top(P1, &LIBRARY);
}

fn add_ogre(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Ogre Geargrabber", 4, 4, OGRE_GEARGRABBER)
        .with_subtypes(vec!["Ogre", "Warrior"])
        .id()
}

fn add_equipment(
    scenario: &mut GameScenario,
    owner: PlayerId,
    name: &str,
    oracle: &str,
) -> ObjectId {
    scenario
        .add_artifact_from_oracle(owner, name, oracle)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![],
        })
        .id()
}

fn add_skydiver_to_hand(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(owner, "Thieving Skydiver", 2, 1)
        .from_oracle_text_with_keywords(&["flying", "kicker"], THIEVING_SKYDIVER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Blue],
        })
        .id()
}

/// The installed delayed lose-control watches whose bound subject is `object`.
fn watches_on(
    state: &GameState,
    object: ObjectId,
) -> Vec<(DelayedTriggerLifetime, Option<ObjectIncarnationRef>)> {
    state
        .delayed_triggers
        .iter()
        .filter_map(|delayed| {
            let DelayedTriggerCondition::WhenNextEvent {
                trigger, lifetime, ..
            } = &delayed.condition
            else {
                return None;
            };
            (trigger.mode
                == (TriggerMode::ChangesController {
                    side: ControlChangeSide::Loses,
                })
                && trigger.valid_card == Some(TargetFilter::SpecificObject { id: object }))
            .then_some((*lifetime, delayed.ability.context.delayed_watch_incarnation))
        })
        .collect()
}

fn current_incarnation(state: &GameState, object: ObjectId) -> ObjectIncarnationRef {
    ObjectIncarnationRef::of(object, state.objects[&object].incarnation)
}

fn settled(state: &GameState) -> bool {
    state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// PRIMARY REVERT DISCRIMINATOR. CR 603.7a + CR 603.7b + CR 514.2 + CR 514.3a +
/// CR 701.3d: Ogre steals Bonesplitter and attaches it to itself; at cleanup
/// control returns to P1, the delayed trigger fires in a cleanup priority
/// window, and Bonesplitter comes off Ogre. Short Sword makes the target a
/// real choice and is never touched.
#[test]
fn ogre_geargrabber_unattaches_the_stolen_equipment_when_control_returns() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ogre = add_ogre(&mut scenario);
    let bonesplitter = add_equipment(&mut scenario, P1, "Bonesplitter", BONESPLITTER);
    let short_sword = add_equipment(&mut scenario, P1, "Short Sword", SHORT_SWORD);
    add_library(&mut scenario);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    let mut script = Script::new(ogre);
    script.attacker = Some(ogre);
    script.prefer = vec![bonesplitter];
    drive(&mut runner, &mut script, |state| {
        settled(state) && state.objects[&bonesplitter].controller == P0
    });

    // Reach: the steal and the attach resolved.
    let state = runner.state();
    assert_eq!(state.phase, Phase::DeclareAttackers);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(ogre))
    );
    assert_eq!(state.objects[&ogre].power(Reader::Outside), Some(6));
    // The watch is bound to Bonesplitter itself, at its current occurrence.
    assert_eq!(
        state.delayed_triggers.len(),
        1,
        "the lose-control watch is installed: {:?}",
        state.delayed_triggers
    );
    assert_eq!(
        watches_on(state, bonesplitter),
        vec![(
            DelayedTriggerLifetime::Persistent,
            Some(current_incarnation(state, bonesplitter))
        )],
        "the watch names Bonesplitter (not Short Sword or Any), Persistent, \
         stamped with its occurrence: {:?}",
        state.delayed_triggers
    );
    // Hostile: the untargeted Short Sword is untouched.
    assert_eq!(state.objects[&short_sword].controller, P1);
    assert_eq!(state.objects[&short_sword].attached_to, None);

    drive(&mut runner, &mut script, |state| {
        state.turn_number == turn + 1 && state.phase == Phase::Upkeep
    });

    assert_eq!(
        script.cleanup_triggers(turn),
        1,
        "CR 514.3a: the unattach trigger is put on the stack in the cleanup step \
         and players get priority"
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P1);
    assert_eq!(
        state.objects[&bonesplitter].attached_to, None,
        "losing control of Bonesplitter unattaches it"
    );
    assert!(state.objects[&ogre].attachments.is_empty());
    assert_eq!(state.objects[&ogre].power(Reader::Outside), Some(4));
    assert!(
        state.delayed_triggers.is_empty(),
        "CR 603.7b: the one-shot watch is consumed"
    );
    assert_eq!(state.objects[&short_sword].controller, P1);
}

/// CR 603.7b + CR 613.7b: Ogre's watch has no stated duration. P0's own kicked
/// Thieving Skydiver takes Bonesplitter after combat (a later control effect),
/// so when Ogre's effect ends at cleanup P0 keeps control: no trigger, and the
/// watch stays. On P1's turn, P1's kicked Skydiver takes Bonesplitter: P0
/// loses control, the watch fires, and Bonesplitter comes off P1's Skydiver,
/// "whatever creature it happens to be attached to at that time" (ruling).
#[test]
fn ogre_geargrabber_watch_outlives_the_turn_and_fires_when_a_later_steal_takes_the_equipment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ogre = add_ogre(&mut scenario);
    let bonesplitter = add_equipment(&mut scenario, P1, "Bonesplitter", BONESPLITTER);
    let p0_skydiver = add_skydiver_to_hand(&mut scenario, P0);
    let p1_skydiver = add_skydiver_to_hand(&mut scenario, P1);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    add_library(&mut scenario);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    let mut script = Script::new(ogre);
    script.attacker = Some(ogre);
    script.prefer = vec![bonesplitter];
    script.cast(P0, p0_skydiver, turn, Phase::PostCombatMain);
    script.cast(P1, p1_skydiver, turn + 1, Phase::PreCombatMain);

    // Turn 1: Ogre steals Bonesplitter.
    drive(&mut runner, &mut script, |state| {
        settled(state) && state.objects[&bonesplitter].controller == P0
    });
    assert_eq!(
        watches_on(runner.state(), bonesplitter).len(),
        1,
        "reach: Ogre's watch is installed"
    );

    // P0's Skydiver takes it next, after combat.
    drive(&mut runner, &mut script, |state| {
        settled(state)
            && state.phase == Phase::PostCombatMain
            && state.objects[&p0_skydiver].zone == Zone::Battlefield
    });
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(p0_skydiver)),
        "reach: P0's Skydiver attached Bonesplitter to itself"
    );

    // Through turn 1's cleanup: P0 keeps control under the Skydiver effect.
    drive(&mut runner, &mut script, |state| {
        state.turn_number == turn + 1 && state.phase == Phase::Upkeep
    });
    assert_eq!(
        script.cleanup_triggers(turn),
        0,
        "P0 never lost control at turn 1's cleanup: no Ogre trigger"
    );
    assert!(
        !script
            .control_changes
            .iter()
            .any(|(t, _, object, old, _)| *t == turn && *object == bonesplitter && *old == P0),
        "no control change away from P0 on turn 1: {:?}",
        script.control_changes
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P0);
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(p0_skydiver))
    );
    assert_eq!(
        watches_on(state, bonesplitter)
            .iter()
            .map(|(lifetime, _)| *lifetime)
            .collect::<Vec<_>>(),
        vec![DelayedTriggerLifetime::Persistent],
        "CR 603.7b: the watch outlives the turn"
    );

    // Turn 2 (P1): P1's Skydiver takes Bonesplitter; Ogre's watch fires.
    drive(&mut runner, &mut script, |state| {
        settled(state)
            && state.turn_number == turn + 1
            && state.phase == Phase::PreCombatMain
            && state.objects[&p1_skydiver].zone == Zone::Battlefield
    });
    let state = runner.state();
    assert!(script.casts.is_empty(), "both Skydivers were cast");
    assert_eq!(state.objects[&bonesplitter].controller, P1);
    assert_eq!(
        state.objects[&bonesplitter].attached_to, None,
        "Ogre's watch unattached Bonesplitter from P1's Skydiver"
    );
    assert!(state.objects[&p1_skydiver].attachments.is_empty());
    assert!(
        watches_on(state, bonesplitter).is_empty(),
        "the one-shot watch is consumed"
    );
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P1 });
}

/// CR 400.7 + CR 603.7c: a watch bound to one occurrence never fires for a
/// later object with the same id. Shatter destroys the stolen Bonesplitter on
/// turn 1; Auriok Survivors returns it on turn 2 (a new object); Ogre steals it
/// again on turn 3. At turn 3's cleanup exactly one unattach trigger is on the
/// stack (the second watch's), and the first watch stays installed, inert.
#[test]
fn ogre_geargrabber_watch_never_fires_for_the_equipment_returned_as_a_new_object() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ogre = add_ogre(&mut scenario);
    let bonesplitter = add_equipment(&mut scenario, P1, "Bonesplitter", BONESPLITTER);
    scenario.add_basic_land(P1, ManaColor::Red);
    for _ in 0..5 {
        scenario.add_basic_land(P1, ManaColor::White);
    }
    let shatter = scenario
        .add_spell_to_hand_from_oracle(P1, "Shatter", true, SHATTER)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Red],
        })
        .id();
    let survivors = scenario
        .add_creature_to_hand(P1, "Auriok Survivors", 4, 6)
        .from_oracle_text(AURIOK_SURVIVORS)
        .with_mana_cost(ManaCost::Cost {
            generic: 5,
            shards: vec![ManaCostShard::White],
        })
        .id();
    add_library(&mut scenario);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    let mut script = Script::new(ogre);
    script.attacker = Some(ogre);
    script.prefer = vec![bonesplitter];
    script.cast(P1, shatter, turn, Phase::DeclareAttackers);
    script.cast(P1, survivors, turn + 1, Phase::PreCombatMain);
    // Survivors: return Bonesplitter, decline the attach.
    script.optional = VecDeque::from([true, false]);

    // Turn 1: Ogre steals Bonesplitter (occurrence i1).
    drive(&mut runner, &mut script, |state| {
        settled(state) && state.objects[&bonesplitter].controller == P0
    });
    let i1 = current_incarnation(runner.state(), bonesplitter);
    assert_eq!(
        watches_on(runner.state(), bonesplitter),
        vec![(DelayedTriggerLifetime::Persistent, Some(i1))],
        "reach: W1 is stamped with i1"
    );

    // P1 Shatters it; the turn ends with no Ogre trigger (the object is gone).
    drive(&mut runner, &mut script, |state| {
        state.turn_number == turn + 1 && state.phase == Phase::Upkeep
    });
    assert_eq!(
        runner.state().objects[&bonesplitter].zone,
        Zone::Graveyard,
        "reach: Shatter destroyed Bonesplitter"
    );
    assert_eq!(script.cleanup_triggers(turn), 0);
    assert_eq!(
        watches_on(runner.state(), bonesplitter).len(),
        1,
        "W1 stays"
    );

    // Turn 2 (P1): Survivors returns Bonesplitter as a new object (i2).
    drive(&mut runner, &mut script, |state| {
        settled(state)
            && state.turn_number == turn + 1
            && state.phase == Phase::PreCombatMain
            && state.objects[&survivors].zone == Zone::Battlefield
    });
    let state = runner.state();
    assert!(script.casts.is_empty() && script.optional.is_empty());
    assert_eq!(state.objects[&bonesplitter].zone, Zone::Battlefield);
    assert_eq!(state.objects[&bonesplitter].controller, P1);
    assert_eq!(state.objects[&bonesplitter].attached_to, None);
    let i2 = current_incarnation(state, bonesplitter);
    assert_ne!(
        i2, i1,
        "CR 400.7: the returned Bonesplitter is a new object"
    );

    // Turn 3 (P0): Ogre steals it again (W2, stamped i2).
    drive(&mut runner, &mut script, |state| {
        settled(state)
            && state.turn_number == turn + 2
            && state.objects[&bonesplitter].controller == P0
    });
    let state = runner.state();
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(ogre))
    );
    let mut watches = watches_on(state, bonesplitter);
    watches.sort_by_key(|(_, stamp)| stamp.map(|pin| pin.incarnation));
    assert_eq!(
        watches,
        vec![
            (DelayedTriggerLifetime::Persistent, Some(i1)),
            (DelayedTriggerLifetime::Persistent, Some(i2)),
        ],
        "W1 (i1) and W2 (i2) are both installed"
    );

    drive(&mut runner, &mut script, |state| {
        state.turn_number == turn + 3 && state.phase == Phase::Upkeep
    });
    assert_eq!(
        script.cleanup_triggers(turn + 2),
        1,
        "only the watch bound to the current occurrence fires at turn 3's cleanup"
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P1);
    assert_eq!(state.objects[&bonesplitter].attached_to, None);
    assert!(state.objects[&ogre].attachments.is_empty());
    assert_eq!(
        watches_on(state, bonesplitter),
        vec![(DelayedTriggerLifetime::Persistent, Some(i1))],
        "W1 stays installed, bound to the old occurrence (inert)"
    );
    assert_eq!(state.delayed_triggers.len(), 1);
}

/// Non-regression: Stolen Uniform's `ThisTurn` slot watch is now stamped with
/// the Equipment's occurrence and still unattaches it at cleanup (CR 514.2 +
/// CR 514.3a + CR 701.3d).
#[test]
fn stolen_uniform_still_unattaches_at_cleanup_under_the_occurrence_gate() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    scenario.add_basic_land(P0, ManaColor::Blue);
    let uniform = scenario
        .add_spell_to_hand_from_oracle(P0, "Stolen Uniform", true, STOLEN_UNIFORM)
        .with_mana_cost(ManaCost::Cost {
            generic: 0,
            shards: vec![ManaCostShard::Blue],
        })
        .id();
    let bonesplitter = add_equipment(&mut scenario, P1, "Bonesplitter", BONESPLITTER);
    add_library(&mut scenario);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    let mut script = Script::new(uniform);
    // Slot 0 (creature you control) takes the Bears; slot 1 (Equipment) Bonesplitter.
    script.prefer = vec![bonesplitter, bears];
    script.cast(P0, uniform, turn, Phase::PreCombatMain);
    drive(&mut runner, &mut script, |state| {
        settled(state) && state.objects[&bonesplitter].controller == P0
    });
    let state = runner.state();
    assert_eq!(
        state.objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(bears))
    );
    assert_eq!(
        watches_on(state, bonesplitter),
        vec![(
            DelayedTriggerLifetime::ThisTurn,
            Some(current_incarnation(state, bonesplitter))
        )],
        "the slot watch is bound to Bonesplitter's occurrence"
    );

    drive(&mut runner, &mut script, |state| {
        state.turn_number == turn + 1 && state.phase == Phase::Upkeep
    });
    assert_eq!(
        script.cleanup_triggers(turn),
        1,
        "the Stolen Uniform trigger is on the stack in the cleanup step"
    );
    let state = runner.state();
    assert_eq!(state.objects[&bonesplitter].controller, P1);
    assert_eq!(state.objects[&bonesplitter].attached_to, None);
    assert!(state.delayed_triggers.is_empty());
}

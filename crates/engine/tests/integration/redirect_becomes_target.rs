//! CR 115.7 + CR 603.2e + CR 702.21a: a permanent becomes the target of a spell
//! or ability when an effect changes a target of it to that permanent.
//!
//! Card text is the printed card's, under its name. The unnamed creatures
//! ("Vanilla", "Warded") are fillers.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ShardChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, WardCost};
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const MURDER: &str = "Destroy target creature.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const DEFLECTION: &str = "Change the target of target spell with a single target.";
const REDIRECT: &str = "You may choose new targets for target spell.";
const WILD_RICOCHET: &str =
    "You may choose new targets for target instant or sorcery spell. Then copy that spell. \
     You may choose new targets for the copy.";
const SEEDS_OF_STRENGTH: &str = "Target creature gets +1/+1 until end of turn.\n\
     Target creature gets +1/+1 until end of turn.\n\
     Target creature gets +1/+1 until end of turn.";
const FLICKER: &str =
    "Exile target nontoken permanent, then return it to the battlefield under its owner's control.";
const BOLT_BEND: &str =
    "This spell costs {3} less to cast if you control a creature with power 4 or greater.\n\
     Change the target of target spell or ability with a single target.";
const PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const SPELLSKITE: &str = "{U/P}: Change a target of target spell or ability to this creature.";
const ABOMINATION: &str = "Whenever The Howling Abomination becomes the target of a spell, \
     it gets +2/+2 until end of turn and deals 2 damage to each opponent.";

#[derive(Default)]
struct Trace {
    events: Vec<GameEvent>,
    retarget_prompts: usize,
}

impl Trace {
    fn times_targeted(&self, object: ObjectId, source: ObjectId) -> usize {
        self.events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::BecomesTarget { target: TargetRef::Object(id), source_id, .. }
                        if *id == object && *source_id == source
                )
            })
            .count()
    }
}

/// Passes priority and declines every ward payment until the stack is empty.
/// A retarget prompt is answered with `new_target` in every position, or keeps
/// the targets when it is `None`.
fn drive(runner: &mut GameRunner, new_target: Option<ObjectId>) -> Trace {
    let mut trace = Trace::default();
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice {
                current_targets, ..
            } => {
                trace.retarget_prompts += 1;
                GameAction::RetargetSpell {
                    new_targets: vec![new_target.map(TargetRef::Object); current_targets.len()],
                }
            }
            WaitingFor::PhyrexianPayment { .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayLife],
            },
            WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: false },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => return trace,
            other => panic!("unexpected prompt: {other:?}"),
        };
        trace
            .events
            .extend(runner.act(action).expect("drive").events);
    }
    panic!("the stack did not empty");
}

/// Puts `source`'s first activated ability on the stack targeting `target`.
fn activate_on(runner: &mut GameRunner, source: ObjectId, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .expect("choose the target");
    }
}

fn warded(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P1, "Warded", 2, 2)
        .with_keyword(Keyword::Ward(WardCost::Mana(ManaCost::generic(2))))
        .id()
}

fn spell(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id()
}

#[test]
fn a_spell_redirected_to_a_warded_creature_triggers_ward() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let warded = warded(&mut scenario);
    let murder = spell(&mut scenario, "Murder", MURDER);
    let deflection = spell(&mut scenario, "Deflection", DEFLECTION);
    let mut runner = scenario.build();
    runner.cast(murder).target_object(vanilla).commit();
    runner.cast(deflection).target_object(murder).commit();

    let trace = drive(&mut runner, Some(warded));

    assert_eq!(trace.retarget_prompts, 1);
    let state = runner.state();
    assert_eq!(state.objects[&warded].zone, Zone::Battlefield);
    assert_eq!(state.objects[&vanilla].zone, Zone::Battlefield);
    assert_eq!(state.objects[&murder].zone, Zone::Graveyard);
}

/// Casts Giant Growth, then Redirect on it, and returns how much damage The
/// Howling Abomination dealt to P0, who casts both. It deals 2 each time a
/// spell targets it.
fn redirected_growth(starts_on_abomination: bool, moves_to: Option<bool>) -> i32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let abomination = scenario
        .add_creature(P1, "The Howling Abomination", 3, 3)
        .from_oracle_text(ABOMINATION)
        .id();
    let growth = spell(&mut scenario, "Giant Growth", GIANT_GROWTH);
    let redirect = spell(&mut scenario, "Redirect", REDIRECT);
    let mut runner = scenario.build();
    let life = runner.life(P0);
    let first = if starts_on_abomination {
        abomination
    } else {
        vanilla
    };
    let chosen = moves_to.map(
        |to_abomination| {
            if to_abomination {
                abomination
            } else {
                vanilla
            }
        },
    );
    runner.cast(growth).target_object(first).commit();
    runner.cast(redirect).target_object(growth).commit();
    let trace = drive(&mut runner, chosen);
    assert_eq!(trace.retarget_prompts, 1);
    life - runner.life(P0)
}

#[test]
fn a_new_target_becomes_a_target() {
    assert_eq!(redirected_growth(false, Some(true)), 2);
}

#[test]
fn a_kept_target_does_not_become_a_target_again() {
    // Kept by declining, then by choosing the same creature.
    assert_eq!(redirected_growth(true, None), 2);
    assert_eq!(redirected_growth(true, Some(true)), 2);
}

#[test]
fn a_forced_change_targets_the_new_creature_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let spellskite = scenario
        .add_creature(P1, "Spellskite", 0, 4)
        .from_oracle_text(SPELLSKITE)
        .id();
    let growth = spell(&mut scenario, "Giant Growth", GIANT_GROWTH);
    let mut runner = scenario.build();
    runner.cast(growth).target_object(vanilla).commit();
    runner.act(GameAction::PassPriority).expect("P0 passes");
    activate_on(&mut runner, spellskite, growth);

    let trace = drive(&mut runner, None);

    assert_eq!(trace.times_targeted(spellskite, growth), 1);
}

/// Ward counters the ability whose target was changed to the warded creature.
#[test]
fn an_ability_redirected_to_a_warded_creature_triggers_ward() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let warded = warded(&mut scenario);
    let pyromancer = scenario
        .add_creature(P0, "Prodigal Pyromancer", 1, 1)
        .from_oracle_text(PYROMANCER)
        .id();
    let bend = spell(&mut scenario, "Bolt Bend", BOLT_BEND);
    let mut runner = scenario.build();
    activate_on(&mut runner, pyromancer, vanilla);
    let ping = runner.state().stack.back().expect("the ping").id;
    runner.cast(bend).target_object(ping).commit();

    let trace = drive(&mut runner, Some(warded));

    assert_eq!(trace.retarget_prompts, 1);
    assert_eq!(trace.times_targeted(warded, pyromancer), 1);
    assert_eq!(
        runner.state().objects[&warded].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(
        runner.state().objects[&vanilla].damage_marked(Reader::Outside),
        0
    );
}

/// Ward asks about the controller of the spell, not of the change: P1 moving
/// P0's Murder onto P1's own warded creature triggers it, and P0 moving P1's
/// Murder there does not.
#[test]
fn ward_judges_the_spells_controller_not_who_changed_the_target() {
    for (caster, redirector, ward_triggers) in [(P0, P1, true), (P1, P0, false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let vanilla = scenario.add_vanilla(P1, 2, 2);
        let warded = warded(&mut scenario);
        let murder = scenario
            .add_spell_to_hand_from_oracle(caster, "Murder", true, MURDER)
            .id();
        let deflection = scenario
            .add_spell_to_hand_from_oracle(redirector, "Deflection", true, DEFLECTION)
            .id();
        let mut runner = scenario.build();
        if caster == P1 {
            runner.act(GameAction::PassPriority).expect("P0 passes");
        }
        runner.cast(murder).target_object(vanilla).commit();
        runner.act(GameAction::PassPriority).expect("caster passes");
        runner.cast(deflection).target_object(murder).commit();

        let trace = drive(&mut runner, Some(warded));

        assert_eq!(trace.retarget_prompts, 1);
        let expected = if ward_triggers {
            Zone::Battlefield
        } else {
            Zone::Graveyard
        };
        assert_eq!(runner.state().objects[&warded].zone, expected);
        assert_eq!(runner.state().objects[&vanilla].zone, Zone::Battlefield);
    }
}

/// Wild Ricochet changes the target and then stops to ask about the copy's
/// targets. Ward on the new target still triggers.
#[test]
fn ward_triggers_when_a_later_prompt_follows_the_change() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let warded = warded(&mut scenario);
    let murder = spell(&mut scenario, "Murder", MURDER);
    let ricochet = spell(&mut scenario, "Wild Ricochet", WILD_RICOCHET);
    let mut runner = scenario.build();
    runner.cast(murder).target_object(vanilla).commit();
    runner.cast(ricochet).target_object(murder).commit();

    let mut copy_prompts = 0;
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice { .. } => GameAction::RetargetSpell {
                new_targets: vec![Some(TargetRef::Object(warded))],
            },
            // The copy is sent back to the vanilla creature.
            WaitingFor::CopyRetarget { .. } => {
                copy_prompts += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(vanilla)),
                }
            }
            WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: false },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("drive");
    }

    assert_eq!(copy_prompts, 1);
    assert_eq!(runner.state().objects[&warded].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&vanilla].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&murder].zone, Zone::Graveyard);
}

#[test]
fn a_creature_named_by_every_position_becomes_a_target_once() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let abomination = scenario
        .add_creature(P1, "The Howling Abomination", 3, 3)
        .from_oracle_text(ABOMINATION)
        .id();
    let seeds = spell(&mut scenario, "Seeds of Strength", SEEDS_OF_STRENGTH);
    let redirect = spell(&mut scenario, "Redirect", REDIRECT);
    let mut runner = scenario.build();
    let life = runner.life(P0);
    runner
        .cast(seeds)
        .target_objects(&[vanilla, vanilla, vanilla])
        .commit();
    runner.cast(redirect).target_object(seeds).commit();

    let trace = drive(&mut runner, Some(abomination));

    assert_eq!(trace.retarget_prompts, 1);
    assert_eq!(trace.times_targeted(abomination, seeds), 1);
    assert_eq!(life - runner.life(P0), 2);
}

/// A target that left and came back is a new object (CR 400.7): keeping the
/// old target does not target it, and choosing it again does.
#[test]
fn a_returned_creature_becomes_a_target_only_when_chosen_again() {
    for (choose_again, damage) in [(false, 4), (true, 6)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_vanilla(P1, 2, 2);
        let abomination = scenario
            .add_creature(P1, "The Howling Abomination", 3, 3)
            .from_oracle_text(ABOMINATION)
            .id();
        let growth = spell(&mut scenario, "Giant Growth", GIANT_GROWTH);
        let flicker = spell(&mut scenario, "Flicker", FLICKER);
        let redirect = spell(&mut scenario, "Redirect", REDIRECT);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        runner.cast(growth).target_object(abomination).commit();
        runner.cast(flicker).target_object(abomination).commit();
        // Flicker's targeting trigger, then Flicker.
        runner.resolve_top();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&flicker].zone, Zone::Graveyard);
        runner.cast(redirect).target_object(growth).commit();

        let trace = drive(&mut runner, choose_again.then_some(abomination));

        assert_eq!(trace.retarget_prompts, 1);
        assert_eq!(life - runner.life(P0), damage);
    }
}

/// The changed ability's source is gone, and the new target is a player.
#[test]
fn a_departed_sources_ability_can_be_given_a_new_target() {
    for to_player in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let vanilla = scenario.add_vanilla(P1, 2, 2);
        let warded = warded(&mut scenario);
        let pyromancer = scenario
            .add_creature(P0, "Prodigal Pyromancer", 1, 1)
            .from_oracle_text(PYROMANCER)
            .id();
        let murder = spell(&mut scenario, "Murder", MURDER);
        let bend = spell(&mut scenario, "Bolt Bend", BOLT_BEND);
        let mut runner = scenario.build();
        activate_on(&mut runner, pyromancer, vanilla);
        let ping = runner.state().stack.back().expect("the ping").id;
        runner.cast(murder).target_object(pyromancer).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&pyromancer].zone, Zone::Graveyard);
        runner.cast(bend).target_object(ping).commit();
        let life = runner.life(P1);

        let new_target = if to_player {
            TargetRef::Player(P1)
        } else {
            TargetRef::Object(warded)
        };
        let mut events = Vec::new();
        for _ in 0..40 {
            let action = match runner.state().waiting_for.clone() {
                WaitingFor::RetargetChoice { .. } => GameAction::RetargetSpell {
                    new_targets: vec![Some(new_target.clone())],
                },
                WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: false },
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    GameAction::PassPriority
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected prompt: {other:?}"),
            };
            events.extend(runner.act(action).expect("drive").events);
        }

        let targeted = events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    GameEvent::BecomesTarget { target, source_id, .. }
                        if *target == new_target && *source_id == pyromancer
                )
            })
            .count();
        assert_eq!(targeted, 1);
        assert_eq!(
            runner.state().objects[&warded].damage_marked(Reader::Outside),
            0
        );
        assert_eq!(life - runner.life(P1), i32::from(to_player));
    }
}

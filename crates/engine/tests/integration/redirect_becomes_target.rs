//! CR 115.7 + CR 603.2e + CR 702.21a: a permanent becomes the target of a spell
//! or ability when an effect changes a target of it to that permanent.
//!
//! Card text is the printed card's, under its name, and each spell is cast when
//! its printed type allows. The creatures added with `add_vanilla` are fillers.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, ShardChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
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
const FLICKER_OF_FATE: &str = "Exile target creature or enchantment, then return it to the \
     battlefield under its owner's control.";
const TOLARIAN_TERROR: &str = "This spell costs {1} less to cast for each instant and sorcery \
     card in your graveyard.\nWard {2}";
const CHIMERA: &str = "Whenever an opponent casts a spell, you may exchange control of this \
     creature and that spell. If you do, you may choose new targets for the spell.";
const MEMORY_PLUNDER: &str = "You may cast target instant or sorcery card from an opponent's \
     graveyard without paying its mana cost.";
const SANCTUARY: &str = "Whenever a creature you control becomes the target of a spell or \
     ability an opponent controls, you may draw a card.";
const BOLT_BEND: &str =
    "This spell costs {3} less to cast if you control a creature with power 4 or greater.\n\
     Change the target of target spell or ability with a single target.";
const PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const SPELLSKITE: &str = "{U/P}: Change a target of target spell or ability to this creature.";
const ABOMINATION: &str = "Haste\n\
     The Howling Abomination has trample as long as you've cast three or more spells this turn.\n\
     Whenever The Howling Abomination becomes the target of a spell, \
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

fn tolarian_terror(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature(controller, "Tolarian Terror", 5, 5)
        .from_oracle_text_with_keywords(&["Ward"], TOLARIAN_TERROR)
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
    let warded = tolarian_terror(&mut scenario, P1);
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
        .add_creature(P1, "The Howling Abomination", 5, 5)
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
    let warded = tolarian_terror(&mut scenario, P1);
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
        let warded = tolarian_terror(&mut scenario, P1);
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
/// targets. Ward on the new target still triggers, and counters the original.
#[test]
fn ward_triggers_when_a_later_prompt_follows_the_change() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let vanilla = scenario.add_vanilla(P1, 2, 2);
    let copys_victim = scenario.add_vanilla(P1, 2, 2);
    let terror = tolarian_terror(&mut scenario, P1);
    let murder = spell(&mut scenario, "Murder", MURDER);
    let ricochet = spell(&mut scenario, "Wild Ricochet", WILD_RICOCHET);
    let mut runner = scenario.build();
    runner.cast(murder).target_object(vanilla).commit();
    runner.cast(ricochet).target_object(murder).commit();

    let (mut retarget_prompts, mut copy_prompts) = (0, 0);
    let mut events = Vec::new();
    for _ in 0..80 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::RetargetChoice { .. } => {
                retarget_prompts += 1;
                GameAction::RetargetSpell {
                    new_targets: vec![Some(TargetRef::Object(terror))],
                }
            }
            // The copy is sent to a creature only it names.
            WaitingFor::CopyRetarget { .. } => {
                copy_prompts += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(copys_victim)),
                }
            }
            WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: false },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        events.extend(runner.act(action).expect("drive").events);
    }

    assert_eq!((retarget_prompts, copy_prompts), (1, 1));
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::SpellCountered { object_id, countered_by, .. }
                if *object_id == murder && *countered_by == terror
        )),
        "ward counters the original"
    );
    assert_eq!(runner.state().objects[&terror].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&vanilla].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&copys_victim].zone, Zone::Graveyard);
}

// CR 115.3 + CR 603.2e: a spell can name the same object in separate
// target clauses, but a target that remains in the set does not become a
// target again when other positions change.
#[test]
fn retargeting_every_position_triggers_once_only_for_a_new_target() {
    for already_targeted in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let abomination = scenario
            .add_creature(P1, "The Howling Abomination", 5, 5)
            .from_oracle_text(ABOMINATION)
            .id();
        let seeds = spell(&mut scenario, "Seeds of Strength", SEEDS_OF_STRENGTH);
        let redirect = spell(&mut scenario, "Redirect", REDIRECT);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        let first = if already_targeted { abomination } else { bears };
        runner
            .cast(seeds)
            .target_objects(&[first, bears, bears])
            .commit();
        runner.cast(redirect).target_object(seeds).commit();

        let trace = drive(&mut runner, Some(abomination));

        assert_eq!(trace.retarget_prompts, 1);
        assert_eq!(
            trace.times_targeted(abomination, seeds),
            usize::from(!already_targeted)
        );
        assert_eq!(life - runner.life(P0), 2);
        assert_eq!(
            runner.state().objects[&abomination].power(Reader::Outside),
            Some(10)
        );
    }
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
            .add_creature(P1, "The Howling Abomination", 5, 5)
            .from_oracle_text(ABOMINATION)
            .id();
        let growth = spell(&mut scenario, "Giant Growth", GIANT_GROWTH);
        let flicker = spell(&mut scenario, "Flicker of Fate", FLICKER_OF_FATE);
        let redirect = spell(&mut scenario, "Redirect", REDIRECT);
        let mut runner = scenario.build();
        let life = runner.life(P0);
        runner.cast(growth).target_object(abomination).commit();
        runner.cast(flicker).target_object(abomination).commit();
        // The Abomination's trigger for Flicker of Fate, then Flicker of Fate.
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
        let warded = tolarian_terror(&mut scenario, P1);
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

/// Perplexing Chimera gives P1 control of P0's Murder, and P1 moves it to a
/// Tolarian Terror. Ward and "a spell or ability an opponent controls" ask who
/// controlled Murder as it targeted the Terror, not who cast it.
#[test]
fn ward_judges_an_exchanged_spell_by_its_new_controller() {
    for (terrors_controller, ward_triggers) in [(P1, false), (P0, true)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let chimera = scenario
            .add_creature_from_oracle(P1, "Perplexing Chimera", 3, 3, CHIMERA)
            .id();
        let terror = tolarian_terror(&mut scenario, terrors_controller);
        scenario.add_enchantment_from_oracle(terrors_controller, "Shapers' Sanctuary", SANCTUARY);
        let murder = spell(&mut scenario, "Murder", MURDER);
        // Sanctuary draws cards.
        for player in [P0, P1] {
            scenario.with_library_top(player, &["Island", "Island", "Island"]);
        }
        let mut runner = scenario.build();
        // Cast by hand: Chimera's and Sanctuary's triggers ask for an order.
        let card_id = runner.state().objects[&murder].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: murder,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Murder");

        let mut ward_payers = Vec::new();
        let mut draws_offered_for_terror = 0;
        let mut retargeted = false;
        for _ in 0..80 {
            let action = match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(chimera)),
                },
                WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                },
                WaitingFor::OptionalEffectChoice { .. } => {
                    // Sanctuary's offer follows the change of target.
                    draws_offered_for_terror += usize::from(retargeted);
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::RetargetChoice { .. } => {
                    retargeted = true;
                    GameAction::RetargetSpell {
                        new_targets: vec![Some(TargetRef::Object(terror))],
                    }
                }
                WaitingFor::UnlessPayment { player, .. } => {
                    ward_payers.push(player);
                    GameAction::PayUnlessCost { pay: false }
                }
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    GameAction::PassPriority
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected prompt: {other:?}"),
            };
            runner.act(action).expect("drive");
        }

        assert!(retargeted, "the exchange offered new targets");
        assert_eq!(runner.state().objects[&chimera].controller, P0);
        assert_eq!(runner.state().objects[&murder].zone, Zone::Graveyard);
        // P1 controls Murder and is the one asked to pay.
        let (payers, zone, offers) = if ward_triggers {
            (vec![P1], Zone::Battlefield, 1)
        } else {
            (vec![], Zone::Graveyard, 0)
        };
        assert_eq!(ward_payers, payers);
        assert_eq!(runner.state().objects[&terror].zone, zone);
        assert_eq!(draws_offered_for_terror, offers);
    }
}

/// P0's Murder targets P1's Terror, and P1's Chimera and ward both trigger. Ward
/// asks "that player", the opponent whose spell targeted the Terror, even when
/// the Chimera has given P1 control of Murder first.
#[test]
fn ward_asks_the_opponent_who_targeted_after_the_spell_changes_hands() {
    let mut murders_controllers = Vec::new();
    for order in [vec![0, 1], vec![1, 0]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.add_creature_from_oracle(P1, "Perplexing Chimera", 3, 3, CHIMERA);
        let terror = tolarian_terror(&mut scenario, P1);
        let murder = spell(&mut scenario, "Murder", MURDER);
        let mut runner = scenario.build();
        let card_id = runner.state().objects[&murder].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: murder,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast Murder");

        let mut ward_payers = Vec::new();
        let mut ordered = false;
        for _ in 0..80 {
            let action = match runner.state().waiting_for.clone() {
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(terror)),
                },
                WaitingFor::OrderTriggers { .. } => {
                    ordered = true;
                    GameAction::OrderTriggers {
                        order: order.clone(),
                    }
                }
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                // Keep the Terror as the target.
                WaitingFor::RetargetChoice {
                    current_targets, ..
                } => GameAction::RetargetSpell {
                    new_targets: vec![None; current_targets.len()],
                },
                WaitingFor::UnlessPayment { player, .. } => {
                    ward_payers.push(player);
                    murders_controllers.push(runner.state().objects[&murder].controller);
                    GameAction::PayUnlessCost { pay: false }
                }
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    GameAction::PassPriority
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected prompt: {other:?}"),
            };
            runner.act(action).expect("drive");
        }

        assert!(ordered, "both triggers were waiting");
        assert_eq!(ward_payers, vec![P0], "{order:?}");
        assert_eq!(runner.state().objects[&terror].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&murder].zone, Zone::Graveyard);
    }
    // In one order ward asks first; in the other the Chimera has already given
    // P1 control of Murder.
    murders_controllers.sort();
    assert_eq!(murders_controllers, vec![P0, P1]);
}

/// P0 casts P1's Murder from P1's graveyard. Murder is P0's spell as it targets,
/// though P1 owns the card and it has not reached the stack when its target is
/// declared.
#[test]
fn ward_judges_a_spell_cast_from_another_players_graveyard_by_its_caster() {
    for (terrors_controller, ward_triggers) in [(P1, true), (P0, false)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let terror = tolarian_terror(&mut scenario, terrors_controller);
        let murder = scenario
            .add_spell_to_graveyard(P1, "Murder", true)
            .from_oracle_text(MURDER)
            .id();
        let plunder = spell(&mut scenario, "Memory Plunder", MEMORY_PLUNDER);
        let mut runner = scenario.build();
        runner.cast(plunder).target_object(murder).commit();

        let mut ward_payers = Vec::new();
        let mut murder_targeted = false;
        for _ in 0..80 {
            let action = match runner.state().waiting_for.clone() {
                WaitingFor::OptionalEffectChoice { .. } => {
                    GameAction::DecideOptionalEffect { accept: true }
                }
                WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(terror)),
                },
                WaitingFor::UnlessPayment { player, .. } => {
                    ward_payers.push(player);
                    GameAction::PayUnlessCost { pay: false }
                }
                WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                    GameAction::PassPriority
                }
                WaitingFor::Priority { .. } => break,
                other => panic!("unexpected prompt: {other:?}"),
            };
            let events = runner.act(action).expect("drive").events;
            murder_targeted |= events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::BecomesTarget { source_id, .. } if *source_id == murder
                )
            });
        }

        assert!(murder_targeted, "Murder was cast at the Terror");
        let (payers, zone) = if ward_triggers {
            (vec![P0], Zone::Battlefield)
        } else {
            (vec![], Zone::Graveyard)
        };
        assert_eq!(ward_payers, payers);
        assert_eq!(runner.state().objects[&terror].zone, zone);
    }
}

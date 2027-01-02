//! Animation Module:
//!
//! "Whenever one or more +1/+1 counters are put on a permanent you control, you
//!  may pay {1}. If you do, create a 1/1 colorless Servo artifact creature token.
//!  {3}, {T}: Choose a counter on target permanent or player. Give that permanent
//!  or player another counter of that kind."
//!
//! CR 608.2d + CR 122.1: the controller chooses one kind among those already on
//! the target (no choice with one kind, nothing with zero), then the same
//! permanent or player gets one more. Per the Skyship Plunderer ruling, giving a
//! counter is putting one on a permanent or having a player get one, so effects
//! that watch or replace either event apply.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::players::team_poison_total;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::types::ability::{AbilityDefinition, AbilityKind, Effect, EffectKind};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};

const ANIMATION_MODULE: &str = "Whenever one or more +1/+1 counters are put on a permanent you control, you may pay {1}. If you do, create a 1/1 colorless Servo artifact creature token.\n{3}, {T}: Choose a counter on target permanent or player. Give that permanent or player another counter of that kind.";
const GLISTENER_ELF: &str = "Infect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";
const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";

fn contains_unimplemented(def: &AbilityDefinition) -> bool {
    matches!(def.effect.as_ref(), Effect::Unimplemented { .. })
        || def
            .sub_ability
            .as_deref()
            .is_some_and(contains_unimplemented)
        || def
            .else_ability
            .as_deref()
            .is_some_and(contains_unimplemented)
}

/// P0's main phase with one Animation Module and `mana` colorless mana.
fn scenario(mana: usize) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let module = add_module(&mut scenario);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); mana],
    );
    (scenario, module)
}

fn add_module(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Animation Module", ANIMATION_MODULE)
        .id()
}

/// The index of the Module's activated ability, after checking that the whole
/// card parsed.
fn module_ability(runner: &GameRunner, module: ObjectId) -> usize {
    let object = &runner.state().objects[&module];
    assert!(
        !object.abilities.iter().any(contains_unimplemented),
        "no gap in the activated ability: {:?}",
        object.abilities
    );
    assert!(
        !object
            .base_trigger_definitions
            .iter()
            .filter_map(|trigger| trigger.execute.as_deref())
            .any(contains_unimplemented),
        "no gap in the triggered ability"
    );
    object
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("Animation Module's activated ability")
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn player_counters(runner: &GameRunner, player: PlayerId, kind: PlayerCounterKind) -> u32 {
    runner.state().players[player.0 as usize].player_counter(&kind)
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
    assert!(
        runner.state().resolution_stack.is_empty(),
        "stranded resolution frame"
    );
}

/// The kinds offered at the open counter-kind prompt, which must be P0's.
fn offered_kinds(outcome: &Outcome) -> Vec<String> {
    let WaitingFor::NamedChoice {
        player, options, ..
    } = outcome.final_waiting_for()
    else {
        panic!(
            "several kinds must prompt, got {:?}",
            outcome.final_waiting_for()
        );
    };
    assert_eq!(*player, P0, "the ability's controller chooses");
    options.clone()
}

fn answer_kind(runner: &mut GameRunner, options: &[String], kind: &str) {
    let choice = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case(kind))
        .cloned()
        .unwrap_or_else(|| panic!("{kind} is offered: {options:?}"));
    runner
        .act(GameAction::ChooseOption { choice })
        .expect("answer the counter-kind choice");
}

/// CR 608.2d + CR 122.6: one kind on the permanent needs no choice.
#[test]
fn permanent_with_one_kind_gets_another_without_a_prompt() {
    let (mut scenario, module) = scenario(3);
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bystander = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    scenario.with_counter(target, CounterType::Stun, 1);
    scenario.with_counter(bystander, CounterType::Stun, 1);
    let mut runner = scenario.build();
    let index = module_ability(&runner, module);
    runner
        .activate(module, index)
        .target_object(target)
        .resolve();
    assert_settled(&runner);
    assert_eq!(counters(&runner, target, &CounterType::Stun), 2);
    assert_eq!(counters(&runner, bystander, &CounterType::Stun), 1);
}

/// CR 608.2d: with two kinds the controller chooses, and only that kind grows.
#[test]
fn permanent_with_two_kinds_grows_only_the_chosen_kind() {
    for (chosen, other) in [
        (CounterType::Stun, CounterType::Shield),
        (CounterType::Shield, CounterType::Stun),
    ] {
        let (mut scenario, module) = scenario(3);
        let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        scenario.with_counter(target, CounterType::Stun, 1);
        scenario.with_counter(target, CounterType::Shield, 1);
        let mut runner = scenario.build();
        let index = module_ability(&runner, module);
        let outcome = runner
            .activate(module, index)
            .target_object(target)
            .resolve();
        let options = offered_kinds(&outcome);
        assert_eq!(options.len(), 2, "{options:?}");
        answer_kind(&mut runner, &options, &chosen.as_str());
        assert_settled(&runner);
        assert_eq!(counters(&runner, target, &chosen), 2, "{chosen:?} grew");
        assert_eq!(counters(&runner, target, &other), 1, "{other:?} unchanged");
    }
}

/// CR 608.2d: a target without counters offers nothing to choose, so nothing is
/// added. A first Module's choice must not supply the second Module's kind.
#[test]
fn target_without_counters_gets_nothing_after_an_earlier_choice() {
    for target_player in [None, Some(P0)] {
        let (mut scenario, first) = scenario(6);
        let second = add_module(&mut scenario);
        let bare = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let mut runner = scenario.build();
        runner.state_mut().players[1].add_player_counters(&PlayerCounterKind::Poison, 1);
        let index = module_ability(&runner, first);
        runner.activate(first, index).target_player(P1).resolve();
        assert_eq!(
            player_counters(&runner, P1, PlayerCounterKind::Poison),
            2,
            "reach: the first activation chose poison"
        );

        let activation = runner.activate(second, index);
        match target_player {
            Some(player) => activation.target_player(player).resolve(),
            None => activation.target_object(bare).resolve(),
        };
        assert_settled(&runner);
        assert!(runner.state().objects[&second].tapped, "it was activated");
        assert!(runner.state().objects[&bare]
            .counters(Reader::Outside)
            .values()
            .all(|count| *count == 0));
        assert_eq!(player_counters(&runner, P0, PlayerCounterKind::Poison), 0);
        assert_eq!(player_counters(&runner, P1, PlayerCounterKind::Poison), 2);
    }
}

/// CR 122.1 + CR 122.1f: a targeted player with one kind gets one more of it.
#[test]
fn player_with_one_kind_gets_another_without_a_prompt() {
    let (mut scenario, module) = scenario(3);
    let creature = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.with_counter(creature, CounterType::Stun, 1);
    let mut runner = scenario.build();
    for player in [0, 1] {
        runner.state_mut().players[player].add_player_counters(&PlayerCounterKind::Poison, 1);
    }
    let index = module_ability(&runner, module);
    let outcome = runner.activate(module, index).target_player(P1).resolve();
    assert_settled(&runner);
    assert_eq!(player_counters(&runner, P1, PlayerCounterKind::Poison), 2);
    assert_eq!(player_counters(&runner, P0, PlayerCounterKind::Poison), 1);
    assert_eq!(counters(&runner, creature, &CounterType::Stun), 1);
    let gained: Vec<_> = outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::PlayerCounterChanged { .. }))
        .collect();
    assert!(
        matches!(
            gained.as_slice(),
            [GameEvent::PlayerCounterChanged {
                player: P1,
                counter_kind: PlayerCounterKind::Poison,
                delta: 1,
            }]
        ),
        "{gained:?}"
    );
}

/// CR 810.10d: in Two-Headed Giant a player also has the kinds of counters their team has. Combat
/// damage from an infect creature poisons P2 (CR 120.3b); the Module gives another poison counter
/// to P3, who has none of their own, and nothing to P1, whose team has none.
#[test]
fn player_whose_teammate_is_poisoned_gets_a_poison_counter() {
    let (p2, p3) = (PlayerId(2), PlayerId(3));
    for (target, poison) in [(p3, [0, 0, 1, 1]), (P1, [0, 0, 1, 0])] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let module = add_module(&mut scenario);
        let elf = scenario
            .add_creature(P0, "Glistener Elf", 1, 1)
            .from_oracle_text_with_keywords(&["Infect"], GLISTENER_ELF)
            .id();
        let mut runner = scenario.build();
        let index = module_ability(&runner, module);

        runner.advance_to_combat();
        runner
            .declare_attackers(&[(elf, AttackTarget::Player(p2))])
            .expect("Glistener Elf attacks P2");
        for _ in 0..40 {
            if runner.state().phase == Phase::PostCombatMain {
                break;
            }
            match runner.state().waiting_for {
                WaitingFor::DeclareBlockers { .. } => {
                    runner.declare_blockers(&[]).unwrap();
                }
                _ => {
                    runner.pass_holding_team().unwrap();
                }
            }
        }
        assert_settled(&runner);
        let poison_of = |runner: &GameRunner| {
            [P0, P1, p2, p3].map(|id| player_counters(runner, id, PlayerCounterKind::Poison))
        };
        assert_eq!(poison_of(&runner), [0, 0, 1, 0]);

        let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
        for _ in 0..3 {
            runner.state_mut().players[0].mana_pool.add(mana.clone());
        }
        runner
            .activate(module, index)
            .target_player(target)
            .resolve();
        assert_settled(&runner);
        assert_eq!(poison_of(&runner), poison, "{target:?}");
        assert_eq!(
            team_poison_total(runner.state(), p2),
            poison.iter().sum::<u32>()
        );
    }
}

/// CR 608.2d + CR 107.14: energy counters are among the kinds a player has, and
/// only the chosen kind grows.
#[test]
fn player_with_several_kinds_grows_only_the_chosen_kind() {
    for (chosen, expected) in [
        ("energy", (3, 1, 1, 1)),
        ("experience", (2, 2, 1, 1)),
        ("rad", (2, 1, 2, 1)),
        ("ticket", (2, 1, 1, 2)),
    ] {
        let (scenario, module) = scenario(3);
        let mut runner = scenario.build();
        {
            let player = &mut runner.state_mut().players[0];
            player.energy = 2;
            for kind in [
                PlayerCounterKind::Experience,
                PlayerCounterKind::Rad,
                PlayerCounterKind::Ticket,
            ] {
                player.add_player_counters(&kind, 1);
            }
        }
        let index = module_ability(&runner, module);
        let outcome = runner.activate(module, index).target_player(P0).resolve();
        let options = offered_kinds(&outcome);
        assert_eq!(options.len(), 4, "{options:?}");
        answer_kind(&mut runner, &options, chosen);
        assert_settled(&runner);
        assert_eq!(
            (
                runner.state().players[0].energy,
                player_counters(&runner, P0, PlayerCounterKind::Experience),
                player_counters(&runner, P0, PlayerCounterKind::Rad),
                player_counters(&runner, P0, PlayerCounterKind::Ticket),
            ),
            expected,
            "chose {chosen}"
        );
    }
}

/// The counter the second ability gives is put on the permanent, so the Module's
/// own first ability sees it: a +1/+1 counter offers {1} for one Servo.
#[test]
fn giving_a_plus_one_counter_triggers_the_first_ability() {
    for (kind, accept, servos) in [
        (CounterType::Plus1Plus1, true, 1),
        (CounterType::Plus1Plus1, false, 0),
        (CounterType::Stun, true, 0),
    ] {
        let (mut scenario, module) = scenario(4);
        let target = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        scenario.with_counter(target, kind.clone(), 1);
        let mut runner = scenario.build();
        let index = module_ability(&runner, module);
        let activation = runner.activate(module, index).target_object(target);
        if accept {
            activation.accept_optional().resolve();
        } else {
            activation.decline_optional().resolve();
        }
        assert_settled(&runner);
        assert_eq!(counters(&runner, target, &kind), 2);
        let created = runner
            .state()
            .battlefield
            .iter()
            .filter(|id| runner.state().objects[id].name == "Servo Token")
            .count();
        assert_eq!(created, servos, "{kind:?}, accept {accept}");
        assert_eq!(
            runner.state().players[0].mana_pool.total(),
            1 - servos,
            "the {{1}} is paid only for the Servo"
        );
    }
}

/// CR 614.1a: having a player get a counter is an event that replacement effects
/// modify. Vorinclex doubles the one counter P0 gives P1.
#[test]
fn player_counter_is_doubled_by_vorinclex() {
    let (mut scenario, module) = scenario(3);
    scenario.add_creature_from_oracle(P0, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX);
    let mut runner = scenario.build();
    runner.state_mut().players[1].add_player_counters(&PlayerCounterKind::Poison, 1);
    let index = module_ability(&runner, module);
    runner.activate(module, index).target_player(P1).resolve();
    assert_settled(&runner);
    assert_eq!(player_counters(&runner, P1, PlayerCounterKind::Poison), 3);
}

/// CR 616.1 + CR 616.1f: P0's Vorinclex doubles the energy counter P0 gives P1,
/// and P1's halves it. The affected player, not the ability's controller, orders
/// them, and the placement resumes with the result.
#[test]
fn affected_player_orders_two_replacements_of_the_given_counter() {
    // From one energy: doubled then halved adds one, halved (to zero) adds none.
    for (first, expected) in [(P0, 2), (P1, 1)] {
        let (mut scenario, module) = scenario(3);
        let vorinclexes = [P0, P1].map(|player| {
            scenario
                .add_creature_from_oracle(player, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX)
                .id()
        });
        let mut runner = scenario.build();
        runner.state_mut().players[1].energy = 1;
        let index = module_ability(&runner, module);
        let outcome = runner.activate(module, index).target_player(P1).resolve();

        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = outcome.final_waiting_for()
        else {
            panic!(
                "two replacements must be ordered, got {:?}",
                outcome.final_waiting_for()
            );
        };
        assert_eq!(*player, P1, "the affected player orders them");
        assert_eq!(candidates.len(), 2, "one clause of each: {candidates:?}");
        assert_eq!(
            runner.state().players[1].energy,
            1,
            "nothing lands before the choice"
        );
        assert_eq!(
            placements_resolved(outcome.events()),
            0,
            "not resolved before the choice"
        );
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_id == vorinclexes[first.0 as usize])
            .expect("the chosen replacement is offered");
        let answer = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("order the replacements");

        assert_settled(&runner);
        assert_eq!(
            runner.state().players[1].energy,
            expected,
            "{first:?}'s Vorinclex first"
        );
        assert_eq!(runner.state().players[0].energy, 0);
        assert_eq!(placements_resolved(&answer.events), 1);
    }
}

fn placements_resolved(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::PutChosenCounter,
                    ..
                }
            )
        })
        .count()
}

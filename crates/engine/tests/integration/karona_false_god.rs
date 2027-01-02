//! Karona, False God: the phase-triggered control handoff, and the creature type
//! chosen each time it attacks.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, Effect};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const KARONA_ORACLE: &str = "Haste\n\
    At the beginning of each player's upkeep, that player untaps Karona and gains control of it.\n\
    Whenever Karona attacks, creatures of the creature type of your choice get +3/+3 until end of turn.";

/// CR 608.2c: P1 is the scoped player on P1's upkeep, so Karona's printed
/// untap and control instructions resolve for P1 in order — even though P0,
/// Karona's controller, controls the triggered ability.
#[test]
fn karona_upkeep_untaps_and_transfers_to_the_upkeep_player() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for &player in &[P0, P1] {
        scenario.with_library_top(player, &["Lib A", "Lib B", "Lib C", "Lib D"]);
    }

    let karona = scenario
        .add_creature_from_oracle(P0, "Karona, False God", 5, 5, KARONA_ORACLE)
        .id();
    let mut runner = scenario.build();

    assert!(
        runner.state().objects[&karona]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| {
                entry.definition.mode == TriggerMode::Phase
                    && entry.definition.phase == Some(Phase::Upkeep)
            }),
        "complete Karona Oracle text must provide its phase/upkeep trigger"
    );
    // CR 502.3: P1's untap step untaps only permanents P1 controls, so a tapped
    // Karona under P0 stays tapped until its own trigger untaps it.
    // CR 508.1a: a tapped Karona also can't attack, so P0's combat declares no
    // attackers and the turn rolls forward on priority passes alone.
    runner.state_mut().objects.get_mut(&karona).unwrap().tapped = true;

    // The next upkeep after P0's precombat main is P1's.
    runner.advance_to_upkeep();
    assert!(
        runner.state().active_player == P1 && runner.state().phase == Phase::Upkeep,
        "must reach P1's upkeep; stopped at {:?} of {:?}'s turn on {:?}",
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
    // CR 503.1a: the upkeep trigger is on the stack before P1 gets priority,
    // controlled by P0 — so the recipient below is not the ability controller.
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == karona && entry.controller == P0),
        "Karona's P0-controlled upkeep trigger must be on the stack at P1's upkeep; stack={:?}",
        runner.state().stack
    );
    let before = &runner.state().objects[&karona];
    assert_eq!(
        before.controller, P0,
        "reach-guard: P0 controls Karona pre-resolution"
    );
    assert!(
        before.tapped,
        "reach-guard: Karona is still tapped pre-resolution"
    );

    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty(),
        "Karona's trigger must resolve; stopped on {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().phase, Phase::Upkeep);
    let object = &runner.state().objects[&karona];
    assert_eq!(object.controller, P1, "P1 must gain control of Karona");
    assert!(
        !object.tapped,
        "Karona's trigger must untap it before the handoff"
    );
}

/// Attack `defender` with Karona and answer the attack trigger's choice.
fn attack_and_choose(
    runner: &mut GameRunner,
    karona: ObjectId,
    defender: PlayerId,
    creature_type: &str,
) {
    let attacker = runner.state().active_player;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(karona, AttackTarget::Player(defender))])
        .expect("Karona attacks");
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::CreatureType { .. },
                ..
            } if *player == attacker
        ),
        "Karona's controller must choose a creature type, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: creature_type.to_string(),
        })
        .expect("answer the creature type prompt");
    runner.advance_until_stack_empty();
}

/// CR 608.2d: each resolution of the attack trigger reads its own choice, and none of
/// them stays on Karona, which is the same object on both turns.
#[test]
fn karona_reads_the_creature_type_chosen_for_this_attack() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for &player in &[P0, P1] {
        scenario.with_library_top(player, &["Lib A", "Lib B", "Lib C", "Lib D"]);
    }
    let karona = scenario
        .add_creature_from_oracle(P0, "Karona, False God", 5, 5, KARONA_ORACLE)
        .with_subtypes(vec!["Avatar"])
        .id();
    let elf = scenario
        .add_creature(P0, "Elf", 1, 1)
        .with_subtypes(vec!["Elf"])
        .id();
    let goblin = scenario
        .add_creature(P0, "Goblin", 1, 1)
        .with_subtypes(vec!["Goblin"])
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Avatar", "Elf", "Goblin"]
        .iter()
        .map(|t| t.to_string())
        .collect();
    let pt = |runner: &GameRunner, id: ObjectId| {
        let obj = &runner.state().objects[&id];
        (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
    };

    attack_and_choose(&mut runner, karona, P1, "Elf");
    assert_eq!(pt(&runner, elf), (Some(4), Some(4)));
    assert_eq!(pt(&runner, goblin), (Some(1), Some(1)));

    runner.combat_damage();
    runner.advance_to_upkeep();
    assert!(
        runner.state().active_player == P1 && runner.state().phase == Phase::Upkeep,
        "must reach P1's upkeep; stopped at {:?} of {:?}'s turn on {:?}",
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&karona].controller,
        P1,
        "P1 must gain control of Karona to attack with it"
    );
    assert_eq!(pt(&runner, elf), (Some(1), Some(1)), "the boost has ended");

    attack_and_choose(&mut runner, karona, P0, "Goblin");
    assert_eq!(runner.state().objects[&karona].chosen_attributes, []);
    assert_eq!(pt(&runner, goblin), (Some(4), Some(4)));
    assert_eq!(
        pt(&runner, elf),
        (Some(1), Some(1)),
        "the first attack's type must not be read again"
    );
}

/// Pay {X} for Lazav's ability and copy `card`, whose mana value is `x`.
fn become_copy(runner: &mut GameRunner, lazav: ObjectId, card: ObjectId, x: u32) {
    for _ in 0..x {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let ability = runner.state().objects[&lazav]
        .abilities
        .iter()
        .position(|ability| matches!(*ability.effect, Effect::BecomeCopy { .. }))
        .expect("Lazav keeps its copy ability");
    runner
        .activate(lazav, ability)
        .x(x)
        .target_object(card)
        .resolve();
}

/// CR 607.5a: the type chosen for Karona's attack is not a linked choice of the card the
/// same permanent copies next. Lazav never entered as Adaptive Automaton, so its "chosen
/// type" is undefined.
#[test]
fn karona_attack_choice_is_not_a_later_copys_linked_choice() {
    let db = shared_card_db().expect("the committed card fixture");
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let lazav = scenario.add_real_card(P0, "Lazav, the Multifarious", Zone::Battlefield, db);
    let karona = scenario.add_real_card(P0, "Karona, False God", Zone::Graveyard, db);
    let automaton = scenario.add_real_card(P0, "Adaptive Automaton", Zone::Graveyard, db);
    let avatar = scenario
        .add_creature(P0, "Avatar", 1, 1)
        .with_subtypes(vec!["Avatar"])
        .id();
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = ["Avatar", "Construct", "Shapeshifter"]
        .iter()
        .map(|t| t.to_string())
        .collect();
    let subtypes = |runner: &GameRunner| runner.state().objects[&lazav].card_types.subtypes.clone();
    let power =
        |runner: &GameRunner, id: ObjectId| runner.state().objects[&id].power(Reader::Outside);

    become_copy(&mut runner, lazav, karona, 6);
    assert_eq!(subtypes(&runner), ["Avatar"]);
    attack_and_choose(&mut runner, lazav, P1, "Avatar");
    assert_eq!(power(&runner, lazav), Some(8));
    assert_eq!(power(&runner, avatar), Some(4));

    become_copy(&mut runner, lazav, automaton, 3);
    assert_eq!(runner.state().objects[&lazav].chosen_attributes, []);
    assert_eq!(subtypes(&runner), ["Construct"]);
    assert_eq!(
        power(&runner, avatar),
        Some(4),
        "Adaptive Automaton's bonus has no type to read"
    );
}

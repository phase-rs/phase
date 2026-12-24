//! Attack declaration and damage-trigger window regressions for The Aetherspark.

use crate::support::assert_damage_dealt;
use engine::game::combat::{
    attackable_defender_targets, complete_attacker_proposal, get_valid_attack_targets,
    AttackTarget, CombatTaxPosture,
};
use engine::game::effects::attach::attach_to;
use engine::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use engine::game::layers::{evaluate_layers, flush_layers};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::{ContinuousModification, Duration, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{RequiredDefender, StaticMode};
use engine::types::zones::Zone;

const AETHERSPARK: &str = concat!(
    "As long as The Aetherspark is attached to a creature, The Aetherspark can't be attacked and ",
    "has \"Whenever equipped creature deals combat damage during your turn, put that many loyalty counters on The Aetherspark.\"\n",
    "[+1]: Attach The Aetherspark to up to one target creature you control. Put a +1/+1 counter on that creature.\n",
    "[−5]: Draw two cards.\n",
    "[−10]: Add ten mana of any one color.",
);
const WINOTA: &str = "Whenever a non-Human creature you control attacks, look at the top six cards of your library. You may put a Human creature card from among them onto the battlefield tapped and attacking. It gains indestructible until end of turn. Put the rest of the cards on the bottom of your library in a random order.";
const QUILLED_GREATWURM: &str = concat!(
    "Trample\n",
    "Whenever a creature you control deals combat damage during your turn, put that many +1/+1 counters on it. (It must survive to get the counters.)\n",
    "You may cast this card from your graveyard by removing six counters from among creatures you control in addition to paying its other costs.",
);
const MOLTEN_LAVAMANCER: &str = concat!(
    "Prowess (Whenever you cast a noncreature spell, this creature gets +1/+1 until end of turn.)\n",
    "Whenever a source you control deals noncombat damage to one or more of your opponents during your turn, you create a 1/1 red Elemental creature token. This ability triggers only once each turn.",
);

fn add_aetherspark(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(controller, "The Aetherspark", AETHERSPARK)
        .as_planeswalker_with_loyalty("Equipment", 4)
        .as_legendary()
        .id()
}

fn relayer(runner: &mut GameRunner) {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
}

fn attach(runner: &mut GameRunner, spark: ObjectId, host: ObjectId) {
    attach_to(runner.state_mut(), spark, host);
    relayer(runner);
    assert_eq!(
        runner.state().objects[&spark].attached_to,
        Some(AttachTarget::Object(host))
    );
}

fn start_main(runner: &mut GameRunner, active: PlayerId) {
    let state = runner.state_mut();
    assert_eq!(state.phase, Phase::PreCombatMain);
    state.active_player = active;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
    relayer(runner);
}

/// Pass the declare-attackers priority window until the defending player is
/// asked for blockers (CR 509.1).
fn to_declare_blockers(runner: &mut GameRunner) {
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            return;
        }
        runner
            .pass_holding_team()
            .expect("pass the declare-attackers step");
    }
    panic!(
        "never reached declare blockers: {:?}",
        runner.state().waiting_for
    );
}

fn counters(runner: &GameRunner, object: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or_default()
}

fn assert_priority_on_empty_stack(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn assert_attacking(runner: &GameRunner, attacker: ObjectId, target: AttackTarget) {
    let combat = runner.state().combat.as_ref().expect("combat is active");
    let attack = combat
        .attackers
        .iter()
        .find(|attack| attack.object_id == attacker)
        .expect("the creature is attacking");
    assert_eq!(attack.attack_target, target);
}

#[test]
fn loyalty_attachment_excludes_the_aetherspark_from_the_next_attack_prompt() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_library_top(P0, "Forest");
    let spark = add_aetherspark(&mut scenario, P1);
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };

    // CR 606.4 + CR 701.3a: pay the +1 loyalty cost and resolve the attachment.
    assert_eq!(counters(&runner, spark, CounterType::Loyalty), 4);
    runner.activate(spark, 0).target_object(host).resolve();
    assert_priority_on_empty_stack(&runner);
    assert_eq!(
        runner.state().objects[&spark].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert_eq!(counters(&runner, host, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&runner, spark, CounterType::Loyalty), 5);

    for _ in 0..32 {
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { player: P0, .. } => break,
            WaitingFor::DeclareAttackers { player: P1, .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("unexpected prompt before P0's attack declaration: {other:?}"),
        }
    }

    // CR 508.1b + CR 508.1c: publish and enforce legal attack destinations.
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    let WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids,
        valid_attack_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0's declare-attackers prompt");
    };
    let spark_target = AttackTarget::Planeswalker(spark);
    assert!(valid_attacker_ids.contains(&attacker));
    assert!(valid_attack_targets.contains(&AttackTarget::Player(P1)));
    assert!(!valid_attack_targets.contains(&spark_target));
    assert!(runner
        .declare_attackers(&[(attacker, spark_target)])
        .is_err());
}

// CR 702.26b + CR 702.26g: Slip Out the Back phases out the Bear and its Equipment.
#[test]
fn phased_out_aetherspark_is_not_a_legal_attack_destination() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_card_to_library_top(P0, "Forest");
    scenario.add_basic_land(P0, ManaColor::Blue);
    let slip = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Slip Out the Back",
            true,
            "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
        .id();
    let spark = add_aetherspark(&mut scenario, P1);
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    start_main(&mut runner, P1);

    runner.activate(spark, 0).target_object(host).resolve();
    assert_priority_on_empty_stack(&runner);
    assert_eq!(counters(&runner, host, CounterType::Plus1Plus1), 1);
    assert_eq!(
        runner.state().objects[&spark].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert!(runner.state().objects[&spark].is_phased_in());

    for _ in 0..32 {
        if runner.state().active_player == P0 && runner.state().phase == Phase::BeginCombat {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::DeclareAttackers { player: P1, .. } => {
                runner.declare_attackers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("unexpected prompt before P0's beginning of combat: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(runner.state().active_player, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner.cast(slip).target_object(host).resolve();
    assert_priority_on_empty_stack(&runner);
    assert_eq!(runner.state().objects[&slip].zone, Zone::Graveyard);
    assert_eq!(counters(&runner, host, CounterType::Plus1Plus1), 2);
    assert!(!runner.state().objects[&host].is_phased_in());
    assert!(!runner.state().objects[&spark].is_phased_in());

    runner.advance_to_combat();
    let WaitingFor::DeclareAttackers {
        player: P0,
        valid_attacker_ids,
        valid_attack_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0's declare-attackers prompt");
    };
    let spark_target = AttackTarget::Planeswalker(spark);
    let player_target = AttackTarget::Player(P1);
    assert!(valid_attacker_ids.contains(&attacker));
    assert!(valid_attack_targets.contains(&player_target));
    assert!(!valid_attack_targets.contains(&spark_target));
    assert!(runner
        .declare_attackers(&[(attacker, spark_target)])
        .is_err());
    runner
        .declare_attackers(&[(attacker, player_target)])
        .unwrap();
    assert_attacking(&runner, attacker, player_target);
}

// CR 506.3 + CR 508.1c: attachment changes the legality of this destination.
#[test]
fn attachment_changes_declaration_legality_until_the_host_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spark = add_aetherspark(&mut scenario, P1);
    let other = scenario.add_planeswalker_from_oracle(
        P1, "Karn Liberated", "Karn", 6,
        concat!(
            "[+4]: Target player exiles a card from their hand.\n",
            "[−3]: Exile target permanent.\n",
            "[−14]: Restart the game, leaving in exile all non-Aura permanent cards exiled with Karn. ",
            "Then put those cards onto the battlefield under your control.",
        ),
    ).as_legendary().id();
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let spark_target = AttackTarget::Planeswalker(spark);
    assert!(get_valid_attack_targets(runner.state()).contains(&spark_target));
    let mut unattached = GameRunner::from_state(runner.state().clone());
    unattached
        .declare_attackers(&[(attacker, spark_target)])
        .unwrap();
    assert_attacking(&unattached, attacker, spark_target);

    attach(&mut runner, spark, host);
    assert!(!get_valid_attack_targets(runner.state()).contains(&spark_target));
    assert!(runner
        .declare_attackers(&[(attacker, spark_target)])
        .is_err());
    for target in [AttackTarget::Player(P1), AttackTarget::Planeswalker(other)] {
        assert!(get_valid_attack_targets(runner.state()).contains(&target));
        let mut alternative = GameRunner::from_state(runner.state().clone());
        alternative
            .declare_attackers(&[(attacker, target)])
            .unwrap();
        assert_attacking(&alternative, attacker, target);
    }

    move_to_zone(runner.state_mut(), host, Zone::Graveyard, &mut Vec::new());
    // `flush_layers` re-derives characteristics only if the host's departure
    // marked the layers dirty, so a missed invalidation fails the next checks.
    flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&host].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&spark].attached_to, None);
    assert!(get_valid_attack_targets(runner.state()).contains(&spark_target));
    runner
        .declare_attackers(&[(attacker, spark_target)])
        .unwrap();
    assert_attacking(&runner, attacker, spark_target);
}

// CR 508.1c + the card's ruling: applying the restriction after declaration
// leaves the existing attack and its combat damage intact.
#[test]
fn attachment_during_declare_blockers_preserves_the_attack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spark = add_aetherspark(&mut scenario, P1);
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    let target = AttackTarget::Planeswalker(spark);
    runner.declare_attackers(&[(attacker, target)]).unwrap();
    to_declare_blockers(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { player: P1, .. }
    ));
    runner.declare_blockers(&[]).unwrap();
    attach(&mut runner, spark, host);
    assert!(!get_valid_attack_targets(runner.state()).contains(&target));
    assert_attacking(&runner, attacker, target);
    let outcome = runner.combat_damage();
    assert_damage_dealt(
        outcome.events(),
        attacker,
        TargetRef::Object(spark),
        2,
        true,
    );
    assert_eq!(counters(&runner, spark, CounterType::Loyalty), 2);
    assert_priority_on_empty_stack(&runner);
}

// CR 508.4c: Winota's entrant can attack a destination barred from declaration.
#[test]
fn winota_can_put_a_creature_in_attacking_the_attached_aetherspark() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let human = scenario.add_card_to_library_top(P0, "Elite Vanguard");
    for name in ["Plains", "Island", "Swamp", "Mountain", "Forest"] {
        scenario.add_card_to_library_top(P0, name);
    }
    scenario
        .add_creature_from_oracle(P0, "Winota, Joiner of Forces", 4, 4, WINOTA)
        .with_subtypes(vec!["Human", "Warrior"])
        .as_legendary();
    let attacker = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let spark = add_aetherspark(&mut scenario, P1);
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let mut runner = scenario.build();
    let human_card = runner.state_mut().objects.get_mut(&human).unwrap();
    human_card.card_types.core_types = vec![CoreType::Creature];
    human_card.card_types.subtypes = vec!["Human".into(), "Soldier".into()];
    human_card.base_card_types = human_card.card_types.clone();
    human_card.set_power(Some(2));
    human_card.set_copiable_base_power(Some(2));
    human_card.set_toughness(Some(1));
    human_card.set_copiable_base_toughness(Some(1));

    attach(&mut runner, spark, host);
    runner.advance_to_combat();
    let target = AttackTarget::Planeswalker(spark);
    assert!(!get_valid_attack_targets(runner.state()).contains(&target));
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();

    for _ in 0..40 {
        match &runner.state().waiting_for {
            WaitingFor::DigChoice { .. } => break,
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            other => panic!("unexpected state before Winota's dig: {other:?}"),
        }
    }
    let WaitingFor::DigChoice {
        player,
        cards,
        selectable_cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Winota must reach DigChoice");
    };
    assert_eq!(*player, P0);
    assert!(cards.contains(&human));
    assert!(selectable_cards.contains(&human));
    runner
        .act(GameAction::SelectCards { cards: vec![human] })
        .unwrap();
    let WaitingFor::EntryAttackTargetChoice {
        player,
        object_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Winota's entrant must choose its destination");
    };
    assert_eq!(*player, P0);
    assert_eq!(*object_id, human);
    assert!(valid_targets.contains(&target));
    runner
        .act(GameAction::ChooseEntryAttackTarget { target })
        .unwrap();
    runner.advance_until_stack_empty();
    assert_priority_on_empty_stack(&runner);
    assert_eq!(runner.state().objects[&human].zone, Zone::Battlefield);
    assert!(runner.state().objects[&human].tapped);
    assert_attacking(&runner, human, target);
}

// CR 508.1d: maximize requirements across the legal destinations only.
#[test]
fn solver_and_ai_exclude_the_attached_defender_but_enforce_generic_must_attack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spark = add_aetherspark(&mut scenario, P1);
    let host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let attacker = scenario
        .add_creature_from_oracle(
            P0,
            "Juggernaut",
            5,
            3,
            "This creature attacks each combat if able.\nThis creature can't be blocked by Walls.",
        )
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    let permanent = ObjectIncarnationRef::from_object(&state.objects[&spark]);
    // Install the defender-specific effect in the same form Gideon Jura's
    // resolved +2 produces, with the incarnation pinned to The Aetherspark.
    state
        .add_transient_continuous_effect(
            spark,
            P1,
            Duration::UntilEndOfTurn,
            TargetFilter::SpecificObject { id: attacker },
            vec![ContinuousModification::AddStaticMode {
                mode: StaticMode::MustAttackDefender {
                    defender: RequiredDefender::Permanent { permanent },
                },
            }],
            None,
        )
        .expect("install the defender-specific requirement");
    runner.advance_to_combat();
    let spark_target = AttackTarget::Planeswalker(spark);
    let player_target = AttackTarget::Player(P1);
    assert!(attackable_defender_targets(runner.state()).contains(&spark_target));
    assert!(runner
        .declare_attackers(&[(attacker, player_target)])
        .is_err());
    let mut unattached = GameRunner::from_state(runner.state().clone());
    let action = complete_attacker_proposal(
        unattached.state(),
        &[(attacker, player_target)],
        &[],
        CombatTaxPosture::Refuse,
    );
    unattached.act(action).unwrap();
    assert_attacking(&unattached, attacker, spark_target);

    attach(&mut runner, spark, host);
    let destinations = attackable_defender_targets(runner.state());
    assert!(destinations.contains(&player_target));
    assert!(!destinations.contains(&spark_target));
    assert!(
        runner.declare_attackers(&[]).is_err(),
        "Juggernaut still has to attack"
    );
    let action = complete_attacker_proposal(
        runner.state(),
        &[(attacker, spark_target)],
        &[],
        CombatTaxPosture::Refuse,
    );
    let GameAction::DeclareAttackers { ref attacks, .. } = action else {
        panic!("the solver must produce a declaration");
    };
    assert_eq!(attacks.as_slice(), &[(attacker, player_target)]);
    runner.act(action).unwrap();
    assert_attacking(&runner, attacker, player_target);
}

// CR 301.5d + CR 109.5 + CR 603.2: the event window uses the controller of
// The Aetherspark, which has the granted ability.
#[test]
fn granted_damage_trigger_checks_the_aethersparks_controllers_turn() {
    for (active, host_controller, expected_loyalty) in [(P0, P1, 6), (P1, P1, 4), (P1, P0, 4)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let spark = add_aetherspark(&mut scenario, P0);
        let host = scenario
            .add_creature(host_controller, "Grizzly Bears", 2, 2)
            .id();
        let opposing_creature = scenario.add_creature(active, "Horned Turtle", 1, 4).id();
        let mut runner = scenario.build();
        start_main(&mut runner, active);
        attach(&mut runner, spark, host);
        let spark_object = &runner.state().objects[&spark];
        assert_eq!(spark_object.controller, P0);
        assert_eq!(runner.state().objects[&host].controller, host_controller);
        assert_eq!(spark_object.trigger_definitions.as_slice().len(), 1);
        assert_eq!(counters(&runner, spark, CounterType::Loyalty), 4);

        runner.advance_to_combat();
        let recipient = if active == host_controller {
            runner
                .declare_attackers(&[(host, AttackTarget::Player(P0))])
                .unwrap();
            TargetRef::Player(P0)
        } else {
            let defender = if active == P0 { P1 } else { P0 };
            runner
                .declare_attackers(&[(opposing_creature, AttackTarget::Player(defender))])
                .unwrap();
            to_declare_blockers(&mut runner);
            runner
                .declare_blockers(&[(host, opposing_creature)])
                .unwrap();
            TargetRef::Object(opposing_creature)
        };

        let outcome = runner.combat_damage();
        assert_damage_dealt(outcome.events(), host, recipient, 2, true);
        assert_eq!(
            counters(&runner, spark, CounterType::Loyalty),
            expected_loyalty,
            "active player {active:?}, equipped creature controller {host_controller:?}"
        );
        assert_priority_on_empty_stack(&runner);
    }
}

// CR 603.2: the Greatwurm trigger accepts combat damage during its controller's turn.
#[test]
fn quilled_greatwurm_rewards_combat_damage_only_on_its_controllers_turn() {
    for (active, expected_counters) in [(P0, 2), (P1, 0)] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature_from_oracle(P0, "Quilled Greatwurm", 7, 7, QUILLED_GREATWURM)
            .with_keyword(Keyword::Trample);
        let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let attacker = scenario.add_creature(P1, "Horned Turtle", 1, 4).id();
        let mut runner = scenario.build();
        start_main(&mut runner, active);
        runner.advance_to_combat();
        let recipient = if active == P0 {
            runner
                .declare_attackers(&[(bear, AttackTarget::Player(P1))])
                .unwrap();
            to_declare_blockers(&mut runner);
            runner.declare_blockers(&[]).unwrap();
            TargetRef::Player(P1)
        } else {
            runner
                .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
                .unwrap();
            to_declare_blockers(&mut runner);
            runner.declare_blockers(&[(bear, attacker)]).unwrap();
            TargetRef::Object(attacker)
        };
        let outcome = runner.combat_damage();
        assert_damage_dealt(outcome.events(), bear, recipient, 2, true);
        assert_eq!(runner.state().objects[&bear].zone, Zone::Battlefield);
        assert_eq!(
            counters(&runner, bear, CounterType::Plus1Plus1),
            expected_counters
        );
        assert_priority_on_empty_stack(&runner);
    }
}

// CR 603.2: test the Lavamancer's damage event window and its once-per-turn cap.
#[test]
fn molten_lavamancer_rewards_noncombat_damage_once_on_its_controllers_turn() {
    for (active, expected_tokens) in [(P0, [1, 1]), (P1, [0, 0])] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario
            .add_creature_from_oracle(P0, "Molten Lavamancer", 2, 3, MOLTEN_LAVAMANCER)
            .with_keyword(Keyword::Prowess);
        let pingers = [0, 1].map(|_| {
            scenario
                .add_creature_from_oracle(
                    P0,
                    "Prodigal Pyromancer",
                    1,
                    1,
                    "{T}: This creature deals 1 damage to any target.",
                )
                .id()
        });
        let mut runner = scenario.build();
        start_main(&mut runner, active);
        for (source, expected) in pingers.into_iter().zip(expected_tokens) {
            if active == P1 {
                runner.act(GameAction::PassPriority).unwrap();
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            let outcome = runner.activate(source, 0).target_player(P1).resolve();
            assert_damage_dealt(outcome.events(), source, TargetRef::Player(P1), 1, false);
            assert_priority_on_empty_stack(&runner);
            let elementals = runner
                .state()
                .objects
                .values()
                .filter(|obj| {
                    obj.zone == Zone::Battlefield
                        && obj.controller == P0
                        && obj.is_token
                        && obj
                            .card_types
                            .subtypes
                            .iter()
                            .any(|subtype| subtype == "Elemental")
                })
                .count();
            assert_eq!(
                elementals, expected,
                "active player {active:?}, damage source {source:?}"
            );
        }
    }
}

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, UnavailableMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const DESTROY: usize = 0;
const BURN: usize = 1;
const PARAPET: &str = "Flying\nWhenever one or more Dragons you control deal combat damage to an opponent, choose one that hasn't been chosen this turn —\n• Destroy target artifact that opponent controls.\n• This creature deals 4 damage to each other opponent.\n• Exile the top card of your library. You may play it this turn.";
const PUPPETEER: &str = "When Wistful Puppeteer enters the battlefield, create an Animated Role attached to up to one target noncreature artifact you control. (Enchanted permanent is a 4/4 artifact creature.)\nWhenever one or more artifact creatures you control deal combat damage to an opponent, draw a card.";

fn board() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 309);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island", "Mountain", "Plains"]);
    scenario
}

fn parapet(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Parapet Thrasher", 4, 3)
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(&["Flying"], PARAPET)
        .id()
}

fn shivan(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Shivan Dragon", 5, 5)
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(
            &["Flying"],
            "Flying\n{R}: This creature gets +1/+0 until end of turn.",
        )
        .id()
}

fn spellbombs(scenario: &mut GameScenario) -> [ObjectId; 2] {
    [
        scenario
            .add_artifact_from_oracle(
                P1,
                "Aether Spellbomb",
                "{U}, Sacrifice this artifact: Return target creature to its owner's hand.\n{1}, Sacrifice this artifact: Draw a card.",
            )
            .id(),
        scenario
            .add_artifact_from_oracle(
                P1,
                "Pyrite Spellbomb",
                "{R}, Sacrifice this artifact: It deals 2 damage to any target.\n{1}, Sacrifice this artifact: Draw a card.",
            )
            .id(),
    ]
}

fn sol_ring(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .id()
}

fn arcane_signet(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(
            P2,
            "Arcane Signet",
            "{T}: Add one mana of any color in your commander's color identity.",
        )
        .id()
}

fn deal_combat_damage(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(attacks)
        .expect("declare attackers")
        .events;
    for _ in 0..16 {
        if runner.state().phase == Phase::CombatDamage {
            return events;
        }
        let result = match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority")
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blockers")
            }
            ref other => panic!("unexpected combat decision: {other:?}"),
        };
        events.extend(result.events);
    }
    panic!("combat did not reach the damage step");
}

fn unavailable_modes(runner: &GameRunner, parapet: ObjectId) -> &[UnavailableMode] {
    let WaitingFor::AbilityModeChoice {
        player: P0,
        source_id,
        unavailable_modes,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Parapet's mode choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source_id, parapet);
    unavailable_modes
}

fn select_mode(runner: &mut GameRunner, parapet: ObjectId, mode: usize) {
    assert!(!UnavailableMode::contains_index(
        unavailable_modes(runner, parapet),
        mode
    ));
    runner
        .act(GameAction::SelectModes {
            indices: vec![mode],
        })
        .expect("select available mode");
}

fn select_artifact(runner: &mut GameRunner, parapet: ObjectId, expected: &[ObjectId]) -> ObjectId {
    let WaitingFor::TriggerTargetSelection {
        player: P0,
        source_id: Some(source),
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Parapet's artifact target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*source, parapet);
    assert_eq!(selection.current_legal_targets.len(), expected.len());
    for &artifact in expected {
        assert!(selection
            .current_legal_targets
            .contains(&TargetRef::Object(artifact)));
    }
    let artifact = expected[0];
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(artifact)),
        })
        .expect("target a damaged opponent's artifact");
    artifact
}

fn assert_priority_with_stack(runner: &GameRunner, entries: usize) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), entries);
}

#[test]
fn two_dragons_hitting_one_opponent_offer_only_that_opponents_artifacts() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let shivan = shivan(&mut scenario);
    let own = sol_ring(&mut scenario);
    let damaged = spellbombs(&mut scenario);
    let undamaged = arcane_signet(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.life(P1);

    deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (shivan, AttackTarget::Player(P1)),
        ],
    );
    // CR 510.2 + CR 603.2c: both Dragons hit in one occurrence for P1.
    assert_eq!(runner.life(P1), life - 9);
    select_mode(&mut runner, parapet, DESTROY);
    let target = select_artifact(&mut runner, parapet, &damaged);
    assert_priority_with_stack(&runner, 1);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
    assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
    for id in [own, damaged[1], undamaged] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
}

#[test]
fn split_combat_announces_two_firings_and_reserves_the_destroy_mode() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let shivan = shivan(&mut scenario);
    let own = sol_ring(&mut scenario);
    let artifacts = [
        spellbombs(&mut scenario),
        [
            scenario
                .add_artifact_from_oracle(
                    P2,
                    "Mind Stone",
                    "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.",
                )
                .id(),
            scenario
                .add_artifact_from_oracle(
                    P2,
                    "Thought Vessel",
                    "You have no maximum hand size.\n{T}: Add {C}.",
                )
                .id(),
        ],
    ];
    let mut runner = scenario.build();

    deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (shivan, AttackTarget::Player(P2)),
        ],
    );
    // CR 510.2 + CR 603.2c + CR 603.3b: two recipients, two firings to order.
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected two simultaneous Parapet firings, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.len(), 2);
    assert!(triggers.iter().all(|trigger| trigger.source_id == parapet));
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("reverse the triggers");

    select_mode(&mut runner, parapet, DESTROY);
    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!("expected artifact targeting for the first firing");
    };
    let first = artifacts
        .iter()
        .position(|ids| {
            selection
                .current_legal_targets
                .contains(&TargetRef::Object(ids[0]))
        })
        .expect("target belongs to one damaged opponent");
    let target = select_artifact(&mut runner, parapet, &artifacts[first]);

    // CR 603.3c + CR 700.2b: mode choice and targeting happen before either
    // firing resolves. Destroy is already chosen, even with its target intact.
    assert_eq!(
        unavailable_modes(&runner, parapet),
        &[UnavailableMode::already_chosen(DESTROY)]
    );
    assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
    select_mode(&mut runner, parapet, BURN);
    assert_priority_with_stack(&runner, 2);
    let destroy_recipient = [P1, P2][first];
    let burn_recipient = [P2, P1][first];
    for (entry, recipient) in runner
        .state()
        .stack
        .iter()
        .zip([destroy_recipient, burn_recipient])
    {
        assert_eq!(entry.source_id, parapet);
        assert!(
            matches!(&entry.kind, StackEntryKind::TriggeredAbility {
            trigger_event: Some(GameEvent::CombatDamageDealtToPlayer { player_id, .. }), ..
        } if *player_id == recipient),
            "the firing must retain its own damaged opponent: {entry:?}"
        );
    }

    let controller_life = runner.life(P0);
    let destroy_recipient_life = runner.life(destroy_recipient);
    let burn_recipient_life = runner.life(burn_recipient);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 1);
    assert_eq!(runner.life(P0), controller_life);
    assert_eq!(runner.life(destroy_recipient), destroy_recipient_life - 4);
    assert_eq!(runner.life(burn_recipient), burn_recipient_life);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
    assert_eq!(runner.state().objects[&target].zone, Zone::Graveyard);
    for id in [
        own,
        artifacts[first][1],
        artifacts[1 - first][0],
        artifacts[1 - first][1],
    ] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
}

#[test]
fn destroy_is_unavailable_when_only_the_undamaged_opponent_controls_an_artifact() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let artifact = arcane_signet(&mut scenario);
    let mut runner = scenario.build();

    deal_combat_damage(&mut runner, &[(parapet, AttackTarget::Player(P1))]);
    // CR 603.3c + CR 700.2b: a mode without a legal target can't be chosen.
    assert_eq!(
        unavailable_modes(&runner, parapet),
        &[UnavailableMode::no_legal_target(DESTROY)]
    );
    let life = runner.life(P2);
    select_mode(&mut runner, parapet, BURN);
    assert_priority_with_stack(&runner, 1);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
    assert_eq!(runner.life(P2), life - 4);
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Battlefield);
}

#[test]
fn changing_the_artifacts_controller_invalidates_the_announced_target() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let memnite = scenario
        .add_creature(P1, "Memnite", 1, 1)
        .as_artifact_creature()
        .id();
    let other_artifact = scenario
        .add_artifact_from_oracle(P1, "Sol Ring", "{T}: Add {C}{C}.")
        .id();
    let ray = scenario.add_spell_to_hand_from_oracle(
        P0,
        "Ray of Command",
        true,
        "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.",
    ).id();
    let mut runner = scenario.build();

    deal_combat_damage(&mut runner, &[(parapet, AttackTarget::Player(P1))]);
    select_mode(&mut runner, parapet, DESTROY);
    let target = select_artifact(&mut runner, parapet, &[memnite, other_artifact]);
    assert_priority_with_stack(&runner, 1);

    assert_eq!(
        runner
            .cast(ray)
            .target_object(target)
            .commit()
            .state()
            .stack
            .len(),
        2
    );
    runner.resolve_top();
    assert_priority_with_stack(&runner, 1);
    assert_eq!(runner.state().objects[&target].controller, P0);
    // CR 608.2b: Parapet rechecks the announced target and cannot destroy it.
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
    assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
}

#[test]
fn wistful_puppeteer_draws_once_per_damaged_opponent() {
    let mut scenario = board();
    let puppeteer = scenario
        .add_creature_from_oracle(P0, "Wistful Puppeteer", 2, 2, PUPPETEER)
        .id();
    let memnites = [(); 3].map(|()| {
        scenario
            .add_creature(P0, "Memnite", 1, 1)
            .as_artifact_creature()
            .id()
    });
    let mut runner = scenario.build();
    let hand = runner.state().players[0].hand.len();

    deal_combat_damage(
        &mut runner,
        &[
            (memnites[0], AttackTarget::Player(P1)),
            (memnites[1], AttackTarget::Player(P1)),
            (memnites[2], AttackTarget::Player(P2)),
        ],
    );
    // CR 603.2c: three sources hitting two players yield two occurrences.
    // The two equivalent draws can be auto-ordered.
    assert_priority_with_stack(&runner, 2);
    assert!(runner
        .state()
        .stack
        .iter()
        .all(|entry| entry.source_id == puppeteer));
    runner.resolve_top();
    assert_eq!(runner.state().players[0].hand.len(), hand + 1);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
    assert_eq!(runner.state().players[0].hand.len(), hand + 2);
}

#[test]
fn damage_to_an_opponents_planeswalker_does_not_create_a_player_firing() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let shivan = shivan(&mut scenario);
    let jace = scenario.add_planeswalker_from_oracle(
        P2, "Jace Beleren", "Jace", 3,
        "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.",
    ).as_legendary().id();
    let mut runner = scenario.build();

    deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (shivan, AttackTarget::Planeswalker(jace)),
        ],
    );
    // CR 120.1a + CR 603.2c: the walker took damage but only P1 qualifies.
    assert_eq!(runner.state().objects[&jace].zone, Zone::Graveyard);
    select_mode(&mut runner, parapet, BURN);
    assert_priority_with_stack(&runner, 1);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
}

#[test]
fn combat_damage_redirected_to_parapets_controller_does_not_create_an_opponent_firing() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let whelp = scenario
        .add_creature(P0, "Dragon Whelp", 2, 3)
        .with_subtypes(vec!["Dragon"])
        .from_oracle_text_with_keywords(
            &["Flying"],
            "Flying\n{R}: This creature gets +1/+0 until end of turn. If this ability has been activated four or more times this turn, sacrifice this creature at the beginning of the next end step.",
        )
        .id();
    let harms_way = scenario.add_spell_to_hand_from_oracle(
        P1,
        "Harm's Way",
        true,
        "The next 2 damage that a source of your choice would deal to you and/or permanents you control this turn is dealt to any target instead.",
    ).id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("give P1 priority to cast Harm's Way");
    let cast = runner.cast(harms_way).target_player(P0).resolve();
    let WaitingFor::DamageSourceChoice {
        player: P1,
        options,
        ..
    } = cast.final_waiting_for()
    else {
        panic!("Harm's Way must ask P1 to choose the damage source");
    };
    assert!(options.contains(&whelp));
    runner
        .act(GameAction::ChooseDamageSource { source: whelp })
        .expect("choose the attacking Dragon");
    assert_priority_with_stack(&runner, 0);

    let controller_life = runner.life(P0);
    let defender_life = runner.life(P1);
    let damage = deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (whelp, AttackTarget::Player(P1)),
        ],
    );
    // CR 614.6 + CR 614.9: P0 and P1 actually take combat damage,
    // but only P1 can satisfy the printed opponent condition.
    assert_eq!(runner.life(P0), controller_life - 2);
    assert_eq!(runner.life(P1), defender_life - 4);
    assert!(
        damage.iter().any(|event| matches!(event,
            GameEvent::CombatDamageDealtToPlayer { player_id: P0, source_amounts, .. }
                if source_amounts == &[(whelp, 2)]
        )),
        "P0 must appear in the same combat damage batch the trigger observes"
    );
    select_mode(&mut runner, parapet, BURN);
    assert_priority_with_stack(&runner, 1);
    runner.resolve_top();
    assert_priority_with_stack(&runner, 0);
}

/// CR 700.2 + CR 700.2b: When Parapet Thrasher triggers twice in one combat —
/// first choosing Burn, then prompting for an opponent with no artifact — the
/// second prompt carries BOTH `NoLegalTarget` (Destroy) and `AlreadyChosen`
/// (Burn) simultaneously, leaving Exile choosable.
#[test]
fn mixed_no_legal_target_and_already_chosen_reasons_in_one_prompt() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let shivan = shivan(&mut scenario);
    // Neither P1 nor P2 controls an artifact, so Destroy has no legal target
    // on either firing.
    let mut runner = scenario.build();

    deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (shivan, AttackTarget::Player(P2)),
        ],
    );
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        let order = (0..triggers.len()).collect();
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order Parapet triggers");
    }

    assert_eq!(
        unavailable_modes(&runner, parapet),
        &[UnavailableMode::no_legal_target(DESTROY)],
        "first firing: only Destroy lacks a legal target"
    );
    select_mode(&mut runner, parapet, BURN);

    assert_eq!(
        unavailable_modes(&runner, parapet),
        &[
            UnavailableMode::no_legal_target(DESTROY),
            UnavailableMode::already_chosen(BURN),
        ],
        "second firing: Destroy is NoLegalTarget and Burn is AlreadyChosen in the same prompt"
    );
    const EXILE: usize = 2;
    select_mode(&mut runner, parapet, EXILE);
    assert_priority_with_stack(&runner, 2);
}

/// Display precedence (an engine convention, no CR rule orders the reasons): when
/// a mode is BOTH previously chosen this turn AND lacks a legal target on the next
/// firing, `AlreadyChosen` takes precedence over `NoLegalTarget`.
#[test]
fn already_chosen_takes_precedence_over_no_legal_target() {
    let mut scenario = board();
    let parapet = parapet(&mut scenario);
    let shivan = shivan(&mut scenario);
    // P1 controls two artifacts (so targeting prompts rather than auto-selecting);
    // P2 controls none.
    let p1_artifacts = spellbombs(&mut scenario);
    let mut runner = scenario.build();

    deal_combat_damage(
        &mut runner,
        &[
            (parapet, AttackTarget::Player(P1)),
            (shivan, AttackTarget::Player(P2)),
        ],
    );
    if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
        assert_eq!(triggers.len(), 2);
        // APNAP order puts P1's combat-damage trigger at index 0 and P2's at index 1.
        runner
            .act(GameAction::OrderTriggers { order: vec![0, 1] })
            .expect("order P1 trigger first");
    }

    assert!(
        unavailable_modes(&runner, parapet).is_empty(),
        "P1 has an artifact, so all three modes are open"
    );
    select_mode(&mut runner, parapet, DESTROY);
    select_artifact(&mut runner, parapet, &p1_artifacts);

    // Now prompting for P2 (who has NO artifacts), after Destroy was already chosen.
    assert_eq!(
        unavailable_modes(&runner, parapet),
        &[UnavailableMode::already_chosen(DESTROY)],
        "AlreadyChosen is reported ahead of NoLegalTarget when both apply"
    );
    select_mode(&mut runner, parapet, BURN);
    assert_priority_with_stack(&runner, 2);
}

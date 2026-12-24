use engine::game::combat::AttackTarget;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::game::AnswerOptionality;
use engine::types::ability::{EffectKind, ReplacementDefinition, ReplacementMode, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, LossReason};
use engine::types::game_state::{
    CounterCostChoice, CounterRemovalBudget, CounterRemovalResponse, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    AmountAssignment, InteractionOpportunityResponse, InteractionPresentationSurface,
    InteractionResponse, InteractionResponseSpec, InteractionRoleCode, InteractionSessionId,
    InteractionSubmission, InteractionZoneCode,
};
use engine::types::phase::Phase;
use engine::types::proposed_event::ProposedEvent;
use engine::types::replacements::ReplacementEvent;
use engine::types::resolution::ResolutionStateWire;
use engine::types::zones::Zone;

// Verbatim Oracle text from MTGJSON AtomicCards.
const EVENTIDE: &str = "Remove any number of counters from among permanents on the battlefield. You draw cards and lose life equal to the number of counters removed this way.";
const THIEF: &str = "Flash\nIf an opponent would draw a card except the first one they draw in each of their draw steps, instead that player skips that draw and you draw a card.";
const LIZROG: &str = "Trample\nWhen this creature enters, you may remove any number of +1/+1 counters from among creatures you control. If you do, put twice that many +1/+1 counters on this creature.";
const SPIDER: &str = "Whenever Sensational Spider-Man attacks, tap target creature defending player controls and put a stun counter on it. Then you may remove up to three stun counters from among all permanents. Draw cards equal to the number of stun counters removed this way.";

fn row(object_id: ObjectId, counter_type: CounterType, count: u32) -> CounterCostChoice {
    CounterCostChoice {
        object_id,
        counter_type,
        count,
    }
}

fn answer(response: CounterRemovalResponse) -> GameAction {
    GameAction::ChooseCountersToRemove { response }
}

fn remove(rows: Vec<CounterCostChoice>) -> GameAction {
    answer(CounterRemovalResponse::Remove(rows))
}

fn counters(runner: &GameRunner, object: ObjectId, kind: CounterType) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&kind)
        .copied()
        .unwrap_or(0)
}

fn removal_prompt(runner: &GameRunner) -> (&[CounterRemovalBudget], Option<u32>) {
    let WaitingFor::RemoveCountersChoice {
        player: P0,
        available,
        max_total,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected P0's distribution prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    (available, *max_total)
}

fn resolve_one(runner: &mut GameRunner) {
    assert!(
        !runner.state().stack.is_empty(),
        "expected a committed spell or trigger"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    runner
        .act(GameAction::PassPriority)
        .expect("active player passes");
    runner
        .act(GameAction::PassPriority)
        .expect("nonactive player passes");
}

fn assert_finished(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

// CR 708.5 + CR 708.6: the opponent can distinguish both permanents without
// looking at either printed face.
#[test]
fn eventide_shadow_distinguishes_opponents_face_down_permanents() {
    use crate::support::shared_card_db;
    use engine::game::scenario_db::GameScenarioDbExt;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Plains"; 3]);
    scenario.with_library_top(P1, &["Forest"; 3]);
    scenario.add_real_card(
        P0,
        "Vedalken Orrery",
        Zone::Battlefield,
        shared_card_db().expect("printed card fixture"),
    );
    let second = scenario.add_land_to_library_top(P1, "Forest").id();
    let first = scenario.add_land_to_library_top(P1, "Island").id();
    let ambush = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Ethereal Ambush",
            true,
            "Manifest the top two cards of your library.",
        )
        .id();
    let eventide = scenario
        .add_spell_to_hand_from_oracle(P0, "Eventide's Shadow", false, EVENTIDE)
        .id();
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).expect("pass to P1");
    runner.cast(ambush).commit();
    resolve_one(&mut runner);
    for id in [first, second] {
        let object = runner.state_mut().objects.get_mut(&id).unwrap();
        assert_eq!((object.controller, object.zone), (P1, Zone::Battlefield));
        assert!(object.face_down && object.back_face.is_some());
        object
            .counters_mut(Reader::Outside)
            .insert(CounterType::Plus1Plus1, 1);
    }
    runner.advance_to_phase(Phase::End);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (first, AttackTarget::Player(P0)),
            (second, AttackTarget::Player(P0)),
        ])
        .expect("both manifested permanents attack");
    assert_eq!(runner.state().phase, Phase::DeclareAttackers);
    assert!(runner.state().objects[&first].tapped && runner.state().objects[&second].tapped);
    runner
        .act(GameAction::PassPriority)
        .expect("give the defending player priority");
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("eventide-face-down".into()),
    )
    .unwrap();
    runner.cast(eventide).commit();
    resolve_one(&mut runner);
    assert_eq!(removal_prompt(&runner).0.len(), 2);

    let filtered = filter_state_for_viewer(runner.state(), P0);
    let view = derive_viewer_interaction(runner.state(), &filtered, P0);
    let [opportunity] = view.opportunities.as_slice() else {
        panic!("expected one removal opportunity");
    };
    let InteractionOpportunityResponse::Schema {
        spec:
            InteractionResponseSpec::AssignAmounts {
                min_total: 0,
                decline_choice: None,
                ..
            },
        candidates,
    } = &opportunity.response
    else {
        panic!("Eventide requires an election, with zero allowed");
    };
    assert_eq!(candidates.len(), 2);
    let [first_choice, second_choice] = [first, second].map(|id| {
        let object = &filtered.objects[&id];
        assert!(object.face_down && object.back_face.is_none() && object.printed_ref.is_none());
        assert_eq!(object.name, engine::game::visibility::HIDDEN_CARD_NAME);
        let reference = id.0.to_string();
        let choice = candidates
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(
                        surface,
                        InteractionPresentationSurface::Object {
                            role: InteractionRoleCode::Source,
                            reference: candidate,
                            name: None,
                            zone: Some(InteractionZoneCode::Battlefield),
                            controller: Some(1),
                            tapped: Some(true),
                            ..
                        } if candidate == &reference
                    )
                })
            })
            .expect("the public board reference and tap state identify the row");
        choice.id.clone()
    });
    assert_ne!(first_choice, second_choice);
    submit_interaction(
        runner.state_mut(),
        P0,
        InteractionSubmission {
            interaction_id: opportunity.interaction_id.clone(),
            response: InteractionResponse::AssignAmounts {
                assignments: vec![AmountAssignment {
                    choice_id: first_choice,
                    amount: 1,
                }],
            },
        },
    )
    .expect("remove from the selected attacker through its public row");

    assert_finished(&runner);
    assert_eq!(counters(&runner, first, CounterType::Plus1Plus1), 0);
    assert_eq!(counters(&runner, second, CounterType::Plus1Plus1), 1);
}

struct EventideRun {
    runner: GameRunner,
    bearer: ObjectId,
    walker: ObjectId,
    stunned: ObjectId,
}

fn eventide_run(library: &[&str], thief: bool, pause: bool) -> EventideRun {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, library);
    scenario.with_library_top(P1, &["Island"; 6]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Eventide's Shadow", false, EVENTIDE)
        .id();
    let bearer = scenario
        .add_creature(P0, "Bearer", 2, 2)
        .with_plus_counters(2)
        .id();
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Walker", "Jace", 3, "")
        .id();
    let stunned = scenario.add_creature(P1, "Stunned", 2, 2).id();
    scenario.with_counter(stunned, CounterType::Stun, 2);
    if thief {
        scenario.add_creature_from_oracle(P1, "Notion Thief", 3, 1, THIEF);
    }
    if pause {
        scenario
            .add_enchantment_from_oracle(P0, "Optional removal replacement", "")
            .with_replacement_definition(
                ReplacementDefinition::new(ReplacementEvent::RemoveCounter)
                    .mode(ReplacementMode::Optional { decline: None }),
            );
    }
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    resolve_one(&mut runner);
    let (budgets, cap) = removal_prompt(&runner);
    assert_eq!(cap, None);
    assert_eq!(budgets.len(), 3);
    for (object, kind, count) in [
        (bearer, CounterType::Plus1Plus1, 2),
        (walker, CounterType::Loyalty, 3),
        (stunned, CounterType::Stun, 2),
    ] {
        assert!(
            budgets
                .iter()
                .any(|budget| budget.object_id == object
                    && budget.counters == [(kind.clone(), count)])
        );
    }
    EventideRun {
        runner,
        bearer,
        walker,
        stunned,
    }
}

// CR 608.2h + CR 614.6: replacing the draws leaves the shared removal amount intact.
#[test]
fn eventide_shadow_shared_amount_survives_notion_thief() {
    let EventideRun {
        mut runner,
        bearer,
        walker,
        stunned,
    } = eventide_run(&["Forest"; 6], true, false);
    runner
        .act(remove(vec![
            row(bearer, CounterType::Plus1Plus1, 1),
            row(walker, CounterType::Loyalty, 2),
            row(stunned, CounterType::Stun, 1),
        ]))
        .expect("distribute across three permanents");
    assert_finished(&runner);
    assert_eq!(runner.state().players[0].hand.len(), 0);
    assert_eq!(runner.state().players[0].library.len(), 6);
    assert_eq!(runner.state().players[1].hand.len(), 4);
    assert_eq!(runner.state().players[0].life, 16);
    assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 1);
    assert_eq!(counters(&runner, walker, CounterType::Loyalty), 1);
    assert_eq!(counters(&runner, stunned, CounterType::Stun), 1);
}

#[test]
fn eventide_shadow_accepts_zero_after_rejecting_invalid_rows() {
    let EventideRun {
        mut runner,
        bearer,
        walker,
        stunned,
    } = eventide_run(&["Forest"; 6], false, false);
    let prompt = runner.state().waiting_for.clone();
    for rows in [
        vec![row(ObjectId(u64::MAX), CounterType::Stun, 1)],
        vec![row(bearer, CounterType::Stun, 1)],
        vec![row(bearer, CounterType::Plus1Plus1, 0)],
        vec![row(bearer, CounterType::Plus1Plus1, 3)],
        vec![
            row(bearer, CounterType::Plus1Plus1, 1),
            row(bearer, CounterType::Plus1Plus1, 1),
        ],
    ] {
        assert!(runner.act(remove(rows)).is_err());
        assert_eq!(runner.state().waiting_for, prompt);
        assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 2);
        assert_eq!(counters(&runner, walker, CounterType::Loyalty), 3);
        assert_eq!(counters(&runner, stunned, CounterType::Stun), 2);
    }
    assert!(runner.act(answer(CounterRemovalResponse::Decline)).is_err());
    runner.act(remove(vec![])).expect("elect zero");
    assert_finished(&runner);
    assert_eq!(runner.state().players[0].hand.len(), 0);
    assert_eq!(runner.state().players[0].life, 20);
}

#[test]
fn eventide_shadow_loses_full_life_with_short_library_and_loses_game() {
    let EventideRun {
        mut runner, bearer, ..
    } = eventide_run(&["Forest"], false, false);
    let result = runner
        .act(remove(vec![row(bearer, CounterType::Plus1Plus1, 2)]))
        .expect("remove two");
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
            .count(),
        1
    );
    assert_eq!(runner.state().players[0].life, 18);
    // CR 704.5b: the failed draw is checked after both instructions resolve.
    assert!(result.events.iter().any(|event| matches!(
        event, GameEvent::PlayerLost { player_id: P0, reasons } if reasons.contains(&LossReason::DrewFromEmptyLibrary)
    )));
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::GameOver { winner: Some(P1) }
    );
}

#[test]
fn eventide_shadow_amount_does_not_leak_into_a_second_cast() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"; 6]);
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Eventide's Shadow", false, EVENTIDE)
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Eventide's Shadow", false, EVENTIDE)
        .id();
    let bearer = scenario
        .add_creature(P0, "Bearer", 2, 2)
        .with_plus_counters(3)
        .id();
    let mut runner = scenario.build();
    runner.cast(first).commit();
    resolve_one(&mut runner);
    removal_prompt(&runner);
    runner
        .act(remove(vec![row(bearer, CounterType::Plus1Plus1, 2)]))
        .expect("remove two");
    assert_finished(&runner);
    assert_eq!(runner.state().players[0].life, 18);
    assert_eq!(runner.state().players[0].hand.len(), 3);

    runner.cast(second).commit();
    resolve_one(&mut runner);
    removal_prompt(&runner);
    runner
        .act(remove(vec![]))
        .expect("elect zero on the second cast");
    assert_finished(&runner);
    assert_eq!(runner.state().players[0].life, 18);
    assert_eq!(runner.state().players[0].hand.len(), 2);
    assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 1);
}

#[test]
fn eventide_shadow_shared_amount_survives_a_saved_replacement_pause() {
    let EventideRun {
        mut runner, bearer, ..
    } = eventide_run(&["Forest"; 6], false, true);
    runner
        .act(remove(vec![row(bearer, CounterType::Plus1Plus1, 2)]))
        .expect("removal proposes its replacement");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 2);
    assert_eq!(runner.state().players[0].hand.len(), 0);
    assert_eq!(runner.state().players[0].life, 20);
    let producer = runner
        .state()
        .active_counter_removals()
        .and_then(|queue| queue.result_producer)
        .expect("paused removal retains its occurrence and producer");
    let mut paused = runner.state().clone();
    // Stage a smaller removal event while preserving the original queue request.
    let pending = paused
        .pending_replacement
        .as_mut()
        .expect("replacement choice retains the proposed event");
    let ProposedEvent::RemoveCounter { count, .. } = &mut pending.proposed else {
        panic!("expected a pending counter removal");
    };
    assert_eq!(*count, 2);
    *count = 1;
    let saved = serde_json::to_value(ResolutionStateWire::from_game_state(paused)).unwrap();
    let wire: ResolutionStateWire = serde_json::from_value(saved).unwrap();
    let mut runner = GameRunner::from_state(wire.into_game_state());
    let queue = runner
        .state()
        .active_counter_removals()
        .expect("restored removal retains its queue");
    assert_eq!(queue.result_producer, Some(producer));
    assert_eq!(queue.total, 2);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("resume removal");
    assert_finished(&runner);
    assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 1);
    assert_eq!(
        (
            runner.state().players[0].hand.len(),
            runner.state().players[0].life
        ),
        (1, 19),
        "both conjuncts must read the settled total"
    );
}

fn lizrog_run(eligible: bool, bounce: bool) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_creature_to_hand_from_oracle(P0, "Galloping Lizrog", 3, 3, LIZROG)
        .id();
    let bearer = scenario
        .add_creature(P0, "Bearer", 2, 2)
        .with_plus_counters(if eligible { 3 } else { 0 })
        .id();
    let opposing = scenario
        .add_creature(P1, "Opposing bearer", 2, 2)
        .with_plus_counters(3)
        .id();
    let bounce_spell = bounce.then(|| {
        scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Unsummon",
                true,
                "Return target creature to its owner's hand.",
            )
            .id()
    });
    let mut runner = scenario.build();
    runner.cast(spell).commit();
    resolve_one(&mut runner);
    let lizrog = runner
        .state()
        .objects
        .values()
        .find(|obj| obj.name == "Galloping Lizrog" && obj.zone == Zone::Battlefield)
        .expect("Lizrog entered")
        .id;
    if let Some(bounce_spell) = bounce_spell {
        runner.cast(bounce_spell).target_object(lizrog).commit();
        resolve_one(&mut runner);
        assert!(!runner
            .state()
            .objects
            .values()
            .any(|obj| obj.name == "Galloping Lizrog" && obj.zone == Zone::Battlefield));
    }
    resolve_one(&mut runner);
    let (budgets, cap) = removal_prompt(&runner);
    assert_eq!(cap, None);
    let sources: Vec<_> = budgets.iter().map(|budget| budget.object_id).collect();
    assert_eq!(sources, if eligible { vec![bearer] } else { vec![] });
    (runner, lizrog, bearer, opposing)
}

#[test]
fn raw_and_opaque_decline_follow_the_published_removal_policy() {
    let mut published_decline = None;
    for policy in [AnswerOptionality::Optional, AnswerOptionality::Mandatory] {
        let (mut runner, _, _, _) = lizrog_run(true, false);
        let WaitingFor::RemoveCountersChoice { optionality, .. } =
            &mut runner.state_mut().waiting_for
        else {
            panic!("expected Lizrog's counter removal prompt");
        };
        assert_eq!(*optionality, AnswerOptionality::Optional);
        // Vary the published policy while keeping the optional effect payload.
        *optionality = policy;
        bind_interaction_authority(
            runner.state_mut(),
            InteractionSessionId("lizrog-removal-policy".into()),
        )
        .unwrap();
        let filtered = filter_state_for_viewer(runner.state(), P0);
        let view = derive_viewer_interaction(runner.state(), &filtered, P0);
        let [opportunity] = view.opportunities.as_slice() else {
            panic!("expected one removal opportunity");
        };
        let InteractionOpportunityResponse::Schema {
            spec: InteractionResponseSpec::AssignAmounts { decline_choice, .. },
            ..
        } = &opportunity.response
        else {
            panic!("expected an amount assignment");
        };
        let mut opaque_state = runner.state().clone();
        let offer_decline = policy == AnswerOptionality::Optional;
        assert_eq!(decline_choice.is_some(), offer_decline);
        assert_eq!(
            runner.act(answer(CounterRemovalResponse::Decline)).is_ok(),
            offer_decline
        );
        if let Some(choice_id) = decline_choice {
            published_decline = Some(choice_id.clone());
        }
        let opaque_decline = submit_interaction(
            &mut opaque_state,
            P0,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response: InteractionResponse::Choose {
                    choice_id: published_decline.clone().expect("optional decline choice"),
                },
            },
        );
        assert_eq!(opaque_decline.is_ok(), offer_decline);
        if offer_decline {
            assert_finished(&runner);
        }
        assert_eq!(opaque_state.waiting_for, runner.state().waiting_for);
    }
}

// CR 107.1c + CR 118.12: elected zero pays the optional cost and reaches the rider.
#[test]
fn galloping_lizrog_distinguishes_decline_elected_zero_and_three() {
    for (eligible, elect, amount) in [
        (true, false, 0),
        (true, true, 0),
        (false, true, 0),
        (true, true, 3),
    ] {
        let (mut runner, lizrog, bearer, opposing) = lizrog_run(eligible, false);
        let prompt = runner.state().waiting_for.clone();
        assert!(matches!(
            prompt,
            WaitingFor::RemoveCountersChoice {
                optionality: AnswerOptionality::Optional,
                ..
            }
        ));
        assert!(runner
            .act(remove(vec![row(opposing, CounterType::Plus1Plus1, 1)]))
            .is_err());
        assert_eq!(runner.state().waiting_for, prompt);
        bind_interaction_authority(
            runner.state_mut(),
            InteractionSessionId("lizrog-removal".into()),
        )
        .unwrap();
        let filtered = filter_state_for_viewer(runner.state(), P0);
        let view = derive_viewer_interaction(runner.state(), &filtered, P0);
        let [opportunity] = view.opportunities.as_slice() else {
            panic!("expected one removal opportunity");
        };
        let InteractionOpportunityResponse::Schema {
            spec:
                InteractionResponseSpec::AssignAmounts {
                    decline_choice: Some(decline),
                    ..
                },
            candidates,
        } = &opportunity.response
        else {
            panic!("Lizrog publishes a separate decline choice");
        };
        let response = if elect {
            let assignments = if amount == 0 {
                vec![]
            } else {
                let [candidate] = candidates.as_slice() else {
                    panic!("expected the eligible bearer's removal row");
                };
                vec![AmountAssignment {
                    choice_id: candidate.id.clone(),
                    amount,
                }]
            };
            InteractionResponse::AssignAmounts { assignments }
        } else {
            InteractionResponse::Choose {
                choice_id: decline.clone(),
            }
        };
        let result = submit_interaction(
            runner.state_mut(),
            P0,
            InteractionSubmission {
                interaction_id: opportunity.interaction_id.clone(),
                response,
            },
        )
        .expect("answer Lizrog's single payment prompt")
        .result;
        assert_finished(&runner);
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event, GameEvent::EffectResolved { kind: EffectKind::PutCounter, source_id, .. }
                        if *source_id == lizrog
                ))
                .count(),
            usize::from(elect),
            "payment determines whether the rider resolves"
        );
        assert_eq!(
            counters(&runner, lizrog, CounterType::Plus1Plus1),
            amount * 2
        );
        assert_eq!(counters(&runner, opposing, CounterType::Plus1Plus1), 3);
        assert_eq!(
            counters(&runner, bearer, CounterType::Plus1Plus1),
            if eligible { 3 - amount } else { 0 }
        );
    }
}

// CR 113.7a: the trigger still offers its payment after the source leaves.
#[test]
fn galloping_lizrog_removed_source_still_offers_payment() {
    let (mut runner, _, bearer, _) = lizrog_run(true, true);
    runner
        .act(remove(vec![row(bearer, CounterType::Plus1Plus1, 3)]))
        .expect("remove counters with Lizrog gone");
    assert_finished(&runner);
    assert_eq!(counters(&runner, bearer, CounterType::Plus1Plus1), 0);
}

fn spider_run() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Island"; 6]);
    let spider = scenario
        .add_creature_from_oracle(P0, "Sensational Spider-Man", 3, 3, SPIDER)
        .id();
    let target = scenario.add_creature(P1, "Defender", 2, 2).id();
    let other_defender = scenario.add_creature(P1, "Other defender", 2, 2).id();
    let untargeted = scenario
        .add_artifact_from_oracle(P0, "Stunned artifact", "")
        .id();
    scenario.with_counter(untargeted, CounterType::Stun, 3);
    let mut runner = scenario.build();
    runner
        .act(GameAction::PassPriority)
        .expect("active player passes main phase");
    runner
        .act(GameAction::PassPriority)
        .expect("nonactive player passes main phase");
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    runner
        .declare_attackers(&[(spider, AttackTarget::Player(P1))])
        .expect("Spider-Man attacks");
    // CR 603.3d: only the first instruction declares a target on the stack.
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!("expected opening target: {:?}", runner.state().waiting_for);
    };
    assert_eq!(target_slots.len(), 1);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&TargetRef::Object(target)));
    assert!(legal.contains(&TargetRef::Object(other_defender)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("choose the single opening target");
    resolve_one(&mut runner);
    let (budgets, cap) = removal_prompt(&runner);
    assert_eq!(cap, Some(3));
    assert_eq!(budgets.len(), 2);
    assert!(budgets
        .iter()
        .any(|budget| budget.object_id == target && budget.counters == [(CounterType::Stun, 1)]));
    assert!(budgets.iter().any(
        |budget| budget.object_id == untargeted && budget.counters == [(CounterType::Stun, 3)]
    ));
    assert!(runner.state().objects[&target].tapped);
    (runner, target, untargeted)
}

#[test]
fn sensational_spider_man_removes_just_placed_counter_and_enforces_cap() {
    let (mut runner, target, untargeted) = spider_run();
    let prompt = runner.state().waiting_for.clone();
    assert!(runner
        .act(remove(vec![
            row(target, CounterType::Stun, 1),
            row(untargeted, CounterType::Stun, 3)
        ]))
        .is_err());
    assert_eq!(runner.state().waiting_for, prompt);
    assert_eq!(counters(&runner, target, CounterType::Stun), 1);
    assert_eq!(counters(&runner, untargeted, CounterType::Stun), 3);
    runner
        .act(remove(vec![
            row(target, CounterType::Stun, 1),
            row(untargeted, CounterType::Stun, 2),
        ]))
        .expect("remove three stun counters");
    assert_finished(&runner);
    assert_eq!(counters(&runner, target, CounterType::Stun), 0);
    assert_eq!(counters(&runner, untargeted, CounterType::Stun), 1);
    assert_eq!(runner.state().players[0].hand.len(), 3);
}

#[test]
fn sensational_spider_man_declines_and_draws_zero() {
    let (mut runner, target, untargeted) = spider_run();
    runner
        .act(answer(CounterRemovalResponse::Decline))
        .expect("decline removal");
    assert_finished(&runner);
    assert_eq!(counters(&runner, target, CounterType::Stun), 1);
    assert_eq!(counters(&runner, untargeted, CounterType::Stun), 3);
    assert_eq!(runner.state().players[0].hand.len(), 0);
}

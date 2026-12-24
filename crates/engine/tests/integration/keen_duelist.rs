use crate::support::shared_card_db;
use engine::ai_support::legal_actions_full;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::player_has_hexproof;
use engine::game::{filter_events_for_viewer, filter_state_for_viewer};
use engine::parser::oracle::{parse_oracle_text, ParsedAbilities};
use engine::types::ability::{
    ControllerRef, Effect, IllegalTargetsDisposition, LibraryInstructionActor, ObjectScope,
    PlayerFilter, QuantityExpr, QuantityRef, TargetFilter, TargetRef, TypedFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const KEEN_DUELIST_ORACLE: &str = "At the beginning of your upkeep, you and target opponent each reveal the top card of your library. You each lose life equal to the mana value of the card revealed by the other player. You each put the card you revealed into your hand.";

fn parse_keen_duelist() -> ParsedAbilities {
    parse_oracle_text(
        KEEN_DUELIST_ORACLE,
        "Keen Duelist",
        &[],
        &["Creature".to_string()],
        &["Human".to_string(), "Wizard".to_string()],
    )
}

#[test]
fn keen_duelist_binds_both_consumers_to_the_declared_pair() {
    let parsed = parse_keen_duelist();
    let root = parsed.triggers[0]
        .execute
        .as_ref()
        .expect("Keen Duelist’s upkeep trigger has an execute chain");
    assert!(
        root.multi_target.is_none(),
        "Keen Duelist announces one opponent target"
    );
    assert_eq!(
        *root.effect,
        Effect::TargetOnly {
            target: TargetFilter::Typed(TypedFilter::default().controller(ControllerRef::Opponent)),
        },
        "the head declares the targeted opponent"
    );
    let reveal = root.sub_ability.as_deref().expect("the coordinated reveal");
    assert!(
        matches!(&*reveal.effect, Effect::RevealTop { .. }),
        "the body reveals, got {:?}",
        reveal.effect
    );
    assert_eq!(
        reveal.player_scope,
        Some(PlayerFilter::AnyOf {
            filters: vec![PlayerFilter::Controller, PlayerFilter::TargetPlayer],
        }),
        "exactly the caster and the targeted opponent reveal"
    );
    let loss = reveal.sub_ability.as_deref().expect("the crosswise loss");
    assert_eq!(loss.player_scope, reveal.player_scope);
    assert!(matches!(
        *loss.effect,
        Effect::LoseLife {
            amount: QuantityExpr::Ref {
                qty: QuantityRef::ObjectManaValue {
                    scope: ObjectScope::OtherRevealedCard
                }
            },
            target: Some(TargetFilter::ScopedPlayer),
        }
    ));
    let delivery = loss.sub_ability.as_deref().expect("the hand move");
    assert_eq!(delivery.player_scope, reveal.player_scope);
    assert!(matches!(
        *delivery.effect,
        Effect::ChangeZone {
            actor: LibraryInstructionActor::Player {
                player: TargetFilter::ScopedPlayer,
            },
            origin: Some(Zone::Library),
            destination: Zone::Hand,
            target: TargetFilter::ParentTarget,
            ..
        }
    ));
    assert!(delivery.sub_ability.is_none());
}

fn setup_with_response(
    empty_library: Option<PlayerId>,
    response: Option<&str>,
) -> (GameRunner, [Option<ObjectId>; 3], Option<ObjectId>) {
    let db = shared_card_db().expect("the committed integration card database");
    let mut scenario = GameScenario::new_n_player(3, 312);
    scenario.at_phase(Phase::End);
    let duelist = scenario.add_real_card(P0, "Keen Duelist", Zone::Battlefield, db);
    let cards = [
        (P0, "Cancel", 3),
        (P1, "Mulldrifter", 5),
        (P2, "Lightning Bolt", 1),
    ];
    let tops = cards.map(|(player, name, _)| {
        (empty_library != Some(player))
            .then(|| scenario.add_real_card(player, name, Zone::Library, db))
    });
    let response = response.map(|name| {
        for _ in 0..2 {
            scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
        }
        scenario.add_real_card(P1, name, Zone::Hand, db)
    });
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    for ((player, _, mana_value), top) in cards.into_iter().zip(tops) {
        if let Some(top) = top {
            assert_eq!(runner.state().library_of(player).front(), Some(&top));
            assert_eq!(
                runner.state().objects[&top].mana_cost.mana_value(),
                mana_value
            );
        } else {
            assert!(runner.state().library_of(player).is_empty());
        }
    }

    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };
    let phase_events = runner.advance_to_phase_collecting_events(Phase::Upkeep);
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Keen Duelist's upkeep targeting prompt: phase={:?}, waiting={:?}, stack={}, events={phase_events:?}, trigger_count={}",
            runner.state().phase,
            runner.state().waiting_for,
            runner.state().stack.len(),
            runner.state().objects[&duelist].trigger_definitions.len()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(*source_id, Some(duelist));
    assert_eq!(target_slots.len(), 1);
    let targets = &target_slots[0].legal_targets;
    assert_eq!(targets.len(), 2);
    assert!(targets.contains(&TargetRef::Player(P1)));
    assert!(targets.contains(&TargetRef::Player(P2)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("choose the opponent");
    assert_eq!(runner.state().stack.len(), 1);
    (runner, tops, response)
}

fn setup(empty_library: Option<PlayerId>) -> (GameRunner, [Option<ObjectId>; 3]) {
    let (runner, tops, _) = setup_with_response(empty_library, None);
    (runner, tops)
}

fn finish_upkeep_trigger(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..3 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(runner.pass_holding_team().expect("pass upkeep priority"));
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().phase, Phase::Upkeep);
    events
}

#[test]
fn keen_duelist_resolves_reveals_then_crosswise_losses_then_hand_moves() {
    let (mut runner, [Some(own), Some(opponent), Some(bystander)]) = setup(None) else {
        panic!("all three libraries should have a top card");
    };
    let before = [P0, P1, P2].map(|pid| runner.life(pid));
    // CR 701.20a: the library cards are hidden from the bystander until revealed.
    let before_view = filter_state_for_viewer(runner.state(), P2);
    for id in [own, opponent] {
        assert!(before_view
            .objects
            .get(&id)
            .is_none_or(|card| !card.display_visible_to_viewer));
    }
    let events = finish_upkeep_trigger(&mut runner);
    let public_events = filter_events_for_viewer(&events, runner.state(), P2);
    let public_reveals: Vec<_> = public_events
        .iter()
        .filter_map(|event| match event {
            GameEvent::CardsRevealed {
                player,
                card_ids,
                card_names,
                ..
            } => Some((*player, card_ids.as_slice(), card_names.as_slice())),
            _ => None,
        })
        .collect();
    assert_eq!(
        public_reveals,
        [
            (P0, &[own][..], &["Cancel".to_string()][..]),
            (P1, &[opponent][..], &["Mulldrifter".to_string()][..])
        ]
    );
    assert_eq!(
        [P0, P1, P2].map(|pid| runner.life(pid)),
        [before[0] - 5, before[1] - 3, before[2]]
    );
    let relevant = events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CardsRevealed { .. }
                    | GameEvent::LifeChanged { .. }
                    | GameEvent::ZoneChanged { to: Zone::Hand, .. }
            )
        })
        .collect::<Vec<_>>();
    assert!(
        matches!(relevant.as_slice(), [
        GameEvent::CardsRevealed { player: P0, card_ids: own_reveal, .. },
        GameEvent::CardsRevealed { player: P1, card_ids: opponent_reveal, .. },
        GameEvent::LifeChanged { player_id: P0, amount: -5, .. },
        GameEvent::LifeChanged { player_id: P1, amount: -3, .. },
        GameEvent::ZoneChanged { object_id: own_move, from: Some(Zone::Library), to: Zone::Hand, .. },
        GameEvent::ZoneChanged { object_id: opponent_move, from: Some(Zone::Library), to: Zone::Hand, .. },
    ] if own_reveal == &[own] && opponent_reveal == &[opponent] && *own_move == own && *opponent_move == opponent),
        "unexpected instruction order or participants: {relevant:?}"
    );
    assert!(runner.state().players[0].hand.contains(&own));
    assert!(runner.state().players[1].hand.contains(&opponent));
    assert!(runner
        .state()
        .library_of(P2)
        .iter()
        .copied()
        .eq([bystander]));
}

#[test]
fn keen_duelist_either_library_can_be_empty() {
    for (empty, revealer, revealed_value) in [(P0, P1, 5), (P1, P0, 3)] {
        let (mut runner, tops) = setup(Some(empty));
        let card = tops[usize::from(revealer.0)].expect("the other library is populated");
        let before = [P0, P1, P2].map(|pid| runner.life(pid));
        let events = finish_upkeep_trigger(&mut runner);
        let reveals = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids.as_slice())),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(reveals, vec![(revealer, [card].as_slice())]);
        assert_eq!(
            runner.life(empty),
            before[usize::from(empty.0)] - revealed_value
        );
        assert_eq!(runner.life(revealer), before[usize::from(revealer.0)]);
        assert_eq!(runner.life(P2), before[2]);
        assert!(runner.state().players[usize::from(revealer.0)]
            .hand
            .contains(&card));
        assert!(runner.state().players[usize::from(empty.0)].hand.is_empty());
    }
}

fn terminal_outcomes(events: &[GameEvent], entry: ObjectId) -> Vec<StackResolutionOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if *object_id == entry => {
                Some(*outcome)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn keen_duelist_only_illegal_target_stops_the_trigger() {
    let (mut runner, [Some(own), Some(opponent), Some(bystander)], Some(plating)) =
        setup_with_response(None, Some("Lazotep Plating"))
    else {
        panic!("expected all three tops and the response spell");
    };
    let entry = runner.state().stack.back().unwrap().id;
    let before = [P0, P1, P2].map(|pid| runner.life(pid));
    assert!(!player_has_hexproof(runner.state(), P1));

    for _ in 0..3 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ) {
            break;
        }
        runner
            .pass_holding_team()
            .expect("pass priority to the opponent");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let (_, _, actions) = legal_actions_full(runner.state());
    let mana_actions: Vec<_> = actions
        .into_values()
        .flatten()
        .filter(|action| matches!(action, GameAction::TapLandForMana { .. }))
        .collect();
    assert_eq!(mana_actions.len(), 2, "P1 can tap both Islands");
    for action in mana_actions {
        runner
            .act(action)
            .expect("produce blue mana from an Island");
    }
    assert_eq!(
        runner
            .cast(plating)
            .commit()
            .state()
            .stack
            .back()
            .unwrap()
            .id,
        plating
    );
    let mut response_events = Vec::new();
    for _ in 0..3 {
        if runner.state().stack.len() == 1 {
            break;
        }
        response_events.extend(runner.pass_holding_team().expect("resolve Lazotep Plating"));
    }
    assert_eq!(
        terminal_outcomes(&response_events, plating),
        [StackResolutionOutcome::Resolved]
    );
    assert_eq!(runner.state().stack.back().unwrap().id, entry);
    assert!(player_has_hexproof(runner.state(), P1));

    // CR 608.2b: test-only control bypasses fizzling while retaining hexproof
    // and target validation. Effect-level no-ops cannot satisfy the outcome check.
    let mut bypass = GameRunner::from_state(runner.state().clone());
    bypass
        .state_mut()
        .stack
        .back_mut()
        .unwrap()
        .ability_mut()
        .unwrap()
        .illegal_targets_disposition = IllegalTargetsDisposition::StillResolves;
    let bypass_events = finish_upkeep_trigger(&mut bypass);
    assert_eq!(
        terminal_outcomes(&bypass_events, entry),
        [StackResolutionOutcome::Resolved]
    );

    let events = finish_upkeep_trigger(&mut runner);
    assert_eq!(
        terminal_outcomes(&events, entry),
        [StackResolutionOutcome::AllTargetsIllegal]
    );
    assert!(!events.iter().any(|event| matches!(
        event,
        GameEvent::CardsRevealed { .. }
            | GameEvent::LifeChanged { .. }
            | GameEvent::ZoneChanged { to: Zone::Hand, .. }
    )));
    assert_eq!([P0, P1, P2].map(|pid| runner.life(pid)), before);
    for (player, top) in [(P0, own), (P1, opponent), (P2, bystander)] {
        assert!(runner.state().library_of(player).iter().copied().eq([top]));
        assert!(runner.state().players[usize::from(player.0)]
            .hand
            .is_empty());
    }
}

#[test]
fn keen_duelist_waits_for_the_commander_replacement_before_either_move() {
    use engine::types::format::FormatConfig;
    use engine::types::game_state::{ReplacementChoiceKind, StackEntryKind};

    let db = shared_card_db().expect("the committed integration card database");
    for (index, destination) in [(0, Zone::Command), (1, Zone::Hand)] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 312);
        scenario.at_phase(Phase::PostCombatMain);
        let duelist = scenario.add_real_card(P0, "Keen Duelist", Zone::Battlefield, db);
        let swamp = scenario.add_real_card(P0, "Swamp", Zone::Library, db);
        let baral = scenario
            .add_creature_to_hand_from_oracle(
                P1,
                "Baral, Chief of Compliance",
                1,
                3,
                "Instant and sorcery spells you cast cost {1} less to cast.\nWhenever a spell or ability you control counters a spell, you may draw a card. If you do, discard a card.",
            )
            .as_legendary()
            .with_subtypes(vec!["Human", "Wizard"])
            .with_mana_cost(engine::types::mana::parse_mtgjson_mana_cost("{1}{U}"))
            .id();
        scenario.with_commander(baral);
        let time_ebb = scenario.add_real_card(P1, "Time Ebb", Zone::Hand, db);
        for _ in 0..5 {
            scenario.add_real_card(P1, "Island", Zone::Battlefield, db);
        }
        let mut runner = scenario.build();
        engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

        runner
            .cast(baral)
            .resolve()
            .assert_zone(&[baral], Zone::Battlefield);
        runner.cast(time_ebb).target_objects(&[baral]).resolve();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P1,
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            }
        ));
        runner
            .act(GameAction::ChooseReplacement { index: 1 })
            .unwrap();
        assert_eq!(runner.state().library_of(P1).front(), Some(&baral));

        // Start from the end of P1's turn with Baral still on top. The phase
        // driver enters P0's upkeep and dispatches the printed trigger.
        runner.advance_to_phase_collecting_events(Phase::End);
        runner.advance_to_phase_collecting_events(Phase::Upkeep);
        assert_eq!(runner.state().phase, Phase::Upkeep);
        assert_eq!(runner.state().active_player, P0);
        let trigger = runner
            .state()
            .stack
            .back()
            .expect("upkeep trigger on the stack");
        assert!(
            matches!(
                &trigger.kind,
                StackEntryKind::TriggeredAbility { source_id, ability, .. }
                    if *source_id == duelist && ability.targets == [TargetRef::Player(P1)]
            ),
            "the only opponent is automatically targeted: {:?}",
            trigger.kind
        );

        let mut events = Vec::new();
        for _ in 0..2 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            events.extend(runner.pass_holding_team().unwrap());
        }
        // CR 608.2f + CR 903.9b: the opponent makes their replacement choice
        // before either card leaves the library.
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice {
                player: P1,
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            }
        ));
        assert_eq!(runner.state().library_of(P0).front(), Some(&swamp));
        assert_eq!(runner.state().library_of(P1).front(), Some(&baral));

        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().players[0].hand.contains(&swamp));
        assert_eq!(runner.state().objects[&baral].zone, destination);

        for (object, expected) in [(swamp, Zone::Hand), (baral, destination)] {
            let destinations = events
                .iter()
                .filter_map(|event| match event {
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Library),
                        to,
                        ..
                    } if *object_id == object => Some(*to),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(destinations, [expected], "each revealed card moves once");
        }
    }
}

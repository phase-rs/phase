use engine::game::derived_views::ClientGameStateRef;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{
    CastPaymentMode, PendingScopedLibrarySearch, ScopedLibrarySearchPhase, ShardChoice,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const ORACLE: &str = "When this creature enters, each player may discard a card. Each player who discarded a card this way may search their library for a basic land card, reveal it, put it into their hand, then shuffle.";

fn assert_discard_prompt(runner: &GameRunner, player: PlayerId, card: ObjectId) {
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::DiscardChoice {
            player: chooser, cards, count: 1, up_to: true, ..
        } if *chooser == player && cards == &[card]),
        "expected optional discard by {player:?}, got {:?}",
        runner.state().waiting_for
    );
}

#[test]
fn relative_discard_this_way_drives_borderland_private_discard_and_search() {
    for second_search in [true, false] {
        let mut scenario = GameScenario::new_n_player(3, 56);
        scenario.at_phase(Phase::PreCombatMain);
        let explorer = add_explorer(&mut scenario);
        let p0_discard = scenario.add_land_to_hand(P0, "Swamp").id();
        let p1_discard = scenario.add_land_to_hand(P1, "Mountain").id();
        let p2_decline = scenario.add_land_to_hand(P2, "Plains").id();
        let p0_land = scenario.add_land_to_library_top(P0, "Forest").id();
        let p1_land = scenario.add_land_to_library_top(P1, "Island").id();
        let p2_land = scenario.add_land_to_library_top(P2, "Plains").id();
        let p0_nonbasic = scenario.add_land_to_library_top(P0, "Evolving Wilds").id();
        let mut runner = scenario.build();
        for card in [p0_land, p1_land, p2_land] {
            let object = runner.state_mut().objects.get_mut(&card).unwrap();
            object.card_types.supertypes.push(Supertype::Basic);
            object.base_card_types = object.card_types.clone();
        }

        runner.cast(explorer).commit().stop_at_optional().resolve();
        assert_eq!(runner.state().objects[&explorer].zone, Zone::Battlefield);
        for (player, card) in [(P0, p0_discard), (P1, p1_discard)] {
            assert_discard_prompt(&runner, player, card);
            let result = runner
                .act(GameAction::SelectCards { cards: vec![card] })
                .unwrap();
            assert!(!result
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::Discarded { .. })));
            assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
        }
        assert_discard_prompt(&runner, P2, p2_decline);
        let view = filter_state_for_viewer(runner.state(), P2);
        let projected_choice = view
            .pending_player_scope_choice
            .as_ref()
            .expect("later chooser can see earlier public decisions");
        assert!(projected_choice.selections.is_empty());
        assert_eq!(
            projected_choice.announced_discarders.get().as_deref(),
            Some(&[P0, P1][..])
        );
        let settled = runner
            .act(GameAction::SelectCards { cards: vec![] })
            .unwrap();
        assert_eq!(settled.events.iter().filter(|event| matches!(event, GameEvent::Discarded { source_id: Some(source), .. } if *source == explorer)).count(), 2);
        assert_eq!(runner.state().objects[&p0_discard].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&p1_discard].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&p2_decline].zone, Zone::Hand);

        for (player, accept) in [(P0, true), (P1, second_search)] {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice {
                    player: chooser, source_id, ..
                } if chooser == player && source_id == explorer),
                "expected search offer for {player:?}, got {:?}",
                runner.state().waiting_for
            );
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .unwrap();
        }

        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::SearchChoice { player: P0, cards, .. }
                if cards == &[p0_land]),
            "expected P0's basic-land search, got {:?}",
            runner.state().waiting_for
        );
        let mut delivery = runner
            .act(GameAction::SelectCards {
                cards: vec![p0_land],
            })
            .unwrap();
        if second_search {
            assert_eq!(runner.state().objects[&p0_land].zone, Zone::Library);
            assert!(!delivery
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
            assert!(
                matches!(&runner.state().waiting_for, WaitingFor::SearchChoice { player: P1, cards, .. } if cards == &[p1_land])
            );
            delivery = runner
                .act(GameAction::SelectCards {
                    cards: vec![p1_land],
                })
                .unwrap();
        }

        let expected = if second_search {
            vec![(P0, p0_land), (P1, p1_land)]
        } else {
            vec![(P0, p0_land)]
        };
        let reveals: Vec<_> = delivery
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids[0])),
                _ => None,
            })
            .collect();
        assert_eq!(reveals, expected);
        let last_reveal = delivery
            .events
            .iter()
            .rposition(|event| matches!(event, GameEvent::CardsRevealed { .. }))
            .unwrap();
        let first_hand_move = delivery
            .events
            .iter()
            .position(|event| {
                matches!(
                    event,
                    GameEvent::ZoneChanged {
                        from: Some(Zone::Library),
                        to: Zone::Hand,
                        ..
                    }
                )
            })
            .unwrap();
        assert!(last_reveal < first_hand_move);
        let shuffled: Vec<_> = delivery
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::PlayerPerformedAction {
                    player_id,
                    action: PlayerActionKind::ShuffledLibrary,
                    ..
                } => Some(*player_id),
                _ => None,
            })
            .collect();
        assert_eq!(
            shuffled,
            expected
                .iter()
                .map(|(player, _)| *player)
                .collect::<Vec<_>>()
        );
        for (_, land) in expected {
            assert_eq!(runner.state().objects[&land].zone, Zone::Hand);
        }
        if !second_search {
            assert_eq!(runner.state().objects[&p1_land].zone, Zone::Library);
        }
        assert_eq!(runner.state().objects[&p2_land].zone, Zone::Library);
        assert_eq!(runner.state().objects[&p0_nonbasic].zone, Zone::Library);
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

fn add_explorer(scenario: &mut GameScenario) -> ObjectId {
    let explorer = scenario
        .add_creature_to_hand(P0, "Borderland Explorer", 3, 1)
        .with_subtypes(vec!["Elf", "Scout"])
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Green],
        })
        .from_oracle_text(ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ],
    );
    explorer
}

#[test]
fn scoped_search_offer_does_not_link_the_graveyard_explorer() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = add_explorer(&mut scenario);
    let db = crate::support::shared_card_db().expect("integration card database");
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let swamp = scenario.add_real_card(P0, "Swamp", Zone::Hand, db);
    let mountain = scenario.add_real_card(P1, "Mountain", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Island", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
    );
    let mut runner = scenario.build();
    runner.cast(explorer).commit();
    runner.pass_both_players();
    let trigger = runner.state().stack.back().unwrap();
    assert_eq!(trigger.source_id, explorer);
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));

    // CR 113.7a: destroying the Explorer leaves its trigger on the stack.
    runner.cast(murder).target_object(explorer).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&explorer].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);
    runner.resolve_top();
    for (player, card) in [(P0, swamp), (P1, mountain)] {
        assert_discard_prompt(&runner, player, card);
        runner
            .act(GameAction::SelectCards { cards: vec![card] })
            .unwrap();
    }
    for card in [swamp, mountain] {
        assert_eq!(runner.state().objects[&card].zone, Zone::Graveyard);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, source_id, .. } if source_id == explorer
    ));
    assert!(matches!(
        &runner.state().pending_scoped_library_search,
        Some(PendingScopedLibrarySearch {
            phase: ScopedLibrarySearchPhase::CollectAcceptance {
                current_player: Some(P0),
                ..
            },
            ..
        })
    ));

    // CR 400.7: the visible graveyard card is a new object, not the trigger source.
    let wire = serde_json::to_value(ClientGameStateRef::wrap(runner.state(), Some(P0))).unwrap();
    let card = &wire["state"]["objects"][explorer.0.to_string()];
    assert_eq!(card["zone"], serde_json::json!(Zone::Graveyard));
    assert_eq!(card["name"], "Borderland Explorer");
    assert_eq!(
        wire["derived"]["choice_presentation"]["source"],
        serde_json::json!({"name": "Borderland Explorer", "object_id": null})
    );
}

#[test]
fn relative_discard_this_way_borderland_skips_tamiyos_controller() {
    let mut scenario = GameScenario::new_n_player(3, 56);
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = add_explorer(&mut scenario);
    scenario.add_planeswalker_from_oracle(
        P1,
        "Tamiyo, Collector of Tales",
        "Tamiyo",
        5,
        "Spells and abilities your opponents control can't cause you to discard cards or sacrifice permanents.
[+1]: Choose a nonland card name, then reveal the top four cards of your library. Put all cards with the chosen name from among them into your hand and the rest into your graveyard.
[−3]: Return target card from your graveyard to your hand.",
    );
    let swamp = scenario.add_land_to_hand(P0, "Swamp").id();
    let mountain = scenario.add_land_to_hand(P1, "Mountain").id();
    let plains = scenario.add_land_to_hand(P2, "Plains").id();
    let db = crate::support::shared_card_db().expect("integration card database");
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P2, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(explorer).commit().stop_at_optional().resolve();

    assert_discard_prompt(&runner, P0, swamp);
    runner
        .act(GameAction::SelectCards { cards: vec![swamp] })
        .unwrap();
    // CR 608.2d + CR 101.4b: P1 cannot discard and makes no public commitment.
    assert_discard_prompt(&runner, P2, plains);
    let view = filter_state_for_viewer(runner.state(), P2);
    assert_eq!(
        view.pending_player_scope_choice
            .as_ref()
            .unwrap()
            .announced_discarders
            .get()
            .as_deref(),
        Some(&[P0][..]),
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![plains],
        })
        .unwrap();
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&plains].zone, Zone::Graveyard);

    for player in [P0, P2] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: chooser, source_id, .. }
                if chooser == player && source_id == explorer
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn relative_discard_this_way_borderland_stages_the_whole_discard_cohort() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = add_explorer(&mut scenario);
    let db = crate::support::shared_card_db().expect("integration card database");
    let leng = scenario.add_real_card(P1, "Library of Leng", Zone::Battlefield, db);
    let swamp = scenario.add_land_to_hand(P0, "Swamp").id();
    let mountain = scenario.add_land_to_hand(P1, "Mountain").id();
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Island", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(explorer).commit().stop_at_optional().resolve();

    assert_discard_prompt(&runner, P0, swamp);
    runner
        .act(GameAction::SelectCards { cards: vec![swamp] })
        .unwrap();
    assert_discard_prompt(&runner, P1, mountain);
    let submission = runner
        .act(GameAction::SelectCards {
            cards: vec![mountain],
        })
        .unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Library of Leng decision, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == leng));
    let decline = candidates
        .iter()
        .position(|candidate| candidate.description == "Decline")
        .unwrap();
    // CR 101.4 + CR 608.2e: both hand occurrences remain private until the
    // replacement decisions for this simultaneous action are complete.
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Hand);
    assert!(!submission.events.iter().any(|event| matches!(
        event,
        GameEvent::Discarded { .. }
            | GameEvent::ZoneChanged {
                from: Some(Zone::Hand),
                ..
            }
    )));

    let settlement = runner
        .act(GameAction::ChooseReplacement { index: decline })
        .unwrap();
    let discards: Vec<_> = settlement
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::Discarded {
                player_id,
                object_id,
                source_id: Some(source),
            } if *source == explorer => Some((*player_id, *object_id)),
            _ => None,
        })
        .collect();
    assert_eq!(discards, [(P0, swamp), (P1, mountain)]);
    assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Graveyard);

    for player in [P0, P1] {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: chooser, source_id, .. }
                if chooser == player && source_id == explorer
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn relative_discard_this_way_borderland_keeps_the_trigger_controller_after_theft() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = add_explorer(&mut scenario);
    let db = crate::support::shared_card_db().expect("integration card database");
    let theft = scenario.add_real_card(P1, "Act of Aggression", Zone::Hand, db);
    // A second legal target makes the cast require an explicit choice.
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let baloth = scenario.add_real_card(P1, "Obstinate Baloth", Zone::Hand, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    scenario.with_mana_pool(
        P1,
        [
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Red,
            ManaType::Red,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    runner.cast(explorer).commit();
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().objects[&explorer].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1);
    if runner.state().priority_player == P0 {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert_eq!(runner.state().priority_player, P1);
    runner
        .act(GameAction::CastSpell {
            object_id: theft,
            card_id: runner.state().objects[&theft].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P1, .. }
        ),
        "expected Act of Aggression's target prompt, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(explorer)),
        })
        .unwrap();
    // CR 107.4f: pay both Phyrexian symbols with red mana.
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::PhyrexianPayment { player: P1, spell_object, shards }
            if *spell_object == theft && shards.len() == 2
    ));
    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayMana, ShardChoice::PayMana],
        })
        .unwrap();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&explorer].controller, P1);
    assert_eq!(runner.state().stack.len(), 1);

    runner.resolve_top();
    assert_discard_prompt(&runner, P1, baloth);
    // CR 603.3a: Explorer's trigger still belongs to P0 after the theft.
    runner
        .act(GameAction::SelectCards {
            cards: vec![baloth],
        })
        .unwrap();
    let offered_search = matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == explorer
    );
    assert_eq!(
        (runner.state().objects[&baloth].zone, offered_search),
        (Zone::Battlefield, true),
        "P1's Baloth should enter and P1 should receive Explorer's search offer"
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn choose_active_team_order(runner: &mut GameRunner, first: PlayerId) {
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::NamedChoice { player: P0, options, .. }
            if options.len() == 2 && options.iter().any(|option| option == "0")
                && options.iter().any(|option| option == "1")),
        "expected both active teammates, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: first.0.to_string(),
        })
        .unwrap();
}

#[test]
fn relative_discard_this_way_borderland_teammate_baloth_goes_to_graveyard() {
    let mut scenario = GameScenario::new_with_format(
        engine::types::format::FormatConfig::two_headed_giant(),
        4,
        56,
    );
    scenario.at_phase(Phase::PreCombatMain);
    let explorer = add_explorer(&mut scenario);
    let db = crate::support::shared_card_db().expect("integration card database");
    let baloth = scenario.add_real_card(P1, "Obstinate Baloth", Zone::Hand, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let mut runner = scenario.build();

    runner.cast(explorer).commit().stop_at_optional().resolve();
    assert_discard_prompt(&runner, P1, baloth);
    runner
        .act(GameAction::SelectCards {
            cards: vec![baloth],
        })
        .unwrap();
    // CR 102.3: P0 controls the trigger and is P1's teammate.
    assert_eq!(runner.state().objects[&baloth].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, source_id, .. } if source_id == explorer
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
}

#[test]
fn relative_discard_this_way_borderland_teammates_choose_replacement_order() {
    for (first, second) in [(P0, P1), (P1, P0)] {
        let mut scenario = GameScenario::new_with_format(
            engine::types::format::FormatConfig::two_headed_giant(),
            4,
            56,
        );
        scenario.at_phase(Phase::PreCombatMain);
        let explorer = add_explorer(&mut scenario);
        let db = crate::support::shared_card_db().expect("integration card database");
        let leng = scenario.add_real_card(P1, "Library of Leng", Zone::Battlefield, db);
        let mirrormade = scenario.add_real_card(P0, "Mirrormade", Zone::Hand, db);
        scenario.with_mana_pool(
            P0,
            [
                ManaType::Green,
                ManaType::Blue,
                ManaType::Blue,
                ManaType::Colorless,
                ManaType::Colorless,
            ]
            .into_iter()
            .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
        );
        let swamp = scenario.add_land_to_hand(P0, "Swamp").id();
        let mountain = scenario.add_land_to_hand(P1, "Mountain").id();
        let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let island = scenario.add_real_card(P1, "Island", Zone::Library, db);
        let mut runner = scenario.build();
        runner
            .cast(mirrormade)
            .accept_optional()
            .replacement_choice(0)
            .copy_target(leng)
            .resolve();
        assert_eq!(runner.state().objects[&mirrormade].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&mirrormade].name, "Library of Leng");
        runner.cast(explorer).commit().stop_at_optional().resolve();
        // CR 805.6 + CR 101.4a: choose whose private discard decision comes first.
        choose_active_team_order(&mut runner, first);
        let hand_card = |player| if player == P0 { swamp } else { mountain };
        for player in [first, second] {
            let card = hand_card(player);
            assert_discard_prompt(&runner, player, card);
            if player == second {
                let view = filter_state_for_viewer(runner.state(), second);
                assert!(view
                    .pending_player_scope_choice
                    .unwrap()
                    .selections
                    .is_empty());
            }
            let answer = runner
                .act(GameAction::SelectCards { cards: vec![card] })
                .unwrap();
            assert!(!answer
                .events
                .iter()
                .any(|event| matches!(event, GameEvent::Discarded { .. })));
        }

        choose_active_team_order(&mut runner, first);

        for player in [first, second] {
            let WaitingFor::ReplacementChoice {
                player: chooser,
                candidates,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected a Leng decision, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(*chooser, player);
            let replacement_source = if player == P0 { mirrormade } else { leng };
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == replacement_source));
            let index = candidates
                .iter()
                .position(|candidate| (candidate.description == "Decline") == (player == second))
                .unwrap();
            // CR 805.6: all replacement decisions precede the simultaneous discard.
            assert_eq!(runner.state().objects[&swamp].zone, Zone::Hand);
            assert_eq!(runner.state().objects[&mountain].zone, Zone::Hand);
            runner.act(GameAction::ChooseReplacement { index }).unwrap();
        }
        let (on_top, discarded) = if first == P0 {
            (swamp, mountain)
        } else {
            (mountain, swamp)
        };
        assert_eq!(runner.state().objects[&on_top].zone, Zone::Library);
        assert_eq!(runner.state().objects[&discarded].zone, Zone::Graveyard);
        // The team may order the offers and the private card choices independently.
        choose_active_team_order(&mut runner, first);
        for player in [first, second] {
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: chooser, source_id, .. }
                    if chooser == player && source_id == explorer
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .unwrap();
        }

        choose_active_team_order(&mut runner, second);
        // The Leng replacement put a basic land on top of the first head's library.
        let basic = |player| if player == P0 { forest } else { island };
        let first_find = basic(second);
        let second_find = basic(first);
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::SearchChoice { player, cards, .. }
            if *player == second && cards.contains(&first_find))
        );
        let first_pick = runner
            .act(GameAction::SelectCards {
                cards: vec![first_find],
            })
            .unwrap();
        assert_eq!(runner.state().objects[&first_find].zone, Zone::Library);
        assert_eq!(runner.state().objects[&second_find].zone, Zone::Library);
        assert!(!first_pick
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::CardsRevealed { .. })));
        let view = filter_state_for_viewer(runner.state(), first);
        let engine::types::game_state::ScopedLibrarySearchPhase::CollectSelections {
            selections,
            ..
        } = view.pending_scoped_library_search.unwrap().phase
        else {
            panic!("expected private collected selection");
        };
        assert_eq!(selections.len(), 1);
        assert_eq!(selections[0].0, second);
        assert!(selections[0].1.is_empty());
        assert!(
            matches!(&runner.state().waiting_for, WaitingFor::SearchChoice { player, cards, .. }
            if *player == first && cards.contains(&second_find))
        );
        let delivery = runner
            .act(GameAction::SelectCards {
                cards: vec![second_find],
            })
            .unwrap();
        assert_eq!(
            delivery
                .events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardsRevealed { .. }))
                .count(),
            2
        );
        for card in [first_find, second_find] {
            assert_eq!(runner.state().objects[&card].zone, Zone::Hand);
        }
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

#[test]
fn relative_discard_this_way_borderland_team_search_hides_match_count() {
    let db = crate::support::shared_card_db().expect("integration card database");
    for first in [P0, P1] {
        let mut with_basic = None;
        for library_card in ["Forest", "Grizzly Bears"] {
            let mut scenario = GameScenario::new_with_format(
                engine::types::format::FormatConfig::two_headed_giant(),
                4,
                56,
            );
            scenario.at_phase(Phase::PreCombatMain);
            let explorer = add_explorer(&mut scenario);
            let swamp = scenario.add_real_card(P0, "Swamp", Zone::Hand, db);
            let mountain = scenario.add_real_card(P1, "Mountain", Zone::Hand, db);
            let forest = scenario.add_real_card(P0, "Forest", Zone::Library, db);
            let hidden = scenario.add_real_card(P1, library_card, Zone::Library, db);
            let mut runner = scenario.build();

            runner.cast(explorer).commit().stop_at_optional().resolve();
            choose_active_team_order(&mut runner, P0);
            for (player, card) in [(P0, swamp), (P1, mountain)] {
                assert_discard_prompt(&runner, player, card);
                runner
                    .act(GameAction::SelectCards { cards: vec![card] })
                    .unwrap();
            }
            assert_eq!(runner.state().objects[&swamp].zone, Zone::Graveyard);
            assert_eq!(runner.state().objects[&mountain].zone, Zone::Graveyard);

            choose_active_team_order(&mut runner, P0);
            for player in [P0, P1] {
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player: chooser, source_id, .. }
                        if chooser == player && source_id == explorer
                ));
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .unwrap();
            }
            assert_eq!(runner.state().library_of(P0).len(), 1);
            assert_eq!(runner.state().library_of(P1).len(), 1);
            let opponent_snapshot = |runner: &GameRunner| {
                let view = filter_state_for_viewer(runner.state(), P2);
                let pending = view.pending_scoped_library_search.unwrap();
                let wire = serde_json::to_value(&pending).unwrap();
                assert_eq!(
                    serde_json::from_value::<PendingScopedLibrarySearch>(wire)
                        .unwrap()
                        .phase,
                    pending.phase
                );
                (view.waiting_for, pending)
            };

            // CR 401.2 + CR 805.6: Order choices reveal no library matches.
            let order = opponent_snapshot(&runner);
            assert!(matches!(&order.0, WaitingFor::NamedChoice { options, .. }
                if options.len() == 2 && options.iter().any(|option| option == "0")
                    && options.iter().any(|option| option == "1")));
            choose_active_team_order(&mut runner, first);

            let mut before_reveal = vec![order];
            let second = if first == P0 { P1 } else { P0 };
            for player in [first, second] {
                before_reveal.push(opponent_snapshot(&runner));
                let view = filter_state_for_viewer(runner.state(), player);
                let expected = match (player, library_card) {
                    (P0, _) => vec![forest],
                    (P1, "Forest") => vec![hidden],
                    _ => Vec::new(),
                };
                // CR 701.23b: The searcher sees their real options and may
                // submit an empty selection even when a basic is available.
                assert!(matches!(
                    &view.waiting_for,
                    WaitingFor::SearchChoice {
                        player: chooser, cards, count, allows_partial_find: true, ..
                    } if *chooser == player && *cards == expected && *count == expected.len()
                ));
                let ScopedLibrarySearchPhase::CollectSelections {
                    prepared_choices, ..
                } = view.pending_scoped_library_search.unwrap().phase
                else {
                    panic!("expected pending selection for {player:?}");
                };
                let choice = prepared_choices
                    .iter()
                    .find(|choice| choice.player == player)
                    .unwrap();
                assert_eq!(choice.offered_count, Some(expected.len()));
                assert!(choice
                    .candidates
                    .iter()
                    .map(|entry| entry.object_id)
                    .eq(expected));

                let cards = if player == P0 {
                    vec![forest]
                } else {
                    Vec::new()
                };
                runner.act(GameAction::SelectCards { cards }).unwrap();
            }

            if library_card == "Forest" {
                with_basic = Some(before_reveal);
            } else {
                assert_eq!(before_reveal, *with_basic.as_ref().unwrap());
            }
            assert_eq!(runner.state().objects[&hidden].zone, Zone::Library);
            assert_eq!(runner.state().objects[&forest].zone, Zone::Hand);
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
        }
    }
}

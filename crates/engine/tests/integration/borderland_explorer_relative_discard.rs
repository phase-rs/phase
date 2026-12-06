use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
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

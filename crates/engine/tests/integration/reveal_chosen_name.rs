//! Chosen names are tested against just the hand disclosed in this resolution.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::ChoiceType;
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const BOLT: &str = "Lightning Bolt";

fn start(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    runner.state_mut().all_card_names =
        std::sync::Arc::from([BOLT.to_string(), "Shock".to_string()]);
    runner
}

// CR 608.2d + CR 117.2e: the name is chosen on resolution. The same
// action discloses the hand without an intervening priority window.
fn name_card(runner: &mut GameRunner, name: &str, hand: &[ObjectId]) -> Vec<GameEvent> {
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::CardName { .. },
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().named_card_name_this_resolution.is_none());
    let events = runner
        .act(GameAction::ChooseOption {
            choice: name.into(),
        })
        .unwrap()
        .events;
    let named = events.iter().position(|e| matches!(e, GameEvent::CardNamed { player_id: P0, name: answer, .. } if answer == name)).unwrap();
    assert_eq!(
        disclosures(&events),
        if hand.is_empty() {
            vec![]
        } else {
            vec![(P1, hand)]
        }
    );
    assert!(disclosures(&events[..named]).is_empty());
    assert!(hand
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Hand));
    events
}

fn disclosures(events: &[GameEvent]) -> Vec<(PlayerId, &[ObjectId])> {
    events
        .iter()
        .filter_map(|e| match e {
            GameEvent::CardsRevealed {
                player, card_ids, ..
            } => Some((*player, card_ids.as_slice())),
            _ => None,
        })
        .collect()
}

fn settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

// CR 601.2c + CR 608.2b + CR 701.6a: counter only the announced
// spell, even with another legal spell above it on the stack.
fn denied(opponent: &[&str], countered: bool) {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![mana(ManaType::Blue), mana(ManaType::Red)]);
    scenario.with_mana_pool(P1, vec![mana(ManaType::Red)]);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
    let other = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let denied = scenario.add_real_card(P0, "Denied!", Zone::Hand, db);
    scenario.add_real_card(P0, BOLT, Zone::Hand, db);
    let hand: Vec<_> = opponent
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
        .collect();
    let mut runner = start(scenario);
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(shock).target_player(P0).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(other).target_player(P1).commit();
    runner.cast(denied).target_object(shock).commit();
    assert_eq!(runner.state().stack.len(), 3);
    name_card(&mut runner, BOLT, &hand);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let pending: Vec<_> = runner.state().stack.iter().map(|e| e.source_id).collect();
    assert_eq!(
        pending,
        if countered {
            vec![other]
        } else {
            vec![shock, other]
        }
    );
    assert_eq!(
        runner.state().objects[&shock].zone,
        if countered {
            Zone::Graveyard
        } else {
            Zone::Stack
        }
    );
    runner.advance_until_stack_empty();
    settled(&runner);
    assert_eq!(runner.life(P0), if countered { 20 } else { 18 });
    assert_eq!(runner.life(P1), 18);
}

#[test]
fn denied_second_card_matches() {
    denied(&["Forest", BOLT], true);
}

#[test]
fn denied_only_caster_has_name() {
    denied(&["Forest"], false);
}

#[test]
fn denied_empty_hand() {
    denied(&[], false);
}

struct Combat {
    runner: GameRunner,
    source: ObjectId,
    flyer: ObjectId,
    bounce: ObjectId,
    hand: Vec<ObjectId>,
}

impl Combat {
    fn new(cards: &[&str]) -> Self {
        let db = shared_card_db().unwrap();
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P0, "Isperia the Inscrutable", Zone::Battlefield, db);
        scenario.with_library_top(P1, &["Forest", "Forest"]);
        scenario.with_library_top(P0, &["Island", "Island", "Island"]);
        scenario.add_basic_land(P0, engine::types::mana::ManaColor::Blue);
        let bounce = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        let flyer = scenario.add_real_card(P0, "Serra Angel", Zone::Library, db);
        let hand = cards
            .iter()
            .map(|name| scenario.add_real_card(P1, name, Zone::Hand, db))
            .collect();
        Self {
            runner: start(scenario),
            source,
            flyer,
            bounce,
            hand,
        }
    }

    // CR 510.2: only actual combat damage should have put the trigger on the stack.
    fn attack(&mut self) {
        let runner = &mut self.runner;
        let before = runner.life(P1);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(self.source, AttackTarget::Player(P1))])
            .unwrap();
        // Drive the current priority window without re-entering the
        // declare-attackers step. Stop before passing on the damage trigger.
        for _ in 0..16 {
            if !runner.state().stack.is_empty() {
                break;
            }
            match runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    runner.pass_holding_team().unwrap();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    runner.declare_blockers(&[]).unwrap();
                }
                ref other => panic!("unexpected combat prompt: {other:?}"),
            }
        }
        assert_eq!(runner.state().phase, Phase::CombatDamage);
        assert_eq!(runner.life(P1), before - 3);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, self.source);
    }

    // CR 701.23a + CR 701.23b + CR 701.24a: failing to find still
    // finishes the search, including the shuffle after any delivery.
    fn resolve(&mut self, name: &str, search: Option<Vec<ObjectId>>) {
        let runner = &mut self.runner;
        // After an earlier shuffle, the normal draw step may have drawn the flyer.
        let flyer_zone = runner.state().objects[&self.flyer].zone;
        let events = name_card(runner, name, &self.hand);
        let actions = |events: &[GameEvent]| {
            events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::PlayerPerformedAction {
                        player_id,
                        action:
                            action @ (PlayerActionKind::SearchedLibrary
                            | PlayerActionKind::ShuffledLibrary),
                        ..
                    } => Some((*player_id, *action)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let moved = |e: &GameEvent| {
            matches!(
                e,
                GameEvent::ZoneChanged {
                    from: Some(Zone::Library),
                    ..
                }
            )
        };
        assert!(!events.iter().any(moved));
        if let Some(cards) = search {
            assert_eq!(actions(&events), [(P0, PlayerActionKind::SearchedLibrary)]);
            assert_eq!(
                runner.state().named_card_name_this_resolution.as_deref(),
                Some(name)
            );
            assert!(
                matches!(&runner.state().waiting_for, WaitingFor::SearchChoice {
                player: P0, library_owner: Some(P0), cards, count: 1, reveal: true, allows_partial_find: true, ..
            } if cards == &[self.flyer]),
                "{:?}",
                runner.state().waiting_for
            );
            let found = !cards.is_empty();
            let tail = runner
                .act(GameAction::SelectCards { cards })
                .unwrap()
                .events;
            assert_eq!(actions(&tail), [(P0, PlayerActionKind::ShuffledLibrary)]);
            if found {
                assert_eq!(disclosures(&tail), [(P0, &[self.flyer][..])]);
                let reveal = tail
                    .iter()
                    .position(|e| matches!(e, GameEvent::CardsRevealed { .. }))
                    .unwrap();
                let delivery = tail.iter().position(|e| matches!(e, GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Hand, .. } if *object_id == self.flyer)).unwrap();
                let shuffle = tail
                    .iter()
                    .position(|e| {
                        matches!(
                            e,
                            GameEvent::PlayerPerformedAction {
                                action: PlayerActionKind::ShuffledLibrary,
                                ..
                            }
                        )
                    })
                    .unwrap();
                assert!(reveal < delivery && delivery < shuffle);
                assert_eq!(runner.state().objects[&self.flyer].zone, Zone::Hand);
            } else {
                assert!(disclosures(&tail).is_empty() && !tail.iter().any(moved));
                assert_eq!(runner.state().objects[&self.flyer].zone, Zone::Library);
            }
        } else {
            assert!(actions(&events).is_empty());
            assert_eq!(runner.state().objects[&self.flyer].zone, flyer_zone);
        }
        settled(runner);
    }
}

#[test]
fn isperia_delivers_then_shuffles() {
    let mut game = Combat::new(&["Forest", BOLT]);
    game.attack();
    game.resolve(BOLT, Some(vec![game.flyer]));
}

#[test]
fn isperia_miss() {
    let mut game = Combat::new(&["Forest"]);
    game.attack();
    game.resolve(BOLT, None);
}

#[test]
fn isperia_empty_hand() {
    let mut game = Combat::new(&[]);
    game.attack();
    game.resolve(BOLT, None);
}

// CR 113.7a: returning the source to hand cannot invalidate its trigger.
#[test]
fn isperia_removed_before_naming() {
    let mut game = Combat::new(&[BOLT]);
    game.attack();
    game.runner
        .cast(game.bounce)
        .target_object(game.source)
        .commit();
    game.runner.resolve_top();
    assert_eq!(game.runner.state().objects[&game.source].zone, Zone::Hand);
    assert_eq!(game.runner.state().stack.len(), 1);
    game.resolve(BOLT, Some(vec![game.flyer]));
}

// CR 201.2a + CR 608.2d: the second answer supersedes the first.
// A legal failure to find leaves the flyer available for the second search.
#[test]
fn isperia_failed_find_shuffles_and_next_trigger_uses_new_name() {
    let mut game = Combat::new(&[BOLT]);
    game.attack();
    game.resolve(BOLT, Some(vec![]));
    for player in [P1, P0] {
        for _ in 0..40 {
            let state = game.runner.state();
            if state.active_player == player && state.phase == Phase::PreCombatMain {
                break;
            }
            match state.waiting_for {
                WaitingFor::Priority { .. } => {
                    game.runner.pass_holding_team().unwrap();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    game.runner.declare_attackers(&[]).unwrap();
                }
                ref other => panic!("unexpected turn prompt: {other:?}"),
            }
        }
        assert_eq!(game.runner.state().active_player, player);
        assert_eq!(game.runner.state().phase, Phase::PreCombatMain);
    }
    game.hand = game.runner.state().players[1]
        .hand
        .iter()
        .copied()
        .collect();
    assert!(game
        .hand
        .iter()
        .any(|id| game.runner.state().objects[id].name == BOLT));
    assert!(game
        .hand
        .iter()
        .all(|id| game.runner.state().objects[id].name != "Shock"));
    game.attack();
    game.resolve("Shock", None);
}

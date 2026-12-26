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
    runner.state_mut().all_card_names = shared_card_db().unwrap().card_names();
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

fn library_actions(events: &[GameEvent]) -> Vec<(PlayerId, PlayerActionKind)> {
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
        .collect()
}

fn moved_from_library(e: &GameEvent) -> bool {
    matches!(
        e,
        GameEvent::ZoneChanged {
            from: Some(Zone::Library),
            ..
        }
    )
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

// CR 400.7 + CR 701.20b: a creature card just returned to hand is read as it
// is in the revealed hand, not from the permanent it was.
#[test]
fn blood_oath_counts_a_creature_just_returned_to_hand() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(
        P0,
        [vec![mana(ManaType::Blue)], vec![mana(ManaType::Red); 4]].concat(),
    );
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let forest = scenario.add_real_card(P1, "Forest", Zone::Hand, db);
    let unsummon = scenario.add_real_card(P0, "Unsummon", Zone::Hand, db);
    let oath = scenario.add_real_card(P0, "Blood Oath", Zone::Hand, db);
    let mut runner = start(scenario);
    runner.cast(unsummon).target_object(bears).resolve();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    runner.cast(oath).target_player(P1).commit();
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player: P0,
                choice_type: ChoiceType::CardType { .. },
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::ChooseOption {
            choice: "Creature".into(),
        })
        .unwrap()
        .events;
    let shown = disclosures(&events);
    let [(P1, hand)] = shown.as_slice() else {
        panic!("{shown:?}")
    };
    assert_eq!(hand.len(), 2);
    assert!(hand.contains(&bears) && hand.contains(&forest));
    settled(&runner);
    assert_eq!(runner.life(P1), 17);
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
        Self::with_setup(cards, |_| {})
    }

    fn with_setup(cards: &[&str], setup: impl FnOnce(&mut GameScenario)) -> Self {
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
        setup(&mut scenario);
        Self {
            runner: start(scenario),
            source,
            flyer,
            bounce,
            hand,
        }
    }

    fn advance_to_main(&mut self, player: PlayerId) {
        for _ in 0..40 {
            let state = self.runner.state();
            if state.active_player == player && state.phase == Phase::PreCombatMain {
                break;
            }
            match state.waiting_for {
                WaitingFor::Priority { .. } => {
                    self.runner.pass_holding_team().unwrap();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    self.runner.declare_attackers(&[]).unwrap();
                }
                ref other => panic!("unexpected turn prompt: {other:?}"),
            }
        }
        assert_eq!(self.runner.state().active_player, player);
        assert_eq!(self.runner.state().phase, Phase::PreCombatMain);
    }

    fn attack(&mut self) {
        Self::attack_with(&mut self.runner, self.source);
    }

    // CR 510.2: only actual combat damage should have put the trigger on the stack.
    fn attack_with(runner: &mut GameRunner, source: ObjectId) {
        let before = runner.life(P1);
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(source, AttackTarget::Player(P1))])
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
        assert_eq!(runner.state().stack[0].source_id, source);
    }

    // CR 701.23a + CR 701.23b + CR 701.24a: failing to find still
    // finishes the search, including the shuffle after any delivery.
    fn resolve(&mut self, name: &str, search: Option<Vec<ObjectId>>) {
        let runner = &mut self.runner;
        // After an earlier shuffle, the normal draw step may have drawn the flyer.
        let flyer_zone = runner.state().objects[&self.flyer].zone;
        let events = name_card(runner, name, &self.hand);
        assert!(!events.iter().any(moved_from_library));
        if let Some(cards) = search {
            assert_eq!(
                library_actions(&events),
                [(P0, PlayerActionKind::SearchedLibrary)]
            );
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
            assert_eq!(
                library_actions(&tail),
                [(P0, PlayerActionKind::ShuffledLibrary)]
            );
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
                assert!(disclosures(&tail).is_empty() && !tail.iter().any(moved_from_library));
                assert_eq!(runner.state().objects[&self.flyer].zone, Zone::Library);
            }
        } else {
            assert!(library_actions(&events).is_empty());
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

// CR 701.23a + CR 608.2c: with no eligible card, the search and
// subsequent shuffle both finish in the naming action.
#[test]
fn isperia_no_flyer_shuffles_without_a_search_choice() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_real_card(P0, "Isperia the Inscrutable", Zone::Battlefield, db);
    let bolt = scenario.add_real_card(P1, BOLT, Zone::Hand, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    let mut runner = start(scenario);
    Combat::attack_with(&mut runner, source);
    let events = name_card(&mut runner, BOLT, &[bolt]);
    assert_eq!(
        library_actions(&events),
        [
            (P0, PlayerActionKind::SearchedLibrary),
            (P0, PlayerActionKind::ShuffledLibrary),
        ]
    );
    assert!(!events.iter().any(moved_from_library));
    settled(&runner);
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

// CR 707.2 + CR 400.7 + CR 701.20b: the returned card is revealed
// in hand with its own name, not the name it copied on the battlefield.
#[test]
fn isperia_reveals_returned_clone() {
    for name in ["Clone", "Isperia the Inscrutable"] {
        let mut game = Combat::with_setup(&["Clone"], |scenario| {
            scenario.with_mana_pool(
                P1,
                vec![ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]); 4],
            );
        });
        let clone = game.hand[0];
        let runner = &mut game.runner;
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        runner
            .cast(clone)
            .replacement_choice(0)
            .copy_target(game.source)
            .resolve();
        settled(runner);
        assert_eq!(
            runner.state().objects[&clone].name,
            "Isperia the Inscrutable"
        );
        game.advance_to_main(P0);
        game.attack();
        game.runner.cast(game.bounce).target_object(clone).commit();
        game.runner.resolve_top();
        assert_eq!(game.runner.state().objects[&clone].zone, Zone::Hand);
        assert_eq!(game.runner.state().objects[&clone].name, "Clone");
        assert_eq!(game.runner.state().stack.len(), 1);
        game.resolve(name, (name == "Clone").then_some(vec![game.flyer]));
    }
}

// CR 709.4a + CR 712.8a: both split names exist in hand, but only
// the front name of a double-faced card does.
#[test]
fn isperia_reveals_split_and_double_faced_cards() {
    for (front, other, hit) in [
        ("Delver of Secrets", "Insectile Aberration", false),
        ("Fire", "Ice", true),
    ] {
        let mut game = Combat::new(&[front]);
        let card = &game.runner.state().objects[&game.hand[0]];
        assert_eq!(card.back_face.as_ref().unwrap().name, other);
        game.attack();
        game.resolve(other, hit.then_some(vec![game.flyer]));
    }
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
        game.advance_to_main(player);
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

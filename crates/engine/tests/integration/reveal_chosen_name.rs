//! Chosen names are tested against just the hand disclosed in this resolution.
use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::{CastPaymentMode, WaitingFor};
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

// "If that card has the chosen name, ..." after a name choice and a one-card
// reveal. Card text is inline where the shared fixture has no such card.
const SCROLL: &str = "{3}, {T}: Choose a card name, then reveal a card at random from your hand. If that card has the chosen name, this artifact deals 2 damage to any target.";
const MAGUS: &str = "{3}, {T}: Choose a card name, then reveal a card at random from your hand. If that card has the chosen name, this creature deals 2 damage to any target.";
const MISE: &str = "Choose a nonland card name, then reveal the top card of your library. If that card has the chosen name, you draw three cards.";
const LOCKBOX: &str = "{1}, {T}: Choose a card name, then reveal the top card of your library. If that card has the chosen name, sacrifice this artifact and draw three cards. Activate only as a sorcery.";
const PETRA: &str = "{T}: Target player chooses a card name, then reveals the top card of their library. If that card has the chosen name, that player puts it into their hand. If it doesn't, the player puts it into their graveyard.";
const DEMENTIA: &str = "All Slivers have \"{T}: Choose a card name. Target opponent reveals a card at random from their hand. If that card has the chosen name, that player discards it. Activate only during your turn.\"";
const WAND: &str = "{3}, {T}: Target player reveals a card at random from their hand. If it's a land card, that player discards it unless they pay 1 life. If it isn't a land card, the player discards it unless they pay life equal to its mana value. Activate only during your turn.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn colorless_mana(scenario: &mut GameScenario, amount: usize) {
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); amount],
    );
}

fn real_hand(scenario: &mut GameScenario, player: PlayerId, names: &[&str]) -> Vec<ObjectId> {
    let db = shared_card_db().unwrap();
    names
        .iter()
        .map(|name| scenario.add_real_card(player, name, Zone::Hand, db))
        .collect()
}

// CR 601.2c + CR 602.2b: targets are declared on activation, before the ability
// resolves. Returns whether a target was asked for.
fn announce(runner: &mut GameRunner, source: ObjectId, target: PlayerId) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let prompted = matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    );
    if prompted {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(target)),
            })
            .unwrap();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 1);
    prompted
}

// CR 608.2d: the name is chosen as the instruction is applied.
fn answer(runner: &mut GameRunner, chooser: PlayerId, name: &str) -> Vec<GameEvent> {
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                player,
                choice_type: ChoiceType::CardName { .. },
                ..
            } if player == chooser
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::ChooseOption {
            choice: name.into(),
        })
        .unwrap()
        .events;
    assert!(events
        .iter()
        .any(|e| matches!(e, GameEvent::CardNamed { name: answer, .. } if answer == name)));
    events
}

fn scroll(hand: &[&str]) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = main_phase();
    let source = scenario
        .add_artifact_from_oracle(P0, "Cursed Scroll", SCROLL)
        .id();
    let hand = real_hand(&mut scenario, P0, hand);
    colorless_mana(&mut scenario, 9);
    (start(scenario), source, hand)
}

// Activate at P1, name `name`, and check the one revealed card and the damage.
fn scroll_once(
    runner: &mut GameRunner,
    source: ObjectId,
    name: &str,
    revealed: &[ObjectId],
    damage: i32,
) {
    let life = runner.life(P1);
    assert!(announce(runner, source, P1));
    let events = answer(runner, P0, name);
    assert_eq!(
        disclosures(&events),
        if revealed.is_empty() {
            vec![]
        } else {
            vec![(P0, revealed)]
        }
    );
    settled(runner);
    assert_eq!(runner.life(P1), life - damage);
}

#[test]
fn cursed_scroll_damages_only_on_the_chosen_name() {
    for (name, damage) in [(BOLT, 2), ("Shock", 0)] {
        let (mut runner, source, hand) = scroll(&[BOLT]);
        scroll_once(&mut runner, source, name, &hand, damage);
    }
}

#[test]
fn magus_of_the_scroll_damages_only_on_the_chosen_name() {
    for (name, damage) in [(BOLT, 2), ("Shock", 0)] {
        let mut scenario = main_phase();
        let source = scenario
            .add_creature_from_oracle(P0, "Magus of the Scroll", 1, 1, MAGUS)
            .id();
        let hand = real_hand(&mut scenario, P0, &[BOLT]);
        colorless_mana(&mut scenario, 3);
        let mut runner = start(scenario);
        scroll_once(&mut runner, source, name, &hand, damage);
    }
}

#[test]
fn cursed_scroll_with_an_empty_hand_deals_no_damage() {
    let (mut runner, source, _) = scroll(&[]);
    scroll_once(&mut runner, source, BOLT, &[], 0);
}

// CR 201.2a: only the name chosen in this resolution counts.
#[test]
fn cursed_scroll_forgets_the_previous_name() {
    let (mut runner, source, hand) = scroll(&["Shock"]);
    for (held, name, damage) in [("Shock", BOLT, 0), (BOLT, "Forest", 0), (BOLT, BOLT, 2)] {
        let card = runner.state_mut().objects.get_mut(&hand[0]).unwrap();
        card.name = held.to_string();
        card.base_name = held.to_string();
        runner.state_mut().objects.get_mut(&source).unwrap().tapped = false;
        scroll_once(&mut runner, source, name, &hand, damage);
    }
}

// CR 709.4a + CR 712.8a: a split card in hand has both names, a double-faced
// card only its front one.
#[test]
fn cursed_scroll_reads_split_and_double_faced_names() {
    for (held, name, damage) in [
        ("Fire", "Ice", 2),
        ("Delver of Secrets", "Insectile Aberration", 0),
        ("Delver of Secrets", "Delver of Secrets", 2),
    ] {
        let (mut runner, source, hand) = scroll(&[held]);
        scroll_once(&mut runner, source, name, &hand, damage);
    }
}

// Destroy `source` with its ability still on the stack.
fn destroy_in_response(runner: &mut GameRunner, removal: ObjectId, source: ObjectId) {
    runner.cast(removal).target_object(source).commit();
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
}

// CR 113.7a: the ability resolves without its source.
#[test]
fn cursed_scroll_destroyed_in_response_still_checks_the_name() {
    for (name, damage) in [(BOLT, 2), ("Shock", 0)] {
        let mut scenario = main_phase();
        let source = scenario
            .add_artifact_from_oracle(P0, "Cursed Scroll", SCROLL)
            .id();
        let hand = real_hand(&mut scenario, P0, &[BOLT]);
        let shatter = scenario
            .add_spell_to_hand_from_oracle(P0, "Shatter", true, "Destroy target artifact.")
            .id();
        colorless_mana(&mut scenario, 3);
        let mut runner = start(scenario);
        assert!(announce(&mut runner, source, P1));
        // The removal leaves the hand, so only the Bolt can be revealed.
        destroy_in_response(&mut runner, shatter, source);
        assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
        let events = answer(&mut runner, P0, name);
        assert_eq!(disclosures(&events), [(P0, &hand[..])]);
        settled(&runner);
        assert_eq!(runner.life(P1), 20 - damage);
    }
}

#[test]
fn mise_draws_only_on_the_chosen_name() {
    for (name, drawn) in [(BOLT, 3), ("Shock", 0)] {
        let mut scenario = main_phase();
        scenario.with_library_top(P0, &[BOLT, "Forest", "Island", "Swamp"]);
        let mise = scenario
            .add_spell_to_hand_from_oracle(P0, "Mise", true, MISE)
            .id();
        let mut runner = start(scenario);
        let top = runner.state().players[0].library[0];
        runner.cast(mise).commit();
        let events = answer(&mut runner, P0, name);
        assert_eq!(disclosures(&events), [(P0, &[top][..])]);
        settled(&runner);
        assert_eq!(runner.state().players[0].hand.len(), drawn);
    }
}

#[test]
fn diviners_lockbox_is_sacrificed_only_on_the_chosen_name() {
    for (name, hit) in [(BOLT, true), ("Shock", false)] {
        let mut scenario = main_phase();
        scenario.with_library_top(P0, &[BOLT, "Forest", "Island", "Swamp"]);
        let source = scenario
            .add_artifact_from_oracle(P0, "Diviner's Lockbox", LOCKBOX)
            .id();
        colorless_mana(&mut scenario, 1);
        let mut runner = start(scenario);
        let top = runner.state().players[0].library[0];
        announce(&mut runner, source, P1);
        let events = answer(&mut runner, P0, name);
        assert_eq!(disclosures(&events), [(P0, &[top][..])]);
        settled(&runner);
        let state = runner.state();
        assert_eq!(
            state.objects[&source].zone,
            if hit {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
        assert_eq!(state.players[0].hand.len(), if hit { 3 } else { 0 });
        if hit {
            assert_eq!(state.objects[&top].zone, Zone::Hand);
        } else {
            assert_eq!(state.players[0].library[0], top);
        }
    }
}

fn petra(library: &[&str]) -> (GameRunner, ObjectId) {
    let mut scenario = main_phase();
    scenario.with_library_top(P1, library);
    let source = scenario
        .add_creature_from_oracle(P0, "Petra Sphinx", 3, 4, PETRA)
        .id();
    (start(scenario), source)
}

#[test]
fn petra_sphinx_puts_the_card_in_one_zone() {
    for (name, zone) in [(BOLT, Zone::Hand), ("Shock", Zone::Graveyard)] {
        let (mut runner, source) = petra(&[BOLT, "Forest"]);
        let top = runner.state().players[1].library[0];
        assert!(announce(&mut runner, source, P1));
        let events = answer(&mut runner, P1, name);
        assert_eq!(disclosures(&events), [(P1, &[top][..])]);
        settled(&runner);
        assert_eq!(runner.state().objects[&top].zone, zone);
        let moves = events
            .iter()
            .filter(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == top))
            .count();
        assert_eq!(moves, 1);
    }
}

#[test]
fn petra_sphinx_with_an_empty_library_moves_nothing() {
    let (mut runner, source) = petra(&[]);
    assert!(announce(&mut runner, source, P1));
    let events = answer(&mut runner, P1, BOLT);
    assert!(disclosures(&events).is_empty());
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged { .. })));
    settled(&runner);
}

struct Slivers {
    runner: GameRunner,
    sliver: ObjectId,
    hand: Vec<ObjectId>,
    removal: ObjectId,
}

// Metallic Sliver has no ability of its own, so index 0 is the granted one.
fn slivers(hand: &[&str]) -> Slivers {
    let db = shared_card_db().unwrap();
    let mut scenario = main_phase();
    scenario
        .add_creature_from_oracle(P0, "Dementia Sliver", 3, 3, DEMENTIA)
        .with_subtypes(vec!["Sliver"]);
    let sliver = scenario.add_real_card(P0, "Metallic Sliver", Zone::Battlefield, db);
    let hand = real_hand(&mut scenario, P1, hand);
    let removal = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = start(scenario);
    evaluate_layers(runner.state_mut());
    Slivers {
        runner,
        sliver,
        hand,
        removal,
    }
}

// Returns the one card revealed from P1's hand.
fn reveal_from_opponent(runner: &mut GameRunner, name: &str) -> ObjectId {
    let events = answer(runner, P0, name);
    let shown = disclosures(&events);
    let [(P1, cards)] = shown.as_slice() else {
        panic!("{shown:?}")
    };
    let &[card] = *cards else { panic!("{cards:?}") };
    settled(runner);
    card
}

// CR 701.9a: "that player discards it" discards the revealed card.
#[test]
fn dementia_sliver_discards_the_revealed_card() {
    for (name, hit) in [(BOLT, true), ("Shock", false)] {
        let mut game = slivers(&[BOLT, BOLT]);
        announce(&mut game.runner, game.sliver, P1);
        let card = reveal_from_opponent(&mut game.runner, name);
        for id in &game.hand {
            assert_eq!(
                game.runner.state().objects[id].zone,
                if hit && *id == card {
                    Zone::Graveyard
                } else {
                    Zone::Hand
                }
            );
        }
    }
}

// CR 111.7 + CR 113.7a: a token source ceases to exist, and its ability still
// reads the name chosen as it resolves.
#[test]
fn a_dead_sliver_token_still_checks_the_name() {
    let mut game = slivers(&[BOLT]);
    game.runner
        .state_mut()
        .objects
        .get_mut(&game.sliver)
        .unwrap()
        .is_token = true;
    announce(&mut game.runner, game.sliver, P1);
    destroy_in_response(&mut game.runner, game.removal, game.sliver);
    assert!(!game.runner.state().objects.contains_key(&game.sliver));
    let card = reveal_from_opponent(&mut game.runner, BOLT);
    assert_eq!(game.runner.state().objects[&card].zone, Zone::Graveyard);
}

// The token's last known information holds the first activation's name.
#[test]
fn a_dead_sliver_token_does_not_read_its_older_name() {
    let mut game = slivers(&["Shock", "Shock"]);
    game.runner
        .state_mut()
        .objects
        .get_mut(&game.sliver)
        .unwrap()
        .is_token = true;
    announce(&mut game.runner, game.sliver, P1);
    let first = reveal_from_opponent(&mut game.runner, "Shock");
    assert_eq!(game.runner.state().objects[&first].zone, Zone::Graveyard);
    game.runner
        .state_mut()
        .objects
        .get_mut(&game.sliver)
        .unwrap()
        .tapped = false;
    announce(&mut game.runner, game.sliver, P1);
    destroy_in_response(&mut game.runner, game.removal, game.sliver);
    assert!(!game.runner.state().objects.contains_key(&game.sliver));
    let second = reveal_from_opponent(&mut game.runner, BOLT);
    assert_ne!(first, second);
    assert_eq!(game.runner.state().objects[&second].zone, Zone::Hand);
}

const NAUGHT: &str =
    "As this enchantment enters, choose a card name.\n{U}: Counter target spell with the chosen name.";

// CR 602.2b: activate the first ability and declare its one target.
fn activate_at(runner: &mut GameRunner, source: ObjectId, target: TargetRef) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(target),
            })
            .unwrap();
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

// CR 111.7 + CR 113.7a + CR 608.2b: the target recheck of a gone token's
// ability reads the token's own name, not one a later resolution chose.
#[test]
fn a_dead_naught_token_keeps_its_own_name_at_the_target_recheck() {
    let db = shared_card_db().unwrap();
    let mut scenario = main_phase();
    let mana = |color| ManaUnit::new(color, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(
        P0,
        [
            vec![mana(ManaType::Blue), mana(ManaType::White)],
            vec![mana(ManaType::Colorless); 4],
        ]
        .concat(),
    );
    scenario.with_mana_pool(P1, vec![mana(ManaType::Red)]);
    let original = scenario
        .add_enchantment_from_oracle(P0, "Declaration of Naught", NAUGHT)
        .id();
    let scroll = scenario
        .add_artifact_from_oracle(P0, "Cursed Scroll", SCROLL)
        .id();
    // The second printed line of Flash Photography.
    let photography = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Flash Photography",
            false,
            "Create a token that's a copy of target permanent.",
        )
        .id();
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
    let bolt = scenario.add_real_card(P1, BOLT, Zone::Hand, db);
    let mut runner = start(scenario);

    runner.cast(photography).target_object(original).commit();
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
    runner
        .act(GameAction::ChooseOption {
            choice: BOLT.into(),
        })
        .unwrap();
    settled(&runner);
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .unwrap();

    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(bolt).target_player(P0).commit();
    runner.act(GameAction::PassPriority).unwrap();
    activate_at(&mut runner, token, TargetRef::Object(bolt));
    assert_eq!(runner.state().stack.len(), 2);

    runner.cast(disenchant).target_object(token).commit();
    runner.resolve_top();
    assert!(!runner.state().objects.contains_key(&token));
    assert_eq!(runner.state().stack.len(), 2);

    activate_at(&mut runner, scroll, TargetRef::Player(P1));
    answer(&mut runner, P0, "Shock");
    assert_eq!(runner.state().stack.len(), 2);

    runner.resolve_top();
    settled(&runner);
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(runner.life(P0), 20);
}

#[test]
fn wand_of_ith_discards_the_revealed_land() {
    let mut scenario = main_phase();
    let source = scenario
        .add_artifact_from_oracle(P0, "Wand of Ith", WAND)
        .id();
    let hand = real_hand(&mut scenario, P1, &["Forest", "Forest"]);
    colorless_mana(&mut scenario, 3);
    let mut runner = start(scenario);
    assert!(announce(&mut runner, source, P1));
    runner.resolve_top();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::UnlessPayment { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    let card = *hand
        .iter()
        .find(|id| runner.state().public_revealed_cards.contains(*id))
        .unwrap();
    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .unwrap();
    settled(&runner);
    assert_eq!(runner.life(P1), 20);
    for id in &hand {
        assert_eq!(
            runner.state().objects[id].zone,
            if *id == card {
                Zone::Graveyard
            } else {
                Zone::Hand
            }
        );
    }
}

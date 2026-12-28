//! CR 701.20a: "reveal a card from your hand" shows one card its controller picked
//! (or one at random), never the whole hand, and what follows reads that card.
//! With no such card nothing is revealed, and an optional reveal isn't offered
//! (CR 608.2d).

use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const INFERNAL_TUTOR: &str = "Reveal a card from your hand. Search your library for a card with the same name as that card, reveal it, put it into your hand, then shuffle.\nHellbent \u{2014} If you have no cards in hand, instead search your library for a card, put it into your hand, then shuffle.";
const ASSEMBLY_HALL: &str = "{4}, {T}: Reveal a creature card in your hand. Search your library for a card with the same name as that card, reveal it, put it into your hand, then shuffle.";
const RETRACED_IMAGE: &str = "Reveal a card in your hand, then put that card onto the battlefield if it has the same name as a permanent.";
const PRIEST: &str = "At the beginning of your upkeep, you may reveal a Dinosaur card from your hand. If you do, you gain 2 life.\n{3}{W}{W}, Sacrifice this creature: Search your library for a Dinosaur card, reveal it, put it into your hand, then shuffle.";
const KINCALLER: &str = "When this creature enters, you may reveal a Dinosaur card from your hand. If you do or if you control another Dinosaur, you gain 3 life.";
const INVASION: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nI \u{2014} Scry 2.\nII \u{2014} Draw a card. Then you may reveal a Giant card from your hand. When you do, this Saga deals 2 damage to target opponent or planeswalker.\nIII \u{2014} The next Giant spell you cast this turn costs {2} less to cast.";
const SECRET_AGENT: &str =
    "First strike\nAt the beginning of your upkeep, reveal a card from your hand at random.";

/// The answers a test gives, and what it was asked.
#[derive(Default)]
struct Table {
    accept: bool,
    pick: Option<ObjectId>,
    offered: bool,
    picks: Vec<Vec<ObjectId>>,
    searches: Vec<Vec<ObjectId>>,
    target_prompts: usize,
    revealed: Vec<ObjectId>,
}

impl Table {
    fn act(&mut self, runner: &mut GameRunner, action: GameAction) {
        let result = runner.act(action).expect("the action is legal");
        for event in result.events {
            if let GameEvent::CardsRevealed { card_ids, .. } = event {
                self.revealed.extend(card_ids);
            }
        }
    }

    /// Answer the current prompt.
    fn step(&mut self, runner: &mut GameRunner) {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                self.offered = true;
                GameAction::DecideOptionalEffect {
                    accept: self.accept,
                }
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                let pick = self.pick.unwrap_or(cards[0]);
                self.picks.push(cards);
                GameAction::SelectCards { cards: vec![pick] }
            }
            WaitingFor::SearchChoice { player, cards, .. } => {
                assert_eq!(player, P0);
                let found = cards.iter().copied().take(1).collect();
                self.searches.push(cards);
                GameAction::SelectCards { cards: found }
            }
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(player, P0);
                self.target_prompts += 1;
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Player(P1)],
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        self.act(runner, action);
    }

    fn drive_until(&mut self, runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
        for _ in 0..80 {
            if done(runner.state()) {
                return;
            }
            self.step(runner);
        }
        panic!("never settled: {:?}", runner.state().waiting_for);
    }

    fn resolve(&mut self, runner: &mut GameRunner) {
        self.drive_until(runner, settled);
    }
}

fn settled(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn creature_in_hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_creature_to_hand(P0, name, 2, 2).id()
}

fn land_in_hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario.add_land_to_hand(P0, name).id()
}

fn cast(runner: &mut GameRunner, table: &mut Table, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    table.act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
    );
}

fn tutor(scenario: &mut GameScenario) -> ObjectId {
    for _ in 0..2 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    scenario
        .add_spell_to_hand_from_oracle(P0, "Infernal Tutor", false, INFERNAL_TUTOR)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![ManaCostShard::Black],
        })
        .id()
}

#[test]
fn infernal_tutor_reveals_one_card_and_searches_for_its_name() {
    let mut scenario = scenario();
    let spell = tutor(&mut scenario);
    let picked = creature_in_hand(&mut scenario, "Alpha");
    let others = [
        creature_in_hand(&mut scenario, "Beta"),
        land_in_hand(&mut scenario, "Plains"),
    ];
    let copy = scenario.add_card_to_library_top(P0, "Alpha");
    scenario.add_card_to_library_top(P0, "Relic");
    let mut runner = scenario.build();
    let mut table = Table {
        pick: Some(picked),
        ..Table::default()
    };
    cast(&mut runner, &mut table, spell);
    table.resolve(&mut runner);

    let [offered] = table.picks.as_slice() else {
        panic!("one pick prompt, got {:?}", table.picks);
    };
    assert_eq!(offered.len(), 3, "any card in hand: {offered:?}");
    assert_eq!(table.searches, vec![vec![copy]]);
    assert_eq!(zone(&runner, copy), Zone::Hand);
    assert!(table.revealed.contains(&picked), "{:?}", table.revealed);
    for other in others {
        assert!(!table.revealed.contains(&other), "{:?}", table.revealed);
    }
}

#[test]
fn hellbent_tutor_searches_for_any_card() {
    let mut scenario = scenario();
    let spell = tutor(&mut scenario);
    let alpha = scenario.add_card_to_library_top(P0, "Alpha");
    let relic = scenario.add_card_to_library_top(P0, "Relic");
    let mut runner = scenario.build();
    let mut table = Table::default();
    cast(&mut runner, &mut table, spell);
    table.resolve(&mut runner);

    assert!(table.picks.is_empty());
    let [offered] = table.searches.as_slice() else {
        panic!("one search, got {:?}", table.searches);
    };
    assert!(
        offered.contains(&alpha) && offered.contains(&relic),
        "{offered:?}"
    );
}

#[test]
fn assembly_hall_reveals_a_creature_card_and_nothing_without_one() {
    for has_creature in [true, false] {
        let mut scenario = scenario();
        for _ in 0..4 {
            scenario.add_basic_land(P0, ManaColor::Green);
        }
        let hall = scenario
            .add_creature(P0, "Assembly Hall", 0, 0)
            .as_artifact()
            .from_oracle_text(ASSEMBLY_HALL)
            .id();
        land_in_hand(&mut scenario, "Plains");
        let creature = has_creature.then(|| creature_in_hand(&mut scenario, "Alpha"));
        let copy = scenario.add_card_to_library_top(P0, "Alpha");
        let mut runner = scenario.build();
        let mut table = Table::default();
        table.act(
            &mut runner,
            GameAction::ActivateAbility {
                source_id: hall,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            },
        );
        table.resolve(&mut runner);

        if let Some(creature) = creature {
            assert_eq!(table.picks, vec![vec![creature]]);
            assert_eq!(table.searches, vec![vec![copy]]);
            assert_eq!(zone(&runner, copy), Zone::Hand);
        } else {
            assert!(table.picks.is_empty());
            assert!(table.revealed.is_empty(), "{:?}", table.revealed);
        }
    }
}

/// CR 201.2a: the revealed card enters only when a permanent shares its name.
#[test]
fn retraced_image_puts_the_card_in_only_on_a_name_match() {
    for (in_hand, expected) in [
        (Some("Alpha"), Zone::Battlefield),
        (Some("Beta"), Zone::Hand),
        (None, Zone::Hand),
    ] {
        let mut scenario = scenario();
        scenario.add_basic_land(P0, ManaColor::Blue);
        scenario.add_creature(P1, "Alpha", 2, 2);
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Retraced Image", false, RETRACED_IMAGE)
            .with_mana_cost(ManaCost::Cost {
                generic: 0,
                shards: vec![ManaCostShard::Blue],
            })
            .id();
        let card = in_hand.map(|name| creature_in_hand(&mut scenario, name));
        let mut runner = scenario.build();
        let mut table = Table::default();
        cast(&mut runner, &mut table, spell);
        table.resolve(&mut runner);

        if let Some(card) = card {
            assert_eq!(table.revealed, vec![card], "{in_hand:?}");
            assert_eq!(zone(&runner, card), expected, "{in_hand:?}");
        } else {
            assert!(table.revealed.is_empty(), "{:?}", table.revealed);
        }
    }
}

/// Stage P2's end step, so that passing priority reaches P0's upkeep.
fn before_p0_turn(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P2;
    state.priority_player = P2;
    state.waiting_for = WaitingFor::Priority { player: P2 };
    runner
}

fn p0_main_phase(state: &GameState) -> bool {
    state.active_player == P0 && state.phase == Phase::PreCombatMain && settled(state)
}

fn upkeep_scenario() -> GameScenario {
    let mut scenario = scenario();
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["Forest"; 3]);
    scenario
}

fn dinosaur_in_hand(scenario: &mut GameScenario, name: &str) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, 3, 3)
        .with_subtypes(vec!["Dinosaur"])
        .id()
}

#[test]
fn priest_reveals_one_dinosaur_and_is_not_offered_without_one() {
    for has_dinosaur in [true, false] {
        let mut scenario = upkeep_scenario();
        scenario.add_creature_from_oracle(P0, "Priest of the Wakening Sun", 1, 1, PRIEST);
        creature_in_hand(&mut scenario, "Alpha");
        let dinosaurs = has_dinosaur
            .then(|| ["Raptor", "Tyrant"].map(|name| dinosaur_in_hand(&mut scenario, name)));
        let mut runner = before_p0_turn(scenario);
        let life = runner.life(P0);
        let mut table = Table {
            accept: true,
            ..Table::default()
        };
        table.drive_until(&mut runner, p0_main_phase);

        assert_eq!(table.offered, has_dinosaur);
        if let Some(dinosaurs) = dinosaurs {
            assert_eq!(table.picks, vec![dinosaurs.to_vec()]);
            assert_eq!(table.revealed, vec![dinosaurs[0]]);
            assert_eq!(runner.life(P0), life + 2);
        } else {
            assert!(table.revealed.is_empty());
            assert_eq!(runner.life(P0), life);
        }
    }
}

#[test]
fn kincaller_gains_once_and_is_not_offered_without_a_dinosaur() {
    for (in_hand, on_battlefield, gained) in [
        (true, false, 3),
        (true, true, 3),
        (false, true, 3),
        (false, false, 0),
    ] {
        let mut scenario = scenario();
        if on_battlefield {
            scenario
                .add_creature(P0, "Ranging Raptors", 2, 4)
                .with_subtypes(vec!["Dinosaur"]);
        }
        let kincaller = scenario
            .add_creature_to_hand_from_oracle(P0, "Armored Kincaller", 3, 3, KINCALLER)
            .with_subtypes(vec!["Dinosaur"])
            .id();
        let dinosaur = in_hand.then(|| dinosaur_in_hand(&mut scenario, "Raptor"));
        let mut runner = scenario.build();
        let life = runner.life(P0);
        let mut table = Table {
            accept: true,
            ..Table::default()
        };
        cast(&mut runner, &mut table, kincaller);
        table.resolve(&mut runner);

        assert_eq!(table.offered, in_hand);
        assert_eq!(table.revealed, Vec::from_iter(dinosaur));
        assert_eq!(runner.life(P0), life + gained, "{in_hand} {on_battlefield}");
    }
}

fn as_saga(builder: &mut CardBuilder<'_>) -> ObjectId {
    builder
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(INVASION)
        .id()
}

/// CR 603.12: the reflexive trigger exists only when a Giant card was revealed.
#[test]
fn invasion_of_the_giants_chapter_two_triggers_only_on_a_reveal() {
    for (has_giant, accept) in [(true, true), (true, false), (false, true)] {
        let mut scenario = scenario();
        scenario.at_phase(Phase::Draw);
        scenario.with_library_top(P0, &["Forest"; 3]);
        let saga = as_saga(&mut scenario.add_creature(P0, "Invasion of the Giants", 0, 0));
        scenario.with_counter(saga, CounterType::Lore, 1);
        let giant = has_giant.then(|| {
            scenario
                .add_creature_to_hand(P0, "Hill Giant", 3, 3)
                .with_subtypes(vec!["Giant"])
                .id()
        });
        let mut runner = scenario.build();
        let life = runner.life(P1);
        let mut table = Table {
            accept,
            ..Table::default()
        };
        table.drive_until(&mut runner, p0_main_phase);

        let revealed = has_giant && accept;
        assert_eq!(table.offered, has_giant);
        assert_eq!(table.revealed.len(), usize::from(revealed));
        assert_eq!(table.revealed.first(), giant.as_ref().filter(|_| revealed));
        assert_eq!(table.target_prompts, usize::from(revealed));
        assert_eq!(runner.life(P1), if revealed { life - 2 } else { life });
    }
}

#[test]
fn goblin_secret_agent_reveals_one_random_card() {
    let mut scenario = upkeep_scenario();
    scenario.add_creature_from_oracle(P0, "Goblin Secret Agent", 2, 2, SECRET_AGENT);
    let hand = ["Alpha", "Beta", "Gamma"].map(|name| creature_in_hand(&mut scenario, name));
    let mut runner = before_p0_turn(scenario);
    let mut table = Table::default();
    table.drive_until(&mut runner, p0_main_phase);

    assert!(table.picks.is_empty());
    let [shown] = table.revealed.as_slice() else {
        panic!("one card, got {:?}", table.revealed);
    };
    assert!(hand.contains(shown));
}

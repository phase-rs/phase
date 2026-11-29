//! Benthic Anomaly: "When you cast this spell, for each opponent, choose a
//! creature that player controls. Create a token that's a copy of one of those
//! creatures, except its power is equal to the total power of those creatures,
//! its toughness is equal to the total toughness of those creatures, and it's a
//! colorless Eldrazi creature."
//!
//! The caster makes every choice (CR 608.2d), none of them a target
//! (CR 115.10a): one creature per opponent, then one of those to copy, whoever
//! controls it. The totals are the chosen creatures' current power and
//! toughness, read once when the copy is made (CR 608.2h), and become the
//! copy's copiable values (CR 707.9b). The copy is colorless (CR 105.2c) and an
//! Eldrazi creature instead of its other card types and creature types
//! (CR 205.1a), keeping its supertypes.

use engine::game::scenario::{GameRunner, GameScenario};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor, ZoneOpponentChooserPurpose};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const BENTHIC_ANOMALY: &str = "Devoid (This card has no color.)\nWhen you cast this spell, for each opponent, choose a creature that player controls. Create a token that's a copy of one of those creatures, except its power is equal to the total power of those creatures, its toughness is equal to the total toughness of those creatures, and it's a colorless Eldrazi creature.";

const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
const P2: PlayerId = PlayerId(2);

fn add_benthic_anomaly(scenario: &mut GameScenario) -> ObjectId {
    let mut builder = scenario.add_creature_to_hand(P0, "Benthic Anomaly", 7, 8);
    builder
        .from_oracle_text_with_keywords(&["Devoid"], BENTHIC_ANOMALY)
        .with_subtypes(vec!["Eldrazi", "Serpent"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 6,
        });
    builder.id()
}

/// CR 205.3m: the creature-type catalog a creature-type replacement wipes
/// against. `GameScenario` leaves it empty.
fn seed_creature_types(runner: &mut GameRunner) {
    runner.state_mut().all_creature_types = [
        "Bear", "Golem", "Wurm", "Bird", "Soldier", "Eldrazi", "Serpent",
    ]
    .into_iter()
    .map(String::from)
    .collect();
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    let pool = &mut runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P0)
        .expect("P0 exists")
        .mana_pool;
    for _ in 0..6 {
        pool.add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    pool.add(ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Benthic Anomaly is cast");
}

/// The prompts the caster answered while the stack resolved.
#[derive(Debug, Default)]
struct Prompts {
    /// Each per-opponent pool offered (CR 608.2d).
    pools: Vec<Vec<ObjectId>>,
    /// Each copy-source pick offered.
    copy_picks: Vec<Vec<ObjectId>>,
}

/// Resolve the stack, answering each per-opponent pool with `choose` and the
/// copy pick with `copy`.
fn resolve(
    runner: &mut GameRunner,
    choose: impl Fn(&[ObjectId]) -> ObjectId,
    copy: impl Fn(&[ObjectId]) -> ObjectId,
) -> Prompts {
    let mut prompts = Prompts::default();
    for _ in 0..100 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ChooseFromZoneOpponentChooser {
                candidates,
                purpose: ZoneOpponentChooserPurpose::PerPlayerChoiceOrder,
                ..
            } => {
                runner
                    .act(GameAction::ChooseZoneOpponentChooser {
                        opponent: candidates[0],
                    })
                    .expect("an order pick is accepted");
            }
            WaitingFor::ChooseFromZoneChoice { player, cards, .. } => {
                assert_eq!(player, P0, "the caster chooses for each opponent");
                let chosen = choose(&cards);
                prompts.pools.push(cards);
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![chosen],
                    })
                    .expect("a pool pick is accepted");
            }
            WaitingFor::EachPlayerCopyChosenSelection {
                player, eligible, ..
            } => {
                assert_eq!(player, P0, "the caster picks the creature to copy");
                let eligible: Vec<ObjectId> = eligible
                    .iter()
                    .map(|target| match target {
                        TargetRef::Object(id) => *id,
                        TargetRef::Player(player) => {
                            panic!("an object pick, not player {player:?}")
                        }
                    })
                    .collect();
                let chosen = copy(&eligible);
                prompts.copy_picks.push(eligible);
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(chosen)],
                    })
                    .expect("a copy pick is accepted");
            }
            WaitingFor::OptionalEffectChoice {
                player: P0,
                source_id,
                ..
            } if runner
                .state()
                .objects
                .get(&source_id)
                .is_some_and(|object| object.is_token && object.name == "Solemn Simulacrum") =>
            {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the Solemn Simulacrum token's optional search");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                let _ = runner.pass_holding_team();
            }
            _ => break,
        }
    }
    prompts
}

fn tokens(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| runner.state().objects[id].is_token)
        .collect()
}

/// The resolution finished: the stack is empty and the active player has
/// priority, with no prompt left unanswered.
fn assert_resolved(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack resolved");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "back to priority: {:?}",
        runner.state().waiting_for
    );
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort();
    ids
}

/// CR 205.1a + CR 105.2c: a colorless creature whose only creature type is
/// Eldrazi.
fn assert_colorless_eldrazi_creature(runner: &GameRunner, token: ObjectId) {
    let object = &runner.state().objects[&token];
    assert!(object.color.is_empty(), "colorless: {:?}", object.color);
    assert_eq!(object.card_types.core_types, vec![CoreType::Creature]);
    assert_eq!(object.card_types.subtypes, vec!["Eldrazi".to_string()]);
}

/// The caster chooses P1's Solemn Simulacrum (3/3 with a +1/+1 counter)
/// over Grizzly Bears and P2's Craw Wurm (6/4). The copy pick offers both
/// chosen creatures. Copying Solemn Simulacrum makes a 9/7 colorless Eldrazi
/// creature using the chosen creatures' current totals, replacing Artifact
/// and Golem.
#[test]
fn copies_one_chosen_creature_with_the_chosen_creatures_total_pt() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 300);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let golem = scenario.add_real_card(P1, "Solemn Simulacrum", Zone::Battlefield, db);
    scenario.with_counter(golem, CounterType::Plus1Plus1, 1);
    let wurm = scenario.add_real_card(P2, "Craw Wurm", Zone::Battlefield, db);
    let anomaly = add_benthic_anomaly(&mut scenario);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);

    cast(&mut runner, anomaly);
    let prompts = resolve(
        &mut runner,
        |cards| {
            if cards.contains(&golem) {
                golem
            } else {
                cards[0]
            }
        },
        |eligible| {
            assert!(eligible.contains(&golem), "{eligible:?}");
            golem
        },
    );

    let mut pools: Vec<Vec<ObjectId>> = prompts.pools.into_iter().map(sorted).collect();
    pools.sort();
    assert_eq!(
        pools,
        vec![sorted(vec![bear, golem]), vec![wurm]],
        "one pool per opponent, each holding only that opponent's creatures"
    );
    assert_eq!(
        prompts
            .copy_picks
            .iter()
            .cloned()
            .map(sorted)
            .collect::<Vec<_>>(),
        vec![sorted(vec![golem, wurm])],
        "the copy pick offers exactly the chosen creatures, across controllers"
    );
    assert_resolved(&runner);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = tokens[0];
    let object = &runner.state().objects[&token];
    assert_eq!(object.name, "Solemn Simulacrum");
    assert_eq!(object.controller, P0);
    assert_eq!((object.power, object.toughness), (Some(9), Some(7)));
    assert!(
        object.counters.is_empty(),
        "counters aren't copied: {:?}",
        object.counters
    );
    assert_colorless_eldrazi_creature(&runner, token);
}

/// Commander Eesha is the sole chosen creature and is copied without a copy
/// prompt. The 2/4 copy keeps Eesha's legendary supertype and flying.
#[test]
fn a_single_chosen_creature_is_copied_with_its_supertypes_kept() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let eesha = scenario.add_real_card(P1, "Commander Eesha", Zone::Battlefield, db);
    let anomaly = add_benthic_anomaly(&mut scenario);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);

    cast(&mut runner, anomaly);
    let prompts = resolve(
        &mut runner,
        |cards| cards[0],
        |eligible| panic!("no copy prompt for a single chosen creature: {eligible:?}"),
    );
    assert_eq!(
        prompts.pools,
        vec![vec![eesha]],
        "one pool, for the one opponent"
    );
    assert!(prompts.copy_picks.is_empty());

    assert_resolved(&runner);
    let tokens = tokens(&runner);
    assert_eq!(tokens.len(), 1, "one token copy");
    let token = tokens[0];
    let object = &runner.state().objects[&token];
    assert_eq!(object.name, "Commander Eesha");
    assert_eq!((object.power, object.toughness), (Some(2), Some(4)));
    assert!(object.card_types.supertypes.contains(&Supertype::Legendary));
    assert!(object.has_keyword(&Keyword::Flying));
    assert_colorless_eldrazi_creature(&runner, token);
}

/// CR 608.2d + CR 609.3: an opponent with no creature has nothing chosen for
/// them, so only the other opponent's Grizzly Bears is chosen and copied.
/// With no opposing creature at all, nothing is copied.
#[test]
fn an_opponent_without_creatures_adds_nothing() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = GameScenario::new_n_player(3, 301);
    scenario.at_phase(Phase::PreCombatMain);
    let bear = scenario.add_real_card(P2, "Grizzly Bears", Zone::Battlefield, db);
    let anomaly = add_benthic_anomaly(&mut scenario);
    let mut runner = scenario.build();
    seed_creature_types(&mut runner);

    cast(&mut runner, anomaly);
    let prompts = resolve(
        &mut runner,
        |cards| cards[0],
        |eligible| panic!("no copy prompt: {eligible:?}"),
    );
    assert_eq!(
        prompts.pools,
        vec![vec![bear]],
        "only the opponent with a creature is offered a pool"
    );
    assert_resolved(&runner);
    let created = tokens(&runner);
    assert_eq!(created.len(), 1, "one token copy");
    let object = &runner.state().objects[&created[0]];
    assert_eq!(object.name, "Grizzly Bears");
    assert_eq!((object.power, object.toughness), (Some(2), Some(2)));

    let mut scenario = GameScenario::new_n_player(3, 302);
    scenario.at_phase(Phase::PreCombatMain);
    let anomaly = add_benthic_anomaly(&mut scenario);
    let mut runner = scenario.build();
    cast(&mut runner, anomaly);
    resolve(
        &mut runner,
        |cards| panic!("no pool prompt: {cards:?}"),
        |eligible| panic!("no copy prompt: {eligible:?}"),
    );
    assert_resolved(&runner);
    assert!(tokens(&runner).is_empty(), "nothing to copy");
    assert!(
        runner.state().battlefield.contains(&anomaly),
        "reach: Benthic Anomaly itself resolved"
    );
}

//! The printed attack trigger chooses during resolution, then watches that object.

use crate::support::{advance_until_stack_empty_and_collect_events, shared_card_db};
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{DelayedTriggerCondition, TargetFilter, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use std::path::Path;

const HERO: &str = "Optimus Prime, Hero";
const LEADER: &str = "Optimus Prime, Autobot Leader";

fn cast_converted(mut scenario: GameScenario) -> (GameRunner, ObjectId) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/optimus_prime_hero_mtmte_atomic.json");
    let db = CardDatabase::from_mtgjson(&path).unwrap();
    scenario.at_phase(Phase::PreCombatMain);
    let prime = scenario.add_real_card(P0, HERO, Zone::Hand, &db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Red,
            ManaType::White,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), &db);
    // CR 702.162a + CR 702.161a: cast converted, then living metal applies on our turn.
    runner
        .cast(prime)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .resolve();
    let vehicle = &runner.state().objects[&prime];
    assert!(vehicle.transformed);
    assert_eq!(vehicle.name, LEADER);
    assert!(vehicle.card_types.core_types.contains(&CoreType::Creature));
    runner.advance_to_combat();
    (runner, prime)
}

fn assert_choice(runner: &GameRunner, prime: ObjectId, chosen: ObjectId) {
    assert!(runner.state().stack.is_empty());
    let creature = &runner.state().objects[&chosen];
    assert_eq!(creature.power(Reader::Outside), Some(3));
    assert_eq!(creature.toughness(Reader::Outside), Some(3));
    assert!(creature.keywords.contains(&Keyword::Trample));
    let [watcher] = runner.state().delayed_triggers.as_slice() else {
        panic!("expected one watcher")
    };
    assert_eq!(watcher.source_id, prime);
    assert_eq!(watcher.controller, P0);
    // CR 400.7 + CR 603.7c: a zone round trip cannot inherit this watch.
    let pin = watcher
        .ability
        .context
        .delayed_watch_incarnation
        .expect("chosen incarnation");
    assert_eq!(
        (pin.object_id, pin.incarnation),
        (chosen, creature.incarnation)
    );
    assert!(!watcher.one_shot);
    let DelayedTriggerCondition::WheneverEvent { trigger, .. } = &watcher.condition else {
        panic!("expected repeating watcher")
    };
    assert_eq!(
        trigger.valid_source,
        Some(TargetFilter::SpecificObject { id: chosen })
    );
}

fn hits(events: &[GameEvent], attacker: ObjectId) -> Vec<(TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat: true,
                ..
            } if *source_id == attacker => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

fn conversions(events: &[GameEvent], prime: ObjectId) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::Transformed { object_id } if *object_id == prime),
        )
        .count()
}

/// CR 510.4 + CR 603.7b + CR 701.28e: both hits trigger, only the first converts.
#[test]
fn unique_minimum_double_strike_converts_once() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    let ace = scenario.add_real_card(P0, "Fencing Ace", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P0, "Wall of Stone", Zone::Battlefield, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(ace, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    assert_choice(&runner, prime, ace);
    assert!(!runner.state().objects[&wall]
        .keywords
        .contains(&Keyword::Trample));
    // With no defending creatures the engine can submit the empty declaration.
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && runner.state().phase == Phase::DeclareAttackers
    {
        runner.pass_both_players();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).unwrap();
    }
    // AbilityTriggered events require an observer. Inspect each actual
    // stack entry before passing priority to resolve that damage step.
    for expected_conversions in [1, 0] {
        let mut damage = Vec::new();
        for _ in 0..8 {
            if !runner.state().stack.is_empty() || runner.state().phase == Phase::EndCombat {
                break;
            }
            damage.extend(runner.pass_holding_team().unwrap());
        }
        assert_eq!(hits(&damage, ace), [(TargetRef::Player(P1), 3)]);
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(runner.state().stack[0].source_id, prime);
        assert_eq!(runner.state().stack[0].controller, P0);
        let resolved = advance_until_stack_empty_and_collect_events(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(conversions(&resolved, prime), expected_conversions);
        assert_eq!(runner.state().objects[&prime].name, HERO);
    }
    let end = runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert!(hits(end.events(), ace).is_empty());
    assert_eq!(conversions(end.events(), prime), 0);
    // CR 514.2: the watcher survives both hits and expires at cleanup.
    assert_eq!(runner.state().delayed_triggers.len(), 1);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(!runner.state().objects[&ace]
        .keywords
        .contains(&Keyword::Trample));
}

fn tied_attack(block_chosen: bool) {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    let other = scenario.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let chosen = scenario.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let wall = scenario.add_real_card(P1, "Wall of Stone", Zone::Battlefield, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[
            (other, AttackTarget::Player(P1)),
            (chosen, AttackTarget::Player(P1)),
        ])
        .unwrap();
    runner.resolve_top();
    // CR 701.39a: the controller must choose exactly one of the tied creatures.
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseFromZoneChoice { cards, count: 1, up_to: false, player: P0, .. } if cards.len() == 2 && cards.contains(&chosen) && cards.contains(&other))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .unwrap();
    assert_choice(&runner, prime, chosen);
    assert!(!runner.state().objects[&other]
        .keywords
        .contains(&Keyword::Trample));
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner.pass_holding_team().unwrap();
    }
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "{:?} {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
    let blocked = if block_chosen { chosen } else { other };
    runner.declare_blockers(&[(wall, blocked)]).unwrap();
    let outcome = runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    let recipient = |id| {
        if id == blocked {
            TargetRef::Object(wall)
        } else {
            TargetRef::Player(P1)
        }
    };
    assert_eq!(hits(outcome.events(), chosen), [(recipient(chosen), 3)]);
    assert_eq!(hits(outcome.events(), other), [(recipient(other), 1)]);
    assert_eq!(
        conversions(outcome.events(), prime),
        usize::from(!block_chosen)
    );
    assert_eq!(
        runner.state().objects[&prime].name,
        if block_chosen { LEADER } else { HERO }
    );
}

#[test]
fn unchosen_attacker_connecting_does_not_convert() {
    tied_attack(true);
}

#[test]
fn chosen_attacker_connecting_converts() {
    tied_attack(false);
}

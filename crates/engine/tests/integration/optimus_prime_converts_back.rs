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
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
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
    let creature = &runner.state().objects[&chosen];
    assert_eq!(creature.power(Reader::Outside), Some(3));
    assert_eq!(creature.toughness(Reader::Outside), Some(3));
    assert_riders(runner, prime, chosen);
}

fn assert_riders(runner: &GameRunner, prime: ObjectId, chosen: ObjectId) {
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let creature = &runner.state().objects[&chosen];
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

fn choose_tied(runner: &mut GameRunner, chosen: ObjectId, other: ObjectId) {
    // CR 701.39a: the controller must choose exactly one of the tied creatures.
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::ChooseFromZoneChoice { cards, count: 1, up_to: false, player: P0, .. } if cards.len() == 2 && cards.contains(&chosen) && cards.contains(&other))
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![chosen],
        })
        .unwrap();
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
    choose_tied(&mut runner, chosen, other);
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

fn pass_to_damage(runner: &mut GameRunner) -> Vec<GameEvent> {
    for _ in 0..8 {
        let events = runner.pass_holding_team().unwrap();
        if runner.state().phase == Phase::CombatDamage {
            return events;
        }
    }
    panic!("expected combat damage")
}

/// CR 614.9 + CR 603.2c + CR 603.7b: redirected combat damage hits two
/// players in one step, so the same duration-bearing watch fires twice.
#[test]
fn split_combat_damage_triggers_twice_in_one_step() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    // Eye Collector's own triggers make the ordering choice observable.
    let attacker = scenario.add_real_card(P0, "Eye Collector", Zone::Battlefield, db);
    let redirect = scenario.add_real_card(P1, "Harm's Way", Zone::Hand, db);
    scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    assert_choice(&runner, prime, attacker);
    runner.act(GameAction::PassPriority).unwrap();
    let cast = runner.cast(redirect).target_player(P0).resolve();
    assert!(
        matches!(cast.final_waiting_for(), WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&attacker))
    );
    runner
        .act(GameAction::ChooseDamageSource { source: attacker })
        .unwrap();
    assert_eq!(runner.state().objects[&redirect].zone, Zone::Graveyard);
    let damage = pass_to_damage(&mut runner);
    let dealt = hits(&damage, attacker);
    assert_eq!(dealt.len(), 2);
    assert!(dealt.contains(&(TargetRef::Player(P0), 2)));
    assert!(dealt.contains(&(TargetRef::Player(P1), 1)));
    // CR 510.2 + CR 603.3b: both hits must be available together for
    // ordering. A later priority scan can otherwise mask a missed firing.
    let WaitingFor::OrderTriggers {
        player: P0,
        triggers,
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected simultaneous triggers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(triggers.iter().filter(|t| t.source_id == prime).count(), 2);
    let order = (0..triggers.len()).rev().collect();
    runner.act(GameAction::OrderTriggers { order }).unwrap();
    let entries = runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == prime)
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 2);
    for entry in entries {
        assert_eq!(entry.controller, P0);
        assert!(matches!(
            entry.kind,
            StackEntryKind::TriggeredAbility { .. }
        ));
    }
    // CR 701.28e: the first conversion prevents the second.
    let end = runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(conversions(end.events(), prime), 1);
    assert_eq!(runner.state().objects[&prime].name, HERO);
}

/// CR 400.7 + CR 603.7c: the Goblin that returns is a new object, even
/// though its storage ID is unchanged.
#[test]
fn returned_attacker_does_not_inherit_the_watch() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    let goblin = scenario.add_real_card(P0, "Raging Goblin", Zone::Battlefield, db);
    let other = scenario.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let blink = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    let assault = scenario.add_real_card(P0, "Relentless Assault", Zone::Hand, db);
    scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(other, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    choose_tied(&mut runner, goblin, other);
    assert_choice(&runner, prime, goblin);
    let old = runner.state().delayed_triggers[0]
        .ability
        .context
        .delayed_watch_incarnation
        .unwrap();
    runner.cast(blink).target_objects(&[goblin]).resolve();
    let returned = &runner.state().objects[&old.object_id];
    assert_eq!(returned.zone, Zone::Battlefield);
    assert_ne!(returned.incarnation, old.incarnation);
    runner.combat_damage();
    runner.advance_to_phase(Phase::PostCombatMain);
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    runner.cast(assault).resolve();
    runner.advance_to_combat();
    // CR 702.10b: haste lets the returned Goblin attack immediately.
    runner
        .declare_attackers(&[(goblin, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    choose_tied(&mut runner, other, goblin);
    let watches = &runner.state().delayed_triggers;
    assert_eq!(watches.len(), 2);
    assert!(watches
        .iter()
        .any(|w| w.ability.context.delayed_watch_incarnation == Some(old)));
    assert!(watches.iter().any(|w| w
        .ability
        .context
        .delayed_watch_incarnation
        .is_some_and(|pin| pin.object_id == other)));
    let damage = pass_to_damage(&mut runner);
    assert_eq!(hits(&damage, goblin), [(TargetRef::Player(P1), 1)]);
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let end = runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(conversions(end.events(), prime), 0);
    assert_eq!(runner.state().objects[&prime].name, LEADER);
}

/// CR 616.1: applying the doubler before the extra counter gives 2 × 2 + 1.
#[test]
fn ordered_counter_replacements_resume_both_riders() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    let chosen = scenario.add_real_card(P0, "Memnite", Zone::Battlefield, db);
    let scales = scenario.add_real_card(P0, "Hardened Scales", Zone::Battlefield, db);
    let evolution = scenario.add_real_card(P0, "Branching Evolution", Zone::Battlefield, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(chosen, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    let WaitingFor::ReplacementChoice {
        player: P0,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected P0 to order the counter replacements")
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|c| c.source_id == scales));
    let index = candidates
        .iter()
        .position(|c| c.source_id == evolution)
        .unwrap();
    runner.act(GameAction::ChooseReplacement { index }).unwrap();
    assert_eq!(
        runner.state().objects[&chosen]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&5)
    );
    assert_riders(&runner, prime, chosen);
    let end = runner.combat_damage();
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(hits(end.events(), chosen), [(TargetRef::Player(P1), 6)]);
    assert_eq!(conversions(end.events(), prime), 1);
    assert_eq!(runner.state().objects[&prime].name, HERO);
}

/// CR 701.39a + CR 609.3: impossible placement does not undo the choice.
#[test]
fn prevented_counter_placement_preserves_both_riders() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    let chosen = scenario.add_real_card(P0, "Melira's Keepers", Zone::Battlefield, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(chosen, AttackTarget::Player(P1))])
        .unwrap();
    runner.resolve_top();
    assert!(runner.state().objects[&chosen]
        .counters(Reader::Outside)
        .is_empty());
    assert_riders(&runner, prime, chosen);
}

#[test]
fn exiling_the_only_creature_in_response_leaves_no_bolster_choice() {
    let db = shared_card_db().unwrap();
    let mut scenario = GameScenario::new();
    // CR 702.10b: Fervor lets the freshly cast Leader attack this turn.
    scenario.add_real_card(P0, "Fervor", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Plains", Zone::Battlefield, db);
    let swords = scenario.add_real_card(P1, "Swords to Plowshares", Zone::Hand, db);
    let (mut runner, prime) = cast_converted(scenario);
    runner
        .declare_attackers(&[(prime, AttackTarget::Player(P1))])
        .unwrap();
    assert_eq!(runner.state().stack.len(), 1);
    let attack = &runner.state().stack[0];
    assert_eq!(attack.source_id, prime);
    assert!(matches!(
        attack.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    let attack_id = attack.id;

    runner.act(GameAction::PassPriority).unwrap();
    let cast = runner.cast(swords).target_objects(&[prime]).commit();
    assert_eq!(cast.state().stack.len(), 2);
    runner.resolve_top();
    // CR 113.7a: the attack trigger remains on the stack without its source.
    let state = runner.state();
    assert_eq!(state.objects[&prime].zone, Zone::Exile);
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, attack_id);
    // CR 701.39a: the only remaining creature belongs to the opponent.
    let creatures: Vec<_> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            state.objects[id]
                .card_types
                .core_types
                .contains(&CoreType::Creature)
        })
        .collect();
    assert_eq!(creatures, [bears]);
    assert_eq!(state.objects[&bears].controller, P1);

    runner.resolve_top();
    let state = runner.state();
    assert!(state.stack.is_empty());
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.objects[&bears].counters(Reader::Outside).is_empty());
    assert!(!state.objects[&bears].keywords.contains(&Keyword::Trample));
    assert!(state.delayed_triggers.is_empty());
}

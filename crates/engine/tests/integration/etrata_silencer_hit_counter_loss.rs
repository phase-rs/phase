//! Etrata, the Silencer: "That player loses the game if they own three or more
//! exiled cards with hit counters on them" (phase-rs/phase#10728).
//!
//! Every row has three players so the source-owner shuffle stays observable
//! after a loss. Card text is verbatim from MTGJSON.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::parse_counter_type;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const ETRATA: &str = "Etrata can't be blocked.\nWhenever Etrata deals combat damage to a player, exile target creature that player controls and put a hit counter on that card. That player loses the game if they own three or more exiled cards with hit counters on them. Etrata's owner shuffles Etrata into their library.";
const MIRROR_GALLERY: &str = "The \"legend rule\" doesn't apply.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 card A", "P0 card B"]);
    scenario.with_library_top(P1, &["P1 card A", "P1 card B"]);
    scenario.with_library_top(P2, &["P2 card A", "P2 card B"]);
    scenario
}

fn add_etrata(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(owner, "Etrata, the Silencer", 3, 5, ETRATA)
        .as_legendary()
        .controlled_by(P0)
        .id()
}

fn add_exiled(scenario: &mut GameScenario, owner: PlayerId, counter: Option<&str>) {
    let card = scenario.add_creature_to_exile(owner, "Prior", 2, 2).id();
    if let Some(counter) = counter {
        scenario.with_counter(card, parse_counter_type(counter), 1);
    }
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner
        .act(action)
        .expect("the prompted action is legal")
        .events
}

/// Declare the attacks and pass until the engine asks for a trigger decision or
/// combat ends.
fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(attacks)
        .expect("Etrata can attack")
        .events;
    for _ in 0..32 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. }
                if matches!(
                    runner.state().phase,
                    Phase::EndCombat | Phase::PostCombatMain
                ) =>
            {
                break
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: Vec::new(),
            },
            _ => break,
        };
        events.extend(act(runner, action));
    }
    events
}

/// Answer one target prompt, requiring exactly the `legal` set.
fn choose(runner: &mut GameRunner, legal: [ObjectId; 2], target: ObjectId) -> Vec<GameEvent> {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Etrata's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    assert_eq!(target_slots[0].legal_targets.len(), 2);
    for candidate in legal {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(candidate)));
    }
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        },
    )
}

fn settle(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..32 {
        if runner.state().stack.is_empty() {
            break;
        }
        events.extend(act(runner, GameAction::PassPriority));
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn losers(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerLost { player_id, .. } | GameEvent::PlayerEliminated { player_id } => {
                Some(*player_id)
            }
            _ => None,
        })
        .collect()
}

fn shufflers(events: &[GameEvent]) -> Vec<PlayerId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action: PlayerActionKind::ShuffledLibrary,
                ..
            } => Some(*player_id),
            _ => None,
        })
        .collect()
}

fn exile_position(events: &[GameEvent], card: ObjectId) -> usize {
    events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::ZoneChanged {
                    object_id,
                    from: Some(Zone::Battlefield),
                    to: Zone::Exile,
                    ..
                } if *object_id == card
            )
        })
        .expect("the targeted creature is exiled")
}

fn hit_counter_position(events: &[GameEvent], card: ObjectId) -> usize {
    let hit = parse_counter_type("hit");
    events
        .iter()
        .position(|event| {
            matches!(
                event,
                GameEvent::CounterAdded {
                    object_id,
                    counter_type,
                    ..
                } if *object_id == card && *counter_type == hit
            )
        })
        .expect("a hit counter is put on the exiled card")
}

/// The source went to `owner`'s library and only that player shuffled.
fn assert_shuffled_home(
    runner: &GameRunner,
    events: &[GameEvent],
    etrata: ObjectId,
    owner: PlayerId,
) {
    assert_eq!(runner.state().objects[&etrata].zone, Zone::Library);
    assert!(runner.state().players[owner.0 as usize]
        .library
        .contains(&etrata));
    let shuffled = shufflers(events);
    assert!(!shuffled.is_empty());
    assert!(
        shuffled.iter().all(|player| *player == owner),
        "{shuffled:?}"
    );
}

#[test]
fn first_hit_does_not_lose() {
    let mut scenario = scenario();
    let etrata = add_etrata(&mut scenario, P0);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    // Only one of P1's prior exiled cards has a hit counter.
    for counter in [Some("hit"), None, None, Some("charge")] {
        add_exiled(&mut scenario, P1, counter);
    }
    // Another player's hit cards do not count against P1.
    for _ in 0..3 {
        add_exiled(&mut scenario, P2, Some("hit"));
    }
    let mut runner = scenario.build();

    let mut events = attack(&mut runner, &[(etrata, AttackTarget::Player(P1))]);
    events.extend(choose(&mut runner, [victim, other], victim));
    settle(&mut runner, &mut events);

    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(
        runner.state().objects[&victim]
            .counters(Reader::Outside)
            .get(&parse_counter_type("hit")),
        Some(&1)
    );
    assert_shuffled_home(&runner, &events, etrata, P0);
    assert!(losers(&events).is_empty(), "{:?}", losers(&events));
}

/// CR 608.2c: the count is read after the counter is placed.
#[test]
fn third_owned_card_loses() {
    let mut scenario = scenario();
    let etrata = add_etrata(&mut scenario, P2);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    for _ in 0..2 {
        add_exiled(&mut scenario, P1, Some("hit"));
    }
    let mut runner = scenario.build();

    let mut events = attack(&mut runner, &[(etrata, AttackTarget::Player(P1))]);
    events.extend(choose(&mut runner, [victim, other], victim));
    settle(&mut runner, &mut events);

    let loss = events
        .iter()
        .position(
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P1),
        )
        .expect("the third owned card with a hit counter loses the game");
    let exile = exile_position(&events, victim);
    let counter = hit_counter_position(&events, victim);
    assert!(exile < counter && counter < loss);
    assert!(losers(&events).iter().all(|player| *player == P1));
    assert_shuffled_home(&runner, &events, etrata, P2);
}

/// CR 108.3: a stolen creature counts for its owner, and cards exiled by an
/// earlier Etrata count too.
#[test]
fn ownership_decides_and_earlier_etratas_count() {
    let mut scenario = scenario();
    scenario.add_artifact_from_oracle(P0, "Mirror Gallery", MIRROR_GALLERY);
    let first = add_etrata(&mut scenario, P0);
    let second = add_etrata(&mut scenario, P0);
    let stolen = scenario
        .add_creature(P2, "Stolen", 2, 2)
        .controlled_by(P1)
        .id();
    let p1_other = scenario.add_creature(P1, "P1 other", 2, 2).id();
    let p2_victim = scenario.add_creature(P2, "P2 victim", 2, 2).id();
    let p2_other = scenario.add_creature(P2, "P2 other", 2, 2).id();
    for _ in 0..2 {
        add_exiled(&mut scenario, P1, Some("hit"));
    }
    add_exiled(&mut scenario, P2, Some("hit"));
    let mut runner = scenario.build();

    let mut events = attack(
        &mut runner,
        &[
            (first, AttackTarget::Player(P1)),
            (second, AttackTarget::Player(P2)),
        ],
    );
    // CR 603.3b: put the first Etrata's ability on top so it resolves first.
    let order = match &runner.state().waiting_for {
        WaitingFor::OrderTriggers { triggers, .. } => {
            let index = |source: ObjectId| {
                triggers
                    .iter()
                    .position(|trigger| trigger.source_id == source)
                    .expect("both Etratas triggered")
            };
            vec![index(second), index(first)]
        }
        other => panic!("expected the trigger ordering prompt, got {other:?}"),
    };
    events.extend(act(&mut runner, GameAction::OrderTriggers { order }));
    for _ in 0..2 {
        let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
        else {
            panic!(
                "expected a target prompt, got {:?}",
                runner.state().waiting_for
            );
        };
        let is_first = target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(stolen));
        let chosen = if is_first {
            choose(&mut runner, [stolen, p1_other], stolen)
        } else {
            choose(&mut runner, [p2_victim, p2_other], p2_victim)
        };
        events.extend(chosen);
    }
    settle(&mut runner, &mut events);

    assert!(exile_position(&events, stolen) < exile_position(&events, p2_victim));
    for etrata in [first, second] {
        assert_shuffled_home(&runner, &events, etrata, P0);
    }
    let lost = losers(&events);
    assert!(!lost.is_empty(), "P2 owns three cards with hit counters");
    assert!(lost.iter().all(|player| *player == P2), "{lost:?}");
}

/// CR 108.2b: a token isn't a card.
#[test]
fn exiled_token_is_not_a_card() {
    let mut scenario = scenario();
    let etrata = add_etrata(&mut scenario, P0);
    let token = scenario.add_creature(P1, "Token", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    for _ in 0..2 {
        add_exiled(&mut scenario, P1, Some("hit"));
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&token)
        .expect("the token exists")
        .is_token = true;

    let mut events = attack(&mut runner, &[(etrata, AttackTarget::Player(P1))]);
    events.extend(choose(&mut runner, [token, other], token));
    settle(&mut runner, &mut events);

    hit_counter_position(&events, token);
    assert_shuffled_home(&runner, &events, etrata, P0);
    assert!(losers(&events).is_empty(), "{:?}", losers(&events));
}

/// CR 608.2b: with its only target illegal, the ability doesn't resolve.
#[test]
fn illegal_target_does_nothing() {
    let mut scenario = scenario();
    let etrata = add_etrata(&mut scenario, P0);
    let victim = scenario.add_creature(P1, "Victim", 2, 2).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    scenario.add_basic_land(P1, ManaColor::Blue);
    for _ in 0..3 {
        add_exiled(&mut scenario, P1, Some("hit"));
    }
    let mut runner = scenario.build();

    let mut events = attack(&mut runner, &[(etrata, AttackTarget::Player(P1))]);
    events.extend(choose(&mut runner, [victim, other], victim));
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.source_id == etrata)
        .expect("Etrata's trigger is on the stack");
    assert_eq!(
        entry.ability().expect("a triggered ability").targets,
        [TargetRef::Object(victim)]
    );
    events.extend(act(&mut runner, GameAction::PassPriority));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(unsummon).target_object(victim).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Hand);
    settle(&mut runner, &mut events);

    assert_eq!(runner.state().objects[&etrata].zone, Zone::Battlefield);
    assert!(shufflers(&events).is_empty());
    assert!(losers(&events).is_empty(), "{:?}", losers(&events));
}

/// CR 603.3d: with no legal target, the ability is removed from the stack.
#[test]
fn no_creature_no_ability() {
    let mut scenario = scenario();
    let etrata = add_etrata(&mut scenario, P0);
    for _ in 0..3 {
        add_exiled(&mut scenario, P1, Some("hit"));
    }
    let mut runner = scenario.build();
    let life = runner.state().players[1].life;

    let events = attack(&mut runner, &[(etrata, AttackTarget::Player(P1))]);

    assert_eq!(runner.state().players[1].life, life - 3);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().objects[&etrata].zone, Zone::Battlefield);
    assert!(shufflers(&events).is_empty());
    assert!(losers(&events).is_empty(), "{:?}", losers(&events));
}

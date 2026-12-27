//! Firkraag, Cunning Instigator.
//!
//! The attack trigger: "Whenever one or more Dragons you control attack an
//! opponent, goad target creature that player controls." Kaalia of the Vast is the
//! other printed card with an "attacks an opponent" trigger head.
//!
//! CR references:
//!   - CR 508.3a: an attack on a player is not an attack on a planeswalker or
//!     battle.
//!   - CR 603.2c: each attacked opponent is its own occurrence.
//!   - CR 508.5a + CR 508.7a: "that player" is the one player declared as attacked.
//!   - CR 701.15a: goad.

use std::collections::HashSet;

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const FIRKRAAG: &str = "Flying, haste\nWhenever one or more Dragons you control attack an opponent, goad target creature that player controls.\nWhenever a creature deals combat damage to one of your opponents, if that creature had to attack this combat, you put a +1/+1 counter on Firkraag and you draw a card.";
const KAALIA: &str = "Flying\nWhenever Kaalia attacks an opponent, you may put an Angel, Demon, or Dragon creature card from your hand onto the battlefield tapped and attacking that opponent.";
const SHIVAN_DRAGON: &str = "Flying\n{R}: This creature gets +1/+0 until end of turn.";
const JACE_BELEREN: &str = "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";

fn add_jace(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(player, "Jace Beleren", "Jace", 3, JACE_BELEREN)
        .as_planeswalker_with_loyalty("Jace", 3)
        .id()
}

/// Three players. P0 controls Firkraag, Shivan Dragon and Grizzly Bears; P1 and P2
/// control two creatures each, so every goad trigger asks for its target; P1 also
/// controls Jace Beleren.
struct Board {
    runner: GameRunner,
    firkraag: ObjectId,
    shivan: ObjectId,
    bears: ObjectId,
    jace: ObjectId,
    p1_creatures: Vec<ObjectId>,
    p2_creatures: Vec<ObjectId>,
}

fn board() -> Board {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let firkraag = scenario
        .add_creature_from_oracle(P0, "Firkraag, Cunning Instigator", 3, 3, FIRKRAAG)
        .with_subtypes(vec!["Dragon"])
        .id();
    let shivan = scenario
        .add_creature_from_oracle(P0, "Shivan Dragon", 5, 5, SHIVAN_DRAGON)
        .with_subtypes(vec!["Dragon"])
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut two_creatures = |player| {
        vec![
            scenario.add_creature(player, "Grizzly Bears", 2, 2).id(),
            scenario.add_creature(player, "Hill Giant", 3, 3).id(),
        ]
    };
    let p1_creatures = two_creatures(P1);
    let p2_creatures = two_creatures(P2);
    let jace = add_jace(&mut scenario, P1);
    Board {
        runner: scenario.build(),
        firkraag,
        shivan,
        bears,
        jace,
        p1_creatures,
        p2_creatures,
    }
}

/// P0 declares `attacks`.
fn declare(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.advance_to_combat();
    runner
        .declare_attackers(attacks)
        .expect("the attack is legal");
    assert_eq!(
        runner
            .state()
            .combat
            .as_ref()
            .map(|combat| combat.attackers.len()),
        Some(attacks.len()),
        "reach guard: the attack is declared"
    );
}

/// Resolve the attack triggers. Returns the creatures each goad trigger offered as
/// its target, sorted, and takes the first legal one each time.
fn resolve_goads(runner: &mut GameRunner) -> Vec<Vec<ObjectId>> {
    let mut offered = Vec::new();
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::TriggerTargetSelection { target_slots, .. } => {
                assert_eq!(target_slots.len(), 1, "goad has one target");
                let mut creatures: Vec<ObjectId> = target_slots[0]
                    .legal_targets
                    .iter()
                    .map(|target| match target {
                        TargetRef::Object(id) => *id,
                        other => panic!("goad offered {other:?}"),
                    })
                    .collect();
                creatures.sort();
                offered.push(creatures);
                runner
                    .choose_first_legal_target()
                    .expect("choose the goad target");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                offered.sort();
                return offered;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving goad triggers: {other:?}"),
        }
    }
    panic!("the goad triggers did not resolve");
}

/// How many of `creatures` are goaded. Every goad here is P0's.
fn goaded(runner: &GameRunner, creatures: &[ObjectId]) -> usize {
    creatures
        .iter()
        .map(|id| &runner.state().objects[id].goaded_by)
        .filter(|goaders| !goaders.is_empty())
        .inspect(|goaders| assert_eq!(**goaders, HashSet::from([P0])))
        .count()
}

/// CR 603.2c: Dragons attacking two opponents make two triggers, and each goads a
/// creature of its own attacked opponent.
#[test]
fn dragons_attacking_two_opponents_goad_a_creature_of_each() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Player(P1)),
            (board.shivan, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p1_creatures.clone(), board.p2_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 1);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 1);
}

/// CR 603.2c: "one or more Dragons" attacking one opponent are one occurrence, and
/// a non-Dragon attacking the other opponent adds none.
#[test]
fn dragons_attacking_one_opponent_trigger_once() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Player(P1)),
            (board.shivan, AttackTarget::Player(P1)),
            (board.bears, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p1_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 1);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 0);
}

/// CR 508.3a: a planeswalker an opponent controls is not that opponent. Firkraag
/// attacks P1's Jace; only Shivan Dragon attacks a player.
#[test]
fn a_dragon_attacking_a_planeswalker_does_not_count() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[
            (board.firkraag, AttackTarget::Planeswalker(board.jace)),
            (board.shivan, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        vec![board.p2_creatures.clone()]
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 0);
    assert_eq!(goaded(&board.runner, &board.p2_creatures), 1);
}

/// CR 508.3a: no Dragon attacks a player, so nothing triggers. The row above is the
/// positive: the same Firkraag triggers once a Dragon attacks one.
#[test]
fn dragons_attacking_only_a_planeswalker_do_not_trigger() {
    let mut board = board();
    declare(
        &mut board.runner,
        &[(board.firkraag, AttackTarget::Planeswalker(board.jace))],
    );
    assert_eq!(
        resolve_goads(&mut board.runner),
        Vec::<Vec<ObjectId>>::new()
    );
    assert_eq!(goaded(&board.runner, &board.p1_creatures), 0);
}

/// Turn a battlefield creature into a Siege with the given protector (CR 310.9b).
/// Local copy of the helper in `attacked_player_referent.rs`.
fn make_into_siege(runner: &mut GameRunner, id: ObjectId, protector: PlayerId, defense: u32) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.clear();
    obj.card_types.core_types.push(CoreType::Battle);
    obj.card_types.subtypes = vec!["Siege".to_string()];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(None);
    obj.set_toughness(None);
    obj.set_copiable_base_power(None);
    obj.set_copiable_base_toughness(None);
    obj.set_defense(Some(defense));
    obj.base_defense = Some(defense);
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// Kaalia attacks what `pick` returns, given P1's Jace and a Siege P1 protects. If
/// she triggers, P0 accepts. Returns the board and the Shivan Dragon that began in
/// P0's hand.
fn kaalia_attacks(pick: fn(ObjectId, ObjectId) -> AttackTarget) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kaalia = scenario
        .add_creature_from_oracle(P0, "Kaalia of the Vast", 2, 2, KAALIA)
        .id();
    let shivan = scenario
        .add_creature_to_hand_from_oracle(P0, "Shivan Dragon", 5, 5, SHIVAN_DRAGON)
        .with_subtypes(vec!["Dragon"])
        .id();
    let jace = add_jace(&mut scenario, P1);
    let siege = scenario.add_creature(P0, "Siege Stand-in", 0, 0).id();
    let mut runner = scenario.build();
    make_into_siege(&mut runner, siege, P1, 5);
    declare(&mut runner, &[(kaalia, pick(jace, siege))]);
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept Kaalia's may");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                return (runner, shivan);
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("unexpected prompt while resolving Kaalia: {other:?}"),
        }
    }
    panic!("Kaalia's trigger did not resolve");
}

/// Kaalia ruling: "Kaalia's ability doesn't trigger if it attacks a planeswalker or
/// battle."
#[test]
fn kaalia_triggers_on_an_opponent_but_not_a_planeswalker_or_battle() {
    let (runner, shivan) = kaalia_attacks(|_, _| AttackTarget::Player(P1));
    assert_eq!(runner.state().objects[&shivan].zone, Zone::Battlefield);
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .is_some_and(|combat| combat.attackers.iter().any(|attacker| {
                attacker.object_id == shivan && attacker.attack_target == AttackTarget::Player(P1)
            })),
        "Shivan Dragon entered attacking P1"
    );

    let not_players: [fn(ObjectId, ObjectId) -> AttackTarget; 2] = [
        |jace, _| AttackTarget::Planeswalker(jace),
        |_, siege| AttackTarget::Battle(siege),
    ];
    for pick in not_players {
        let (runner, shivan) = kaalia_attacks(pick);
        assert_eq!(runner.state().objects[&shivan].zone, Zone::Hand);
    }
}

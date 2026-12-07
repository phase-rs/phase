//! The order the engine reports combat damage to a player in, which the client's animation
//! normalizer pairs by: CR 120.3a damage to a player causes that player to lose that much life,
//! and each source's `LifeChanged` is reported just BEFORE that source's `DamageDealt`.
//! `client/src/components/animation/__tests__/lifeAmountOnce.test.tsx` replays these sequences.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::events::GameEvent;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;

/// Flying Men and Wind Drake, verbatim Oracle text.
const FLYING: &str = "Flying";
/// Glistener Elf, verbatim Oracle text.
const INFECT: &str = "Infect (This creature deals damage to creatures in the form of -1/-1 \
                      counters and to players in the form of poison counters.)";

#[derive(Debug, PartialEq)]
enum Seen {
    Life(i32, Option<i32>),
    Damage(u32),
}

fn attack_unblocked(runner: &mut GameRunner, attackers: &[ObjectId]) -> Vec<GameEvent> {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack is legal");
    runner.combat_damage().events().to_vec()
}

fn seen(events: &[GameEvent]) -> Vec<Seen> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                new_total,
            } if *player_id == P1 => Some(Seen::Life(*amount, new_total.total())),
            GameEvent::DamageDealt {
                target: TargetRef::Player(player),
                amount,
                ..
            } if *player == P1 => Some(Seen::Damage(*amount)),
            _ => None,
        })
        .collect()
}

#[test]
fn each_attackers_life_loss_is_reported_before_its_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let flying_men = scenario
        .add_creature_from_oracle(P0, "Flying Men", 1, 1, FLYING)
        .id();
    let wind_drake = scenario
        .add_creature_from_oracle(P0, "Wind Drake", 2, 2, FLYING)
        .id();
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &[flying_men, wind_drake]);

    assert_eq!(
        seen(&events),
        vec![
            Seen::Life(-1, Some(19)),
            Seen::Damage(1),
            Seen::Life(-2, Some(17)),
            Seen::Damage(2),
        ]
    );
}

#[test]
fn an_infect_attacker_adds_damage_but_no_life_loss() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Eleven textless 1/1 Warrior bodies (the tokens of Secure the Wastes) and Glistener Elf.
    let mut attackers: Vec<ObjectId> = (0..11)
        .map(|_| scenario.add_creature(P0, "Warrior", 1, 1).id())
        .collect();
    attackers.push(
        scenario
            .add_creature(P0, "Glistener Elf", 1, 1)
            .from_oracle_text_with_keywords(&["Infect"], INFECT)
            .id(),
    );
    let mut runner = scenario.build();

    let events = attack_unblocked(&mut runner, &attackers);

    let seen = seen(&events);
    let damage: u32 = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Damage(amount) => Some(*amount),
            Seen::Life(..) => None,
        })
        .sum();
    let lost: i32 = seen
        .iter()
        .filter_map(|event| match event {
            Seen::Life(amount, _) => Some(*amount),
            Seen::Damage(_) => None,
        })
        .sum();
    assert_eq!((damage, lost), (12, -11));
    // CR 120.3b: the Elf's damage is a poison counter, not life loss.
    assert_eq!(runner.state().players[1].life, 9);
    assert_eq!(runner.state().players[1].poison_counters, 1);
}

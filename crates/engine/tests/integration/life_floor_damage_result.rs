//! CR 120.4c — "damage that would reduce your life total to less than N reduces
//! it to N instead" (Worship, Ali from Cairo, Angel's Grace) replaces what the
//! damage does to the life total. The damage itself is dealt in full, damage
//! from several sources at once cannot together pass the floor, and life gained
//! in the same damage event counts (CR 120.4d).

use engine::game::combat::AttackTarget;
use engine::game::effects::deal_damage::DivisionDamage;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const WORSHIP: &str = "If you control a creature, damage that would reduce your life total to less than 1 reduces it to 1 instead.";
const ALI_FROM_CAIRO: &str =
    "Damage that would reduce your life total to less than 1 reduces it to 1 instead.";

/// Declare `attackers` against P1 and drive combat damage with no blocks.
fn attack_p1(runner: &mut GameRunner, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner.declare_attackers(&attacks).expect("attack is legal");
    runner.pass_both_players();
    runner.declare_blockers(&[]).expect("no blocks is legal");
    runner.combat_damage();
}

/// Two 3/3 attackers into a player at 3: each hit alone would leave less than 1,
/// and so would both together.
#[test]
fn worship_holds_against_two_simultaneous_attackers() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_vanilla(P0, 3, 3);
    let second = scenario.add_vanilla(P0, 3, 3);
    scenario.add_enchantment_from_oracle(P1, "Worship", WORSHIP);
    scenario.add_vanilla(P1, 0, 1);
    scenario.with_life(P1, 3);
    let mut runner = scenario.build();

    attack_p1(&mut runner, &[first, second]);

    assert_eq!(runner.life(P1), 1);
    assert!(!runner.state().players[1].is_eliminated);
}

/// CR 702.15b: the damage is dealt in full, so lifelink gains all of it even
/// though the life total stops at the floor.
#[test]
fn life_floor_leaves_lifelink_the_full_damage() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario
        .add_creature(P0, "Lifelinker", 5, 5)
        .with_keyword(Keyword::Lifelink)
        .id();
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P0, 20).with_life(P1, 3);
    let mut runner = scenario.build();

    attack_p1(&mut runner, &[attacker]);

    assert_eq!(runner.life(P1), 1);
    assert_eq!(runner.life(P0), 25);
}

/// CR 810.9a: a Two-Headed Giant team shares one life total, so a floor on one
/// teammate also covers damage dealt to the other.
#[test]
fn life_floor_covers_a_two_headed_giant_teammate() {
    const TEAMMATE: PlayerId = PlayerId(1);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P0, 2).with_life(TEAMMATE, 1);
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();

    runner.cast(bolt).target_player(TEAMMATE).resolve();

    assert_eq!(
        engine::game::players::team_life_total(runner.state(), P0),
        1
    );
}

/// The forecast that judges a divided or targeted hit reads the floor too, so a
/// floored player is not reported as killable.
#[test]
fn damage_forecast_reads_the_life_floor() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_vanilla(P0, 1, 1);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P1, 3);
    let runner = scenario.build();

    let forecast = DivisionDamage::from_source(runner.state(), source)
        .try_forecast(&TargetRef::Player(P1), 5)
        .expect("a first probe is within budget");

    assert_eq!(forecast.life_loss, 2);
    assert!(!forecast.lethal_to_player);
}

const AWE_STRIKE: &str = "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";
const BLOODLETTER: &str = "Flying\nIf an opponent would lose life during your turn, they lose twice that much life instead.";

/// Every life change reported for `player`, in order.
fn life_changes(events: &[GameEvent], player: PlayerId) -> Vec<i32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == player => Some(*amount),
            _ => None,
        })
        .collect()
}

/// P1 at 2 with Worship and a creature is attacked by two creatures and casts
/// Awe Strike on the second before blocks.
fn awe_strike_against_two_attackers(first_power: i32) -> (GameRunner, Vec<i32>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_vanilla(P0, first_power, 5);
    let second = scenario.add_vanilla(P0, 5, 5);
    scenario.add_enchantment_from_oracle(P1, "Worship", WORSHIP);
    scenario.add_vanilla(P1, 0, 1);
    let awe_strike = scenario
        .add_spell_to_hand_from_oracle(P1, "Awe Strike", true, AWE_STRIKE)
        .id();
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (first, AttackTarget::Player(P1)),
            (second, AttackTarget::Player(P1)),
        ])
        .expect("attack is legal");
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(awe_strike).target_object(second).resolve();
    runner.pass_both_players();
    runner.declare_blockers(&[]).expect("no blocks is legal");
    let outcome = runner.combat_damage();
    let changes = life_changes(outcome.events(), P1);
    (runner, changes)
}

/// CR 120.4d's own example: five life lost and five gained in one damage event
/// never takes the total below 1, so Worship doesn't apply.
#[test]
fn life_floor_counts_life_gained_from_prevented_damage() {
    let (runner, changes) = awe_strike_against_two_attackers(5);

    assert_eq!(changes, vec![5, -5]);
    assert_eq!(runner.life(P1), 2);
}

/// The same with more damage than the gain covers: the floor keeps the net at 1.
#[test]
fn life_floor_applies_to_the_net_of_damage_and_gain() {
    let (runner, changes) = awe_strike_against_two_attackers(10);

    assert_eq!(changes, vec![5, -6]);
    assert_eq!(runner.life(P1), 1);
}

/// CR 120.4d + CR 702.15b: a lifelink blocker's gain is part of the same damage
/// event as the unblocked attacker's life loss.
#[test]
fn life_floor_counts_lifelink_gained_at_the_same_time() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let unblocked = scenario.add_vanilla(P0, 5, 5);
    let blocked = scenario.add_vanilla(P0, 1, 9);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    let blocker = scenario
        .add_creature(P1, "Lifelinker", 6, 6)
        .with_keyword(Keyword::Lifelink)
        .id();
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (unblocked, AttackTarget::Player(P1)),
            (blocked, AttackTarget::Player(P1)),
        ])
        .expect("attack is legal");
    runner.pass_both_players();
    runner
        .declare_blockers(&[(blocker, blocked)])
        .expect("block is legal");
    let outcome = runner.combat_damage();

    assert_eq!(life_changes(outcome.events(), P1), vec![6, -5]);
    assert_eq!(runner.life(P1), 3);
}

/// CR 904.5: Archenemy allies have their own life totals, so one ally's floor
/// does nothing for another.
#[test]
fn life_floor_does_not_cover_an_ally_with_a_separate_total() {
    const ALLY: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_with_format(FormatConfig::archenemy(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(ALLY, 2);
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(bolt).target_player(ALLY).resolve();

    assert_eq!(life_changes(outcome.events(), ALLY), vec![-3]);
    assert_eq!(runner.life(ALLY), -1);
}

/// P1 at 2 with Ali from Cairo takes 2 damage from a Bloodletter's controller,
/// choosing the replacement at `choice` first.
fn doubled_damage_against_a_floor(choice: usize) -> (String, i32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Bloodletter of Aclazotz", 2, 4, BLOODLETTER);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P1, 2);
    let shock = scenario
        .add_spell_to_hand_from_oracle(P0, "Shock", true, "Shock deals 2 damage to any target.")
        .id();
    let mut runner = scenario.build();

    runner.cast(shock).target_player(P1).resolve();

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected an ordering choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "the damaged player orders them");
    let chosen = format!("{:?}", candidates[choice]);
    runner
        .act(GameAction::ChooseReplacement { index: choice })
        .expect("a listed choice");
    let dealt: u32 = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.target == TargetRef::Player(P1))
        .map(|record| record.amount)
        .sum();
    assert_eq!(dealt, 2);
    (chosen, runner.life(P1))
}

/// CR 616.1 + CR 120.4c: the damaged player orders the floor against a doubler.
/// Floor first leaves 1 life lost, doubled to 2; doubling first leaves 4, floored
/// to 1.
#[test]
fn life_floor_is_ordered_against_other_changes_to_the_loss() {
    let outcomes = [
        doubled_damage_against_a_floor(0),
        doubled_damage_against_a_floor(1),
    ];
    for (chosen, life) in &outcomes {
        let expected = if chosen.contains("Ali from Cairo") {
            0
        } else {
            1
        };
        assert_eq!(*life, expected, "chose {chosen}");
    }
    assert_ne!(outcomes[0].1, outcomes[1].1);
}

/// Two floors reach the same total in either order, so there is nothing to ask.
#[test]
fn two_life_floors_apply_without_an_ordering_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.add_enchantment_from_oracle(P1, "Worship", WORSHIP);
    scenario.with_life(P1, 2);
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();

    let outcome = runner.cast(bolt).target_player(P1).resolve();

    assert_eq!(life_changes(outcome.events(), P1), vec![-1]);
    assert_eq!(runner.life(P1), 1);
}

/// The same choice opens in the middle of combat damage, and the batch resumes
/// after the answer.
#[test]
fn life_floor_ordering_choice_resumes_combat() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    scenario.add_creature_from_oracle(P0, "Bloodletter of Aclazotz", 2, 4, BLOODLETTER);
    scenario.add_creature_from_oracle(P1, "Ali from Cairo", 0, 1, ALI_FROM_CAIRO);
    scenario.with_life(P1, 2);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("attack is legal");
    runner.pass_both_players();
    runner.declare_blockers(&[]).expect("no blocks is legal");
    runner.combat_damage();

    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected an ordering choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let doubler_first = candidates
        .iter()
        .position(|candidate| !format!("{candidate:?}").contains("Ali from Cairo"))
        .expect("the doubler is listed");
    runner
        .act(GameAction::ChooseReplacement {
            index: doubler_first,
        })
        .expect("a listed choice");
    runner.combat_damage();

    assert_eq!(runner.life(P1), 1);
    assert_eq!(runner.state().phase, Phase::EndCombat);
}

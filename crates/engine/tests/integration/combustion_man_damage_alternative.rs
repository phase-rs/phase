//! Combustion Man: "Whenever Combustion Man attacks, destroy target permanent unless
//! its controller has Combustion Man deal damage to them equal to his power."
//!
//! CR 118.12a: the targeted permanent's controller may take the damage; if they do
//! not, the permanent is destroyed. CR 608.2h: the amount is his power when the
//! damage is dealt, or his last known power if he has left the battlefield.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{
    AbilityCost, Effect, ObjectScope, QuantityExpr, QuantityRef, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const COMBUSTION_MAN: &str = "Whenever Combustion Man attacks, destroy target permanent unless its controller has Combustion Man deal damage to them equal to his power.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const GIVE_IN_TO_VIOLENCE: &str =
    "Target creature gets +2/+2 and gains lifelink until end of turn.";
const MURDER: &str = "Destroy target creature.";
const FATAL_FUMES: &str = "Target creature gets -4/-2 until end of turn.";
const HYDROSURGE: &str = "Target creature gets -5/-0 until end of turn.";
const SAFE_PASSAGE: &str =
    "Prevent all damage that would be dealt to you and creatures you control this turn.";
const FURNACE_OF_RATH: &str = "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const TORBRAN: &str = "If a red source you control would deal damage to an opponent or a permanent an opponent controls, it deals that much damage plus 2 instead.";

/// A main-phase board: P0's Combustion Man and one Grizzly Bears for `bears_controller`.
fn board(bears_controller: PlayerId) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let combustion_man = scenario
        .add_creature_from_oracle(P0, "Combustion Man", 4, 6, COMBUSTION_MAN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let bears = scenario
        .add_creature(bears_controller, "Grizzly Bears", 2, 2)
        .id();
    (scenario, combustion_man, bears)
}

fn add_free_instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// Attack P1 with Combustion Man and target `target`, leaving the trigger on the
/// stack with P0 holding priority.
fn attack_targeting(runner: &mut GameRunner, combustion_man: ObjectId, target: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(combustion_man, AttackTarget::Player(P1))])
        .expect("Combustion Man must be able to attack");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player: P0, .. }
        ),
        "the attack trigger must ask P0 for its target, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the permanent must be a legal target");
    assert_trigger_waiting(runner, P0);
}

fn assert_trigger_waiting(runner: &GameRunner, priority: PlayerId) {
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only the attack trigger must be on the stack"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == priority),
        "expected priority for {priority:?}, got {:?}",
        runner.state().waiting_for
    );
}

/// Cast `spell` on `target` in response to the trigger and resolve only that spell.
fn respond_on(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    runner.cast(spell).target_object(target).commit();
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Graveyard,
        "the response must have resolved"
    );
    assert_trigger_waiting(runner, P0);
}

/// Resolve the trigger to its choice and check who is asked and what is offered.
fn resolve_to_prompt(runner: &mut GameRunner, expected_payer: PlayerId) {
    runner.resolve_top();
    let WaitingFor::UnlessPayment { player, cost, .. } = &runner.state().waiting_for else {
        panic!(
            "the trigger must offer the damage alternative, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, expected_payer);
    let AbilityCost::EffectCost { effect } = cost else {
        panic!("expected an EffectCost alternative, got {cost:?}");
    };
    assert!(
        matches!(
            effect.as_ref(),
            Effect::DealDamage {
                amount: QuantityExpr::Ref {
                    qty: QuantityRef::Power {
                        scope: ObjectScope::Source,
                        ..
                    },
                },
                target: TargetFilter::Player,
                damage_source: None,
                ..
            }
        ),
        "expected damage equal to the source's power, got {effect:?}"
    );
}

fn answer(runner: &mut GameRunner, pay: bool) -> Vec<GameEvent> {
    runner
        .act(GameAction::PayUnlessCost { pay })
        .expect("the payer must be able to answer")
        .events
}

/// Every damage event as (source, recipient, amount).
fn damage_dealt(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

fn assert_trigger_finished(runner: &GameRunner) {
    assert_eq!(runner.state().stack.len(), 0, "the trigger must be done");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the active player must get priority back, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 118.12a: paying has Combustion Man deal his power and spares the permanent.
#[test]
fn paying_deals_his_power_and_spares_the_permanent() {
    let (scenario, combustion_man, bears) = board(P1);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    resolve_to_prompt(&mut runner, P1);
    let events = answer(&mut runner, true);

    assert_eq!(
        damage_dealt(&events),
        vec![(combustion_man, TargetRef::Player(P1), 4)]
    );
    assert_eq!(runner.life(P1), 16);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_trigger_finished(&runner);
}

/// CR 118.12a: declining deals no damage and the permanent is destroyed.
#[test]
fn declining_destroys_the_permanent() {
    let (scenario, combustion_man, bears) = board(P1);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    resolve_to_prompt(&mut runner, P1);
    let events = answer(&mut runner, false);

    assert_eq!(damage_dealt(&events), vec![]);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Graveyard);
    assert_trigger_finished(&runner);
}

/// CR 608.2h: his power is read when the damage is dealt, not when he attacked.
#[test]
fn power_is_read_on_resolution() {
    let (mut scenario, combustion_man, bears) = board(P1);
    let growth = add_free_instant(&mut scenario, P0, "Giant Growth", GIANT_GROWTH);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    respond_on(&mut runner, growth, combustion_man);
    resolve_to_prompt(&mut runner, P1);
    let events = answer(&mut runner, true);

    assert_eq!(
        damage_dealt(&events),
        vec![(combustion_man, TargetRef::Player(P1), 7)]
    );
    assert_eq!(runner.life(P1), 13);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_trigger_finished(&runner);
}

/// CR 608.2h + CR 702.15c: once he has died, his last known power and lifelink are
/// used, not the 4 power and no lifelink of the card in the graveyard.
#[test]
fn last_known_power_and_lifelink_are_used_after_he_dies() {
    let (mut scenario, combustion_man, bears) = board(P1);
    let violence = add_free_instant(
        &mut scenario,
        P0,
        "Give In to Violence",
        GIVE_IN_TO_VIOLENCE,
    );
    let murder = add_free_instant(&mut scenario, P0, "Murder", MURDER);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    respond_on(&mut runner, violence, combustion_man);
    respond_on(&mut runner, murder, combustion_man);
    resolve_to_prompt(&mut runner, P1);
    assert_eq!(
        runner.state().objects[&combustion_man].zone,
        Zone::Graveyard
    );
    let events = answer(&mut runner, true);

    assert_eq!(
        damage_dealt(&events),
        vec![(combustion_man, TargetRef::Player(P1), 6)]
    );
    assert_eq!(runner.life(P1), 14);
    assert_eq!(runner.life(P0), 26);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_trigger_finished(&runner);
}

/// CR 107.1b + CR 120.8 + CR 118.12: with power 0 or less the choice is still
/// offered; taking it deals no damage and still spares the permanent.
#[test]
fn nonpositive_power_still_offers_the_choice_and_deals_no_damage() {
    for (name, text, power) in [
        ("Fatal Fumes", FATAL_FUMES, 0),
        ("Hydrosurge", HYDROSURGE, -1),
    ] {
        let (mut scenario, combustion_man, bears) = board(P1);
        let shrink = add_free_instant(&mut scenario, P0, name, text);
        let mut runner = scenario.build();
        attack_targeting(&mut runner, combustion_man, bears);
        respond_on(&mut runner, shrink, combustion_man);
        let source = &runner.state().objects[&combustion_man];
        assert_eq!(source.zone, Zone::Battlefield, "{name}");
        assert_eq!(source.power(Reader::Outside), Some(power), "{name}");
        resolve_to_prompt(&mut runner, P1);
        let events = answer(&mut runner, true);

        assert_eq!(damage_dealt(&events), vec![], "{name}");
        assert_eq!(runner.life(P1), 20, "{name}");
        assert_eq!(
            runner.state().objects[&bears].zone,
            Zone::Battlefield,
            "{name}"
        );
        assert_trigger_finished(&runner);
    }
}

/// CR 118.11: preventing the damage does not undo the payment.
#[test]
fn prevented_damage_still_spares_the_permanent() {
    let (mut scenario, combustion_man, bears) = board(P1);
    let passage = add_free_instant(&mut scenario, P1, "Safe Passage", SAFE_PASSAGE);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_trigger_waiting(&runner, P1);
    runner.cast(passage).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&passage].zone, Zone::Graveyard);
    assert_trigger_waiting(&runner, P0);
    resolve_to_prompt(&mut runner, P1);
    let events = answer(&mut runner, true);

    assert_eq!(damage_dealt(&events), vec![]);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_trigger_finished(&runner);
}

/// CR 118.12a: the targeted permanent's controller chooses and takes the damage,
/// even when that is Combustion Man's own controller.
#[test]
fn the_permanents_controller_pays_not_the_defending_player() {
    let (scenario, combustion_man, bears) = board(P0);
    let mut runner = scenario.build();
    attack_targeting(&mut runner, combustion_man, bears);
    resolve_to_prompt(&mut runner, P0);
    let events = answer(&mut runner, true);

    assert_eq!(
        damage_dealt(&events),
        vec![(combustion_man, TargetRef::Player(P0), 4)]
    );
    assert_eq!(runner.life(P0), 16);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Battlefield);
    assert_trigger_finished(&runner);
}

/// CR 616.1: the damaged player orders Furnace of Rath and Torbran, and the payment
/// completes after that choice.
#[test]
fn payment_completes_after_ordering_damage_replacements() {
    for (first, damage, life) in [
        ("Furnace of Rath", 10, 10),
        ("Torbran, Thane of Red Fell", 12, 8),
    ] {
        let (mut scenario, combustion_man, bears) = board(P1);
        scenario.add_enchantment_from_oracle(P0, "Furnace of Rath", FURNACE_OF_RATH);
        scenario.add_creature_from_oracle(P0, "Torbran, Thane of Red Fell", 2, 4, TORBRAN);
        let mut runner = scenario.build();
        attack_targeting(&mut runner, combustion_man, bears);
        resolve_to_prompt(&mut runner, P1);
        let events = answer(&mut runner, true);
        assert_eq!(damage_dealt(&events), vec![], "{first}");

        let WaitingFor::ReplacementChoice {
            player: P1,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "{first}: P1 must order the two replacements, got {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2, "{first}: {candidates:?}");
        let index = candidates
            .iter()
            .position(|candidate| candidate.source_name == first)
            .unwrap_or_else(|| panic!("{first} must be a candidate: {candidates:?}"));
        let events = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("P1 must be able to order the replacements")
            .events;

        assert_eq!(
            damage_dealt(&events),
            vec![(combustion_man, TargetRef::Player(P1), damage)],
            "{first}"
        );
        assert_eq!(runner.life(P1), life, "{first}");
        assert_eq!(
            runner.state().objects[&bears].zone,
            Zone::Battlefield,
            "{first}"
        );
        assert_trigger_finished(&runner);
    }
}

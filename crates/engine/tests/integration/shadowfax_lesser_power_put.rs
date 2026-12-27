//! Shadowfax, Lord of Horses: "Whenever Shadowfax attacks, you may put a
//! creature card with lesser power from your hand onto the battlefield tapped
//! and attacking."
//!
//! "Lesser power" compares the card in hand with Shadowfax's own power as the
//! ability resolves (CR 608.2h): its current power while it is on the
//! battlefield, its last known power once it has left. The hand cards are
//! vanilla fillers that differ only in power and toughness.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SHADOWFAX: &str = "Horses you control have haste. (They can attack and {T} as soon as they come under your control.)\nWhenever Shadowfax attacks, you may put a creature card with lesser power from your hand onto the battlefield tapped and attacking.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const MURDER: &str = "Destroy target creature.";

/// Shadowfax (printed 4/4) under P0 in P0's precombat main phase.
fn shadowfax_scenario() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadowfax = scenario
        .add_creature_from_oracle(P0, "Shadowfax, Lord of Horses", 4, 4, SHADOWFAX)
        .id();
    (scenario, shadowfax)
}

/// A creature card in P0's hand.
fn hand_card(scenario: &mut GameScenario, power: i32, toughness: i32) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, &format!("Hand {power}/{toughness}"), power, toughness)
        .id()
}

/// A zero-cost instant in P0's hand, for a response in the declare attackers step.
fn instant(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn power(runner: &GameRunner, id: ObjectId) -> Option<i32> {
    runner.state().objects[&id].power(Reader::Outside)
}

/// Declare `attackers` against P1 and check that Shadowfax's trigger, and
/// nothing else, is on the stack (CR 508.3a).
fn attack(runner: &mut GameRunner, shadowfax: ObjectId, attackers: &[ObjectId]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("declare the attackers");
    assert_only_the_trigger_is_on_the_stack(runner, shadowfax);
}

fn assert_only_the_trigger_is_on_the_stack(runner: &GameRunner, shadowfax: ObjectId) {
    let sources: Vec<ObjectId> = runner
        .state()
        .stack
        .iter()
        .map(|entry| entry.source_id)
        .collect();
    assert_eq!(sources, vec![shadowfax], "Shadowfax's attack trigger");
}

/// Pass priority until the "you may put" offer (`true`) or until the stack is
/// empty at a priority window (`false`).
fn resolve_to_offer(runner: &mut GameRunner) -> bool {
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, P0, "the controller decides");
                return true;
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return false,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the trigger resolves");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the trigger did not resolve");
}

/// Accept the offer and check that the hand cards offered are exactly `expected`.
fn accept_and_assert_pool(runner: &mut GameRunner, expected: &[ObjectId]) {
    assert!(resolve_to_offer(runner), "a qualifying card is in hand");
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the put");
    let WaitingFor::EffectZoneChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "several qualifying cards raise a choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let mut offered = cards.clone();
    offered.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(offered, expected, "the cards with lesser power");
}

/// CR 208.1 + CR 608.2h: only cards with power strictly less than Shadowfax's
/// own 4 are offered. A 6/6 attacks alongside, and the toughness values run
/// against the powers, so neither the other attacker nor a toughness reading
/// gives this pool. The chosen card enters tapped and attacking (CR 508.4).
#[test]
fn shadowfax_offers_only_cards_with_power_less_than_its_own() {
    let (mut scenario, shadowfax) = shadowfax_scenario();
    let companion = scenario.add_creature(P0, "Second Attacker", 6, 6).id();
    let high_toughness = hand_card(&mut scenario, 3, 6);
    let small = hand_card(&mut scenario, 2, 2);
    let equal = hand_card(&mut scenario, 4, 1);
    let greater = hand_card(&mut scenario, 5, 1);
    let mut runner = scenario.build();

    attack(&mut runner, shadowfax, &[shadowfax, companion]);
    accept_and_assert_pool(&mut runner, &[high_toughness, small]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![high_toughness],
        })
        .expect("put the 3/6");

    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    let entered = &state.objects[&high_toughness];
    assert_eq!(entered.zone, Zone::Battlefield);
    assert_eq!(entered.controller, P0);
    assert!(entered.tapped);
    assert!(
        state
            .combat
            .as_ref()
            .expect("combat is ongoing")
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == high_toughness
                && attacker.defending_player == P1),
        "the card enters attacking"
    );
    for id in [small, equal, greater] {
        assert_eq!(state.objects[&id].zone, Zone::Hand);
    }
}

/// CR 608.2h: Shadowfax's power is read as the ability resolves. Giant Growth in
/// response makes it 7, so a 6/1 is offered and a 7/1 is not.
#[test]
fn shadowfax_compares_with_its_current_power_at_resolution() {
    let (mut scenario, shadowfax) = shadowfax_scenario();
    let printed_equal = hand_card(&mut scenario, 4, 1);
    let below_pumped = hand_card(&mut scenario, 6, 1);
    let pumped_equal = hand_card(&mut scenario, 7, 1);
    let growth = instant(&mut scenario, "Giant Growth", GIANT_GROWTH);
    let mut runner = scenario.build();

    attack(&mut runner, shadowfax, &[shadowfax]);
    runner.cast(growth).target_object(shadowfax).commit();
    runner.resolve_top();
    assert_only_the_trigger_is_on_the_stack(&runner, shadowfax);
    assert_eq!(power(&runner, shadowfax), Some(7));

    accept_and_assert_pool(&mut runner, &[printed_equal, below_pumped]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![below_pumped],
        })
        .expect("put the 6/1");
    assert_eq!(
        runner.state().objects[&below_pumped].zone,
        Zone::Battlefield
    );
    assert_eq!(runner.state().objects[&pumped_equal].zone, Zone::Hand);
}

/// CR 608.2h + CR 400.7: once Shadowfax has left the battlefield, its last known
/// power there counts. It attacked as a 5/5 with a +1/+1 counter, so a 4/1 is
/// offered; its graveyard card's power of 4 would refuse it.
#[test]
fn shadowfax_uses_its_last_known_power_after_it_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shadowfax = scenario
        .add_creature_from_oracle(P0, "Shadowfax, Lord of Horses", 4, 4, SHADOWFAX)
        .with_plus_counters(1)
        .id();
    let below_last_known = hand_card(&mut scenario, 4, 1);
    let small = hand_card(&mut scenario, 2, 2);
    let last_known_equal = hand_card(&mut scenario, 5, 1);
    let murder = instant(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();

    attack(&mut runner, shadowfax, &[shadowfax]);
    assert_eq!(power(&runner, shadowfax), Some(5));
    runner.cast(murder).target_object(shadowfax).commit();
    runner.resolve_top();
    assert_only_the_trigger_is_on_the_stack(&runner, shadowfax);
    assert_eq!(runner.state().objects[&shadowfax].zone, Zone::Graveyard);

    accept_and_assert_pool(&mut runner, &[below_last_known, small]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![below_last_known],
        })
        .expect("put the 4/1");
    assert_eq!(
        runner.state().objects[&below_last_known].zone,
        Zone::Battlefield
    );
    assert_eq!(runner.state().objects[&last_known_equal].zone, Zone::Hand);
}

/// CR 608.2d: with only an equal-power card in hand the put is impossible, so it
/// is not offered. `shadowfax_offers_only_cards_with_power_less_than_its_own` is
/// the paired positive.
#[test]
fn shadowfax_makes_no_offer_without_a_qualifying_card() {
    let (mut scenario, shadowfax) = shadowfax_scenario();
    let equal = hand_card(&mut scenario, 4, 1);
    let mut runner = scenario.build();

    attack(&mut runner, shadowfax, &[shadowfax]);
    assert!(
        !resolve_to_offer(&mut runner),
        "no card in hand has lesser power"
    );
    assert_eq!(runner.state().objects[&equal].zone, Zone::Hand);
}

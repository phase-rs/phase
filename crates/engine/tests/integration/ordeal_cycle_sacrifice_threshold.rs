//! The Ordeal cycle counts the +1/+1 counters on the creature that attacked, and
//! sacrifices itself at three (#7757, #12415).
//!
//! CR 608.2k: "it" is the attacking creature the trigger condition named.

use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const HELIOD: &str = "Enchant creature\nWhenever enchanted creature attacks, put a +1/+1 counter on it. Then if it has three or more +1/+1 counters on it, sacrifice this Aura.\nWhen you sacrifice this Aura, you gain 10 life.";
const NYLEA: &str = "Enchant creature\nWhenever enchanted creature attacks, put a +1/+1 counter on it. Then if it has three or more +1/+1 counters on it, sacrifice this Aura.\nWhen you sacrifice this Aura, search your library for up to two basic land cards, put them onto the battlefield tapped, then shuffle.";
const THASSA: &str = "Enchant creature\nWhenever enchanted creature attacks, put a +1/+1 counter on it. Then if it has three or more +1/+1 counters on it, sacrifice this Aura.\nWhen you sacrifice this Aura, draw two cards.";
const AURA_FINESSE: &str = "Attach target Aura you control to target creature.\nDraw a card.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn attacker(scenario: &mut GameScenario, plus_counters: u32) -> ObjectId {
    scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_plus_counters(plus_counters)
        .id()
}

/// An Ordeal of P0's; the test attaches it after `build()`.
fn ordeal(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_creature(P0, name, 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], text)
        .id()
}

fn free_instant(scenario: &mut GameScenario, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .with_mana_cost(ManaCost::zero())
        .id()
}

fn library_forest(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_land_to_library_top(P0, "Forest")
        .with_subtypes(vec!["Forest"])
        .as_basic()
        .id()
}

fn attack(runner: &mut GameRunner, creature: ObjectId) {
    runner.advance_to_combat();
    declare(runner, creature);
}

fn declare(runner: &mut GameRunner, creature: ObjectId) {
    runner
        .declare_attackers(&[(creature, AttackTarget::Player(P1))])
        .expect("the enchanted creature attacks");
}

/// Resolve `spell` while the attack trigger waits below it.
fn respond(runner: &mut GameRunner, spell: ObjectId, targets: &[ObjectId]) {
    let below = runner.state().stack.len();
    let _ = runner.cast(spell).target_objects(targets).commit();
    assert_eq!(
        runner.state().stack.len(),
        below + 1,
        "the response is on the stack"
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().stack.len(),
        below,
        "only the response resolved"
    );
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert_settled(runner);
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn hand_size(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].hand.len()
}

/// CR 608.2c + CR 608.2h: the gate counts the counter the trigger just placed. Three
/// counters placed another way wait for the next attack (2013-09-15 ruling).
#[test]
fn ordeal_is_sacrificed_when_its_attacker_reaches_three_counters() {
    for (before, aura_zone, life_gained) in [
        (1, Zone::Battlefield, 0),
        (2, Zone::Graveyard, 10),
        (3, Zone::Graveyard, 10),
    ] {
        let mut scenario = scenario();
        let creature = attacker(&mut scenario, before);
        let aura = ordeal(&mut scenario, "Ordeal of Heliod", HELIOD);
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), aura, creature);
        let life = runner.life(P0);

        runner.advance_to_combat();
        assert_eq!(plus_counters(&runner, creature), before);
        assert_eq!(
            zone(&runner, aura),
            Zone::Battlefield,
            "{before}: no check before the attack"
        );
        declare(&mut runner, creature);
        settle(&mut runner);

        assert_eq!(plus_counters(&runner, creature), before + 1);
        assert_eq!(zone(&runner, aura), aura_zone, "{before}");
        assert_eq!(runner.life(P0) - life, life_gained, "{before}");
        assert_eq!(runner.state().phase, Phase::DeclareAttackers, "{before}");
    }
}

/// CR 603.10a: the sacrificed Aura's own trigger searches for the two basics.
#[test]
fn ordeal_of_nylea_fetches_two_tapped_basics() {
    let mut scenario = scenario();
    let creature = attacker(&mut scenario, 2);
    let aura = ordeal(&mut scenario, "Ordeal of Nylea", NYLEA);
    let forests = [library_forest(&mut scenario), library_forest(&mut scenario)];
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, creature);

    attack(&mut runner, creature);
    runner.advance_until_stack_empty();
    let WaitingFor::SearchChoice {
        player,
        cards,
        count,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a search, got {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0);
    assert_eq!(*count, 2);
    assert_eq!(cards.len(), 2);
    assert!(forests.iter().all(|forest| cards.contains(forest)));

    runner
        .act(GameAction::SelectCards {
            cards: forests.to_vec(),
        })
        .expect("find both basics");
    assert_settled(&runner);
    for forest in forests {
        assert_eq!(zone(&runner, forest), Zone::Battlefield);
        assert!(runner.state().objects[&forest].tapped);
    }
    assert_eq!(zone(&runner, aura), Zone::Graveyard);
}

/// CR 603.3b: both triggers read and write the attacker's counters; the one that
/// resolves last sees three and is sacrificed.
#[test]
fn two_ordeals_on_one_attacker_let_their_controller_choose_which_is_sacrificed() {
    for heliod_last in [true, false] {
        let mut scenario = scenario();
        scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
        let creature = attacker(&mut scenario, 1);
        let heliod = ordeal(&mut scenario, "Ordeal of Heliod", HELIOD);
        let thassa = ordeal(&mut scenario, "Ordeal of Thassa", THASSA);
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), heliod, creature);
        attach_to(runner.state_mut(), thassa, creature);
        let life = runner.life(P0);
        let hand = hand_size(&runner);

        attack(&mut runner, creature);
        let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
            panic!("expected an order, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(*player, P0);
        assert_eq!(triggers.len(), 2);
        let index_of = |aura: ObjectId| {
            triggers
                .iter()
                .position(|trigger| trigger.source_id == aura)
                .expect("each Ordeal triggered")
        };
        // The first one placed resolves last.
        let (last, first) = if heliod_last {
            (heliod, thassa)
        } else {
            (thassa, heliod)
        };
        let order = vec![index_of(last), index_of(first)];
        runner
            .act(GameAction::OrderTriggers { order })
            .expect("order the triggers");
        settle(&mut runner);

        let (life_gained, drawn) = if heliod_last { (10, 0) } else { (0, 2) };
        assert_eq!(plus_counters(&runner, creature), 3);
        assert_eq!(zone(&runner, last), Zone::Graveyard);
        assert_eq!(zone(&runner, first), Zone::Battlefield);
        assert_eq!(runner.life(P0) - life, life_gained);
        assert_eq!(hand_size(&runner) - hand, drawn);
    }
}

/// CR 113.7a + CR 701.21a: the trigger outlives the Aura, and destroying it is not a
/// sacrifice.
#[test]
fn ordeal_destroyed_in_response_still_places_the_counter() {
    let mut scenario = scenario();
    let creature = attacker(&mut scenario, 2);
    let aura = ordeal(&mut scenario, "Ordeal of Heliod", HELIOD);
    let disenchant = free_instant(&mut scenario, "Disenchant", DISENCHANT);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, creature);
    let life = runner.life(P0);

    attack(&mut runner, creature);
    respond(&mut runner, disenchant, &[aura]);
    assert_eq!(zone(&runner, aura), Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1, "the attack trigger waits");
    settle(&mut runner);

    assert_eq!(plus_counters(&runner, creature), 3);
    assert_eq!(zone(&runner, aura), Zone::Graveyard);
    assert_eq!(runner.life(P0), life);
}

/// CR 400.7 + CR 608.2h: the returned creature is a new object, so the gate uses the
/// attacker's last known counters.
#[test]
fn ordeal_reads_the_last_known_counters_of_an_attacker_that_was_blinked() {
    for (before, aura_zone, life_gained) in [(3, Zone::Graveyard, 10), (2, Zone::Battlefield, 0)] {
        let mut scenario = scenario();
        scenario.with_library_top(P0, &["Forest"]);
        let creature = attacker(&mut scenario, before);
        let second = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
        let aura = ordeal(&mut scenario, "Ordeal of Heliod", HELIOD);
        let finesse = free_instant(&mut scenario, "Aura Finesse", AURA_FINESSE);
        let cloudshift = free_instant(&mut scenario, "Cloudshift", CLOUDSHIFT);
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), aura, creature);
        let life = runner.life(P0);

        attack(&mut runner, creature);
        let attacked_as = runner.state().objects[&creature].incarnation;
        respond(&mut runner, finesse, &[aura, second]);
        respond(&mut runner, cloudshift, &[creature]);
        let on_second = Some(AttachTarget::Object(second));
        assert_eq!(runner.state().objects[&aura].attached_to, on_second);
        assert_eq!(zone(&runner, creature), Zone::Battlefield);
        assert_ne!(runner.state().objects[&creature].incarnation, attacked_as);
        assert_eq!(runner.state().stack.len(), 1, "the attack trigger waits");
        settle(&mut runner);

        assert_eq!(plus_counters(&runner, creature), 0, "{before}");
        assert_eq!(zone(&runner, aura), aura_zone, "{before}");
        if aura_zone == Zone::Battlefield {
            assert_eq!(runner.state().objects[&aura].attached_to, on_second);
        }
        assert_eq!(runner.life(P0) - life, life_gained, "{before}");
    }
}

//! Runtime witnesses for releasing the Galvanic Discharge and Harnessed Lightning
//! confirmed-misparse rows (`target_wrong`): "that permanent" / "that creature" is
//! the spell's announced target (CR 608.2c), and the damage equals the energy paid.
//!
//! Released: Galvanic Discharge, Harnessed Lightning.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::{PayableResource, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const GALVANIC_DISCHARGE: &str = "Choose target creature or planeswalker. You get {E}{E}{E} (three energy counters), then you may pay any amount of {E}. Galvanic Discharge deals that much damage to that permanent.";
const HARNESSED_LIGHTNING: &str = "Choose target creature. You get {E}{E}{E} (three energy counters), then you may pay any amount of {E}. Harnessed Lightning deals that much damage to that creature.";

const CARDS: [(&str, &str); 2] = [
    ("Galvanic Discharge", GALVANIC_DISCHARGE),
    ("Harnessed Lightning", HARNESSED_LIGHTNING),
];

struct Table {
    runner: GameRunner,
    spell: ObjectId,
    target: ObjectId,
    bystander: ObjectId,
}

/// P0 holds the spell; P1 controls a 2/6 target and a 2/6 bystander.
fn table(name: &str, text: &str) -> Table {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let target = scenario.add_creature(P1, "Target Ogre", 2, 6).id();
    let bystander = scenario.add_creature(P1, "Bystander Ogre", 2, 6).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id();
    Table {
        runner: scenario.build(),
        spell,
        target,
        bystander,
    }
}

fn energy(runner: &GameRunner) -> u32 {
    runner.state().players[P0.0 as usize].energy
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// Cast `spell` at `target`, accept the payment and return the prompt's maximum.
fn cast_to_prompt(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) -> u32 {
    let outcome = runner
        .cast(spell)
        .target_object(target)
        .accept_optional()
        .resolve();
    match outcome.final_waiting_for() {
        WaitingFor::PayAmountChoice {
            resource: PayableResource::Energy,
            max,
            ..
        } => *max,
        other => panic!("expected the energy prompt, got {other:?}"),
    }
}

fn pay(runner: &mut GameRunner, amount: u32) {
    runner
        .act(GameAction::SubmitPayAmount { amount })
        .expect("payment within the prompt's range");
}

#[test]
fn a_partial_payment_of_banked_energy_damages_only_the_target() {
    for (name, text) in CARDS {
        let mut t = table(name, text);
        t.runner.state_mut().players[P0.0 as usize].energy = 2;
        assert_eq!(
            cast_to_prompt(&mut t.runner, t.spell, t.target),
            5,
            "{name}"
        );
        pay(&mut t.runner, 4);
        assert_eq!(damage(&t.runner, t.target), 4, "{name}");
        assert_eq!(damage(&t.runner, t.bystander), 0, "{name}");
        assert_eq!(energy(&t.runner), 1, "{name}");
    }
}

#[test]
fn paying_nothing_or_declining_deals_no_damage() {
    for (name, text) in CARDS {
        let mut zero = table(name, text);
        cast_to_prompt(&mut zero.runner, zero.spell, zero.target);
        pay(&mut zero.runner, 0);

        let mut declined = table(name, text);
        declined
            .runner
            .cast(declined.spell)
            .target_object(declined.target)
            .decline_optional()
            .resolve();

        for t in [zero, declined] {
            assert_eq!(damage(&t.runner, t.target), 0, "{name}");
            assert_eq!(energy(&t.runner), 3, "{name}");
            assert_eq!(t.runner.state().objects[&t.spell].zone, Zone::Graveyard);
            assert!(t.runner.state().stack.is_empty());
        }
    }
}

#[test]
fn a_lethal_payment_destroys_the_target() {
    for (name, text) in CARDS {
        let mut t = table(name, text);
        t.runner.state_mut().players[P0.0 as usize].energy = 3;
        cast_to_prompt(&mut t.runner, t.spell, t.target);
        pay(&mut t.runner, 6);
        assert_eq!(
            t.runner.state().objects[&t.target].zone,
            Zone::Graveyard,
            "{name}"
        );
        assert_eq!(
            t.runner.state().objects[&t.bystander].zone,
            Zone::Battlefield,
            "{name}"
        );
    }
}

#[test]
fn galvanic_discharge_removes_loyalty_from_a_target_planeswalker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Target Walker", "Jace", 5, "")
        .id();
    let bystander = scenario.add_creature(P1, "Bystander Ogre", 2, 6).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Galvanic Discharge", true, GALVANIC_DISCHARGE)
        .id();
    let mut runner = scenario.build();

    cast_to_prompt(&mut runner, spell, walker);
    pay(&mut runner, 3);

    assert_eq!(
        runner.state().objects[&walker].loyalty(Reader::Outside),
        Some(2)
    );
    assert_eq!(damage(&runner, bystander), 0);
}

/// CR 608.2b: with its only target illegal the spell doesn't resolve, so no energy
/// is gained and no payment is offered.
#[test]
fn an_illegal_target_gives_no_energy_and_no_prompt() {
    for (name, text) in CARDS {
        let mut t = table(name, text);
        let mut committed = t.runner.cast(t.spell).target_object(t.target).commit();
        engine::game::zones::move_to_zone(
            committed.state_mut(),
            t.target,
            Zone::Graveyard,
            &mut Vec::new(),
        );
        committed.accept_optional().resolve();

        assert_eq!(energy(&t.runner), 0, "{name}");
        assert_eq!(t.runner.state().objects[&t.spell].zone, Zone::Graveyard);
        assert!(t.runner.state().stack.is_empty(), "{name}");
        assert!(
            matches!(t.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{name}: {:?}",
            t.runner.state().waiting_for
        );
    }
}

//! Issue #7929: Blowfly Infestation reportedly did not trigger when an
//! opponent's commander died to -1/-1 counters added by Atraxa, Praetors'
//! Voice's end-step proliferate.
//!
//! Blowfly Infestation (verbatim Oracle): "Whenever a creature dies, if it had
//! a -1/-1 counter on it, put a -1/-1 counter on target creature."
//!
//! Expected, clause by clause:
//! - Atraxa's end-step trigger proliferates (CR 701.34a); choosing the
//!   commander gives it a second -1/-1 counter, so a 2/2 becomes 0/0.
//! - CR 704.5f puts the 0-toughness commander into its owner's graveyard; that
//!   is a death (battlefield to graveyard), so Blowfly's "whenever a creature
//!   dies" triggers.
//! - CR 903.9a: the command-zone return is a separate state-based action AFTER
//!   the commander is in the graveyard, not a replacement of the death.
//! - CR 603.10a: a leaves-the-battlefield trigger looks back in time, so "if it
//!   had a -1/-1 counter on it" reads the commander as it last existed on the
//!   battlefield (two counters). CR 603.4 rechecks the intervening-if on
//!   resolution; the look-back answer is still true even though the card has
//!   since moved on to the command zone without counters.
//! - The resolved trigger puts a -1/-1 counter on its target creature.

use engine::database::CardDatabase;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Verbatim Oracle text of Blowfly Infestation.
const BLOWFLY_INFESTATION: &str = "Whenever a creature dies, if it had a -1/-1 counter on it, put a -1/-1 counter on target creature.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture must load for the Atraxa test")
}

fn minus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Minus1Minus1)
        .copied()
        .unwrap_or(0)
}

struct Prompts {
    proliferate: usize,
    commander_zone: usize,
    blowfly_target: usize,
}

/// Drive P0's end step: answer Atraxa's proliferate with the commander, accept
/// the CR 903.9a return, and aim Blowfly's trigger at `blowfly_target`.
fn drive_end_step(
    runner: &mut GameRunner,
    commander: ObjectId,
    blowfly_target: ObjectId,
) -> Prompts {
    let mut prompts = Prompts {
        proliferate: 0,
        commander_zone: 0,
        blowfly_target: 0,
    };
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ProliferateChoice { player, eligible } => {
                assert_eq!(player, P0, "Atraxa's controller proliferates");
                assert!(
                    eligible.contains(&TargetRef::Object(commander)),
                    "the countered commander must be eligible to proliferate: {eligible:?}"
                );
                prompts.proliferate += 1;
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(commander)],
                    })
                    .expect("proliferate the commander");
            }
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone,
            } => {
                assert_eq!(player, P1);
                assert_eq!(commander_id, commander);
                assert_eq!(current_zone, Zone::Graveyard);
                prompts.commander_zone += 1;
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("the commander's owner moves it to the command zone");
            }
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(
                    player, P0,
                    "Blowfly Infestation's controller chooses its target"
                );
                prompts.blowfly_target += 1;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(blowfly_target)),
                    })
                    .expect("Blowfly Infestation must accept the bystander as its target");
            }
            WaitingFor::OrderTriggers { .. } => runner.advance_until_stack_empty(),
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                if prompts.proliferate > 0 {
                    return prompts;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority toward the end step");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while the stack resolves");
            }
            other => panic!("unexpected prompt during P0's end step: {other:?}"),
        }
    }
    panic!("P0's end step did not settle");
}

#[test]
fn blowfly_infestation_triggers_when_commander_dies_to_proliferated_minus_counters() {
    // CR 903.9a only applies in a format with a command zone.
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 2, 42);
    scenario.at_phase(Phase::PostCombatMain);
    let atraxa = scenario.add_real_card(P0, "Atraxa, Praetors' Voice", Zone::Battlefield, db());
    scenario.add_enchantment_from_oracle(P0, "Blowfly Infestation", BLOWFLY_INFESTATION);
    let commander = scenario
        .add_creature(P1, "Opposing Commander", 2, 2)
        .commander()
        .with_minus_counters(1)
        .id();
    let bystander = scenario.add_creature(P1, "Blowfly Target", 3, 3).id();
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&atraxa].name,
        "Atraxa, Praetors' Voice"
    );
    assert_eq!(minus_counters(&runner, commander), 1);

    runner.advance_to_phase(Phase::End);
    assert_eq!(runner.state().phase, Phase::End);
    let prompts = drive_end_step(&mut runner, commander, bystander);

    assert_eq!(
        prompts.proliferate, 1,
        "Atraxa's end-step proliferate must ask once"
    );
    // CR 704.5f + CR 903.9a: the commander died, then went to the command zone.
    assert_eq!(
        prompts.commander_zone, 1,
        "reach guard: the commander must die and be offered the CR 903.9a return"
    );
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);

    // CR 603.10a + CR 603.4: the look-back "had a -1/-1 counter" holds, so the
    // trigger is put on the stack, targets, and resolves.
    assert_eq!(
        prompts.blowfly_target, 1,
        "Blowfly Infestation must trigger and ask for a target when a commander with \
         -1/-1 counters dies"
    );
    assert_eq!(
        minus_counters(&runner, bystander),
        1,
        "Blowfly Infestation's resolved trigger must put a -1/-1 counter on its target"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

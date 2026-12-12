//! CR 508.3a + CR 400.7: the grouped re-base moves an attack declaration's ordinal by the count
//! of its live incarnation's earlier declarations.

use engine::analysis::repetition_delta::{
    grouped_rebase_for_tests, slice_between, RepetitionSlice,
};
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{GameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// One action of the drive: every creature attacks P1, Hellkite Charger's payment is declined,
/// and Brago, King Eternal's trigger exiles and returns only Aurelia, the Warleader.
fn step(runner: &mut GameRunner, attackers: &[ObjectId], aurelia: ObjectId) {
    let action = match &runner.state().waiting_for {
        WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
            order: (0..triggers.len()).collect(),
        },
        WaitingFor::OptionalEffectChoice { .. } => {
            GameAction::DecideOptionalEffect { accept: false }
        }
        WaitingFor::DeclareAttackers {
            player,
            valid_attacker_ids,
            ..
        } if *player == P0 => GameAction::DeclareAttackers {
            attacks: attackers
                .iter()
                .filter(|id| valid_attacker_ids.contains(id))
                .map(|&id| (id, AttackTarget::Player(P1)))
                .collect(),
            bands: vec![],
        },
        WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
            assignments: vec![],
        },
        WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => {
            let aurelia = TargetRef::Object(aurelia);
            let chosen = selection.selected_slots.contains(&Some(aurelia.clone()));
            let legal = target_slots[selection.current_slot]
                .legal_targets
                .contains(&aurelia);
            GameAction::ChooseTarget {
                target: (legal && !chosen).then_some(aurelia),
            }
        }
        WaitingFor::MultiTargetSelection { .. } => GameAction::SelectCards {
            cards: vec![aurelia],
        },
        WaitingFor::Priority { .. } => GameAction::PassPriority,
        other => panic!("the drive has no answer to {other:?}"),
    };
    runner.act(action).expect("the drive's action is legal");
}

/// Each `(incarnation, ordinal)` the slice's pushed triggers record for `id`'s declarations.
fn declarations(slice: &RepetitionSlice, id: ObjectId) -> Vec<(Option<u64>, Option<u32>)> {
    let mut records: Vec<_> = slice
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::StackPush(push)) => match &push.entry.kind {
                StackEntryKind::TriggeredAbility {
                    trigger_event:
                        Some(GameEvent::AttackersDeclared {
                            declaration_records,
                            ..
                        }),
                    ..
                } => Some(declaration_records),
                _ => None,
            },
            _ => None,
        })
        .flatten()
        .filter(|record| record.object_id == id)
        .map(|record| (record.incarnation, record.ordinal_this_turn))
        .collect();
    records.sort();
    records.dedup();
    records
}

/// Hellkite Charger ("Whenever this creature attacks, you may pay {5}{R}{R}. If you do, untap all
/// attacking creatures and after this phase, there is an additional combat phase.") keeps its
/// incarnation, so its ordinal rises each combat. Aurelia, the Warleader ("Whenever Aurelia
/// attacks for the first time each turn, untap all creatures you control. After this phase, there
/// is an additional combat phase.") is returned by Brago, King Eternal ("Whenever Brago deals
/// combat damage to a player, exile any number of target nonland permanents you control, then
/// return those cards to the battlefield under their owner's control.") as a new object each
/// combat, so each of her declarations is her incarnation's first.
#[test]
fn a_rebased_ordinal_counts_the_live_incarnations_declarations() {
    let db = shared_card_db().expect("card db");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_life(P1, 200);
    let charger = scenario.add_real_card(P0, "Hellkite Charger", Zone::Battlefield, db);
    let aurelia = scenario.add_real_card(P0, "Aurelia, the Warleader", Zone::Battlefield, db);
    let brago = scenario.add_real_card(P0, "Brago, King Eternal", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let attackers = [charger, aurelia, brago];
    let mut frames: Vec<GameState> = Vec::new();
    for _ in 0..4000 {
        let state = runner.state();
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { player, .. } if player == P0)
            && state.steps_started_this_turn.count(Phase::BeginCombat) as usize == frames.len() + 2
        {
            frames.push(state.clone());
            if frames.len() == 4 {
                break;
            }
        }
        step(&mut runner, &attackers, aurelia);
    }
    assert_eq!(
        frames.len(),
        4,
        "reach: four declarations of combats 2 to 5"
    );
    let template = slice_between(&frames[1], &frames[2]).expect("one turn");
    let performed = slice_between(&frames[2], &frames[3]).expect("one turn");
    let rebased = grouped_rebase_for_tests(
        [&frames[0], &frames[1], &frames[2]],
        [&frames[1], &frames[2]],
    )
    .expect("the template re-bases onto the next combat");

    let [charger_template, charger_performed] =
        [&template, &performed].map(|slice| declarations(slice, charger));
    assert!(
        !charger_performed.is_empty() && charger_template != charger_performed,
        "reach: the Charger's ordinal rises: {charger_template:?} → {charger_performed:?}"
    );
    assert_eq!(declarations(&rebased, charger), charger_performed);

    let [aurelia_template, aurelia_performed] =
        [&template, &performed].map(|slice| declarations(slice, aurelia));
    assert!(
        !aurelia_performed.is_empty()
            && aurelia_template
                .iter()
                .map(|(at, _)| at)
                .ne(aurelia_performed.iter().map(|(at, _)| at)),
        "reach: Aurelia is a new object each combat: {aurelia_template:?} → {aurelia_performed:?}"
    );
    assert_eq!(declarations(&rebased, aurelia), aurelia_performed);
}

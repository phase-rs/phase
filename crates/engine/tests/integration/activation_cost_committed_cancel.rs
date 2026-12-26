//! CR 601.2h + CR 602.2b: an activated ability's total cost is paid during
//! activation. Withdrawing with `CancelCast` is Phase's own policy rather than
//! a rule: an activation can be withdrawn while no cost has been paid, but once
//! a cost component (such as a mana-leg payment) is actually paid, the
//! activation is committed and `CancelCast` is refused.
//! A `NoCost` activation (Chthonian Nightmare after its X energy announcement)
//! still has an unpaid cost component and stays cancellable at its sacrifice
//! prompt.
//!
//! All tests drive the production activation pipeline through `GameRunner::act`.

use engine::ai_support::legal_actions;
use engine::game::engine::EngineError;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::AbilityKind;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastPaymentMode, PayCostKind, PendingCast, ShardChoice, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::{
    InteractionChoiceId, InteractionOpportunityResponse, InteractionResponseSpec,
    InteractionSessionId,
};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FELOTHAR_ORACLE: &str = "Each creature you control assigns combat damage equal to its toughness rather than its power.\nCreatures you control can attack as though they didn't have defender.\n{3}, {T}, Sacrifice another creature: Draw cards equal to the sacrificed creature's toughness, then discard cards equal to its power.";
const CHTHONIAN_NIGHTMARE_ORACLE: &str = "When this enchantment enters, you get {E}{E}{E} (three energy counters).\nPay X {E}, Sacrifice a creature, Return this enchantment to its owner's hand: Return target creature card with mana value X from your graveyard to the battlefield. Activate only as a sorcery.";
const BIRTHING_POD_ORACLE: &str = "({G/P} can be paid with either {G} or 2 life.)\n{1}{G/P}, {T}, Sacrifice a creature: Search your library for a creature card with mana value equal to 1 plus the sacrificed creature's mana value, put that card onto the battlefield, then shuffle. Activate only as a sorcery.";
const SOLPHIM_ORACLE: &str = "If a source you control would deal noncombat damage to an opponent or a permanent an opponent controls, it deals double that damage to that player or permanent instead.\n{1}{R/P}{R/P}, Discard two cards: Put an indestructible counter on Solphim. ({R/P} can be paid with either {R} or 2 life.)";

fn colorless(n: usize) -> Vec<ManaUnit> {
    (0..n)
        .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
        .collect()
}

fn pool_total(runner: &GameRunner) -> usize {
    runner.state().players[P0.0 as usize].mana_pool.total()
}

fn life(runner: &GameRunner, player: engine::types::player::PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

fn activated_ability_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(ability.kind, AbilityKind::Activated))
        .expect("activated ability")
}

fn activate(
    runner: &mut GameRunner,
    source: ObjectId,
    payment_mode: CastPaymentMode,
) -> WaitingFor {
    let ability_index = activated_ability_index(runner, source);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode,
        })
        .expect("begin activation")
        .waiting_for
}

fn pass(runner: &mut GameRunner) -> WaitingFor {
    runner
        .act(GameAction::PassPriority)
        .expect("pass priority")
        .waiting_for
}

fn pending(runner: &GameRunner) -> &PendingCast {
    runner
        .state()
        .pending_cast
        .as_deref()
        .or_else(|| runner.state().waiting_for.pending_cast_ref())
        .expect("pending activation root")
}

fn reject_committed_cancel(runner: &mut GameRunner, waiting_before: &WaitingFor) {
    assert!(
        !legal_actions(runner.state()).contains(&GameAction::CancelCast),
        "a committed activation must not offer CancelCast"
    );
    assert!(
        !runner.state().allows_cancel_cast,
        "a committed activation must not derive a cancel affordance"
    );
    let error = runner
        .act(GameAction::CancelCast)
        .expect_err("a committed activation cannot be cancelled");
    assert!(
        matches!(
            &error,
            EngineError::ActionNotAllowed(message)
                if message == "Cannot cancel an activation after a cost is paid"
        ),
        "{error:?}"
    );
    assert_eq!(
        runner.state().waiting_for,
        *waiting_before,
        "a rejected cancel must preserve the prompt"
    );
}

fn viewer_mana_group_escape(runner: &GameRunner) -> Option<Option<InteractionChoiceId>> {
    let mut bound = runner.state().clone();
    bind_interaction_authority(
        &mut bound,
        InteractionSessionId("activation-cost-committed-cancel".to_string()),
    )
    .expect("interaction authority binds");
    let filtered = filter_state_for_viewer(&bound, P0);
    let view = derive_viewer_interaction(&bound, &filtered, P0);
    view.opportunities
        .iter()
        .find_map(|opportunity| match &opportunity.response {
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::ManaGroups { escape, .. },
                ..
            } => Some(escape.clone()),
            _ => None,
        })
}

#[test]
fn felothar_auto_commits_after_mana_and_rejects_cancel_at_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless(3));
    let felothar = scenario
        .add_creature(P0, "Felothar the Steadfast", 0, 5)
        .from_oracle_text(FELOTHAR_ORACLE)
        .id();
    let victim = scenario.add_creature(P0, "Sacrifice Victim", 2, 3).id();
    let mut runner = scenario.build();

    let waiting = activate(&mut runner, felothar, CastPaymentMode::Auto);
    assert!(
        matches!(
            waiting,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{waiting:?}"
    );
    assert!(pending(&runner).activation_cost_committed);
    assert_eq!(pool_total(&runner), 0, "the mana leg was paid");
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);

    let before = runner.state().waiting_for.clone();
    reject_committed_cancel(&mut runner, &before);
    assert_eq!(pool_total(&runner), 0);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());

    let waiting = runner
        .act(GameAction::SelectCards {
            cards: vec![victim],
        })
        .expect("sacrifice completes the activation")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&felothar].tapped);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
}

#[test]
fn felothar_manual_allows_prepayment_cancel_but_rejects_after_mana_paid() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless(3));
    let felothar = scenario
        .add_creature(P0, "Felothar the Steadfast", 0, 5)
        .from_oracle_text(FELOTHAR_ORACLE)
        .id();
    let victim = scenario.add_creature(P0, "Sacrifice Victim", 2, 3).id();
    let mut runner = scenario.build();

    let waiting = activate(&mut runner, felothar, CastPaymentMode::Manual);
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player, .. } if player == P0),
        "{waiting:?}"
    );
    assert!(!pending(&runner).activation_cost_committed);
    assert!(
        runner.state().allows_cancel_cast,
        "an uncommitted manual mana payment permits withdrawal"
    );
    assert!(legal_actions(runner.state()).contains(&GameAction::CancelCast));

    let waiting = runner
        .act(GameAction::CancelCast)
        .expect("manual prepayment cancel succeeds")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert_eq!(pool_total(&runner), 3, "pool preserved by the cancel");
    assert!(!runner.state().objects[&felothar].tapped);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_cast.is_none());

    let waiting = activate(&mut runner, felothar, CastPaymentMode::Manual);
    assert!(
        matches!(waiting, WaitingFor::ManaPayment { player, .. } if player == P0),
        "{waiting:?}"
    );
    assert!(!pending(&runner).activation_cost_committed);
    assert!(runner.state().allows_cancel_cast);
    let waiting = pass(&mut runner);
    assert!(
        matches!(
            waiting,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{waiting:?}"
    );
    assert!(pending(&runner).activation_cost_committed);
    assert_eq!(pool_total(&runner), 0, "the mana leg was paid");

    let before = runner.state().waiting_for.clone();
    reject_committed_cancel(&mut runner, &before);
    assert_eq!(pool_total(&runner), 0);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);

    let waiting = runner
        .act(GameAction::SelectCards {
            cards: vec![victim],
        })
        .expect("sacrifice completes the activation")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&felothar].tapped);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
}

#[test]
fn chthonian_auto_zero_obligation_does_not_block_cancel_at_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nightmare = scenario
        .add_creature(P0, "Chthonian Nightmare", 0, 0)
        .as_enchantment()
        .from_oracle_text(CHTHONIAN_NIGHTMARE_ORACLE)
        .id();
    let sacrifice = scenario.add_creature(P0, "Sacrifice Me", 1, 1).id();
    let _gy_creature = scenario
        .add_creature_to_graveyard(P0, "Graveyard Return", 2, 2)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![],
            generic: 2,
        })
        .id();
    let mut runner = scenario.build();
    runner.state_mut().players[P0.0 as usize].energy = 3;

    let mut waiting = activate(&mut runner, nightmare, CastPaymentMode::Auto);
    let mut saw_choose_x = false;
    for _ in 0..16 {
        match waiting.clone() {
            WaitingFor::ChooseXValue { .. } => {
                waiting = runner
                    .act(GameAction::ChooseX { value: 2 })
                    .expect("announce X = 2")
                    .waiting_for;
                saw_choose_x = true;
            }
            WaitingFor::ManaPayment { .. } => {
                waiting = pass(&mut runner);
            }
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            } => break,
            other => panic!("unexpected waiting state before sacrifice: {other:?}"),
        }
    }
    assert!(saw_choose_x, "the activation must announce X");
    assert!(matches!(
        waiting,
        WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            ..
        }
    ));
    assert!(
        !pending(&runner).activation_cost_committed,
        "a zero-obligation energy cost must not commit the activation"
    );
    assert!(
        runner.state().allows_cancel_cast,
        "an uncommitted sacrifice prompt permits withdrawal"
    );
    assert!(legal_actions(runner.state()).contains(&GameAction::CancelCast));

    let waiting = runner
        .act(GameAction::CancelCast)
        .expect("an uncommitted sacrifice prompt can be cancelled")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert_eq!(runner.state().players[P0.0 as usize].energy, 3);
    assert_eq!(runner.state().objects[&nightmare].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Battlefield);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_cast.is_none());
}

#[test]
fn birthing_pod_phyrexian_cancel_prepayment_and_commit_after_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless(1));
    let pod = scenario
        .add_artifact_from_oracle(P0, "Birthing Pod", BIRTHING_POD_ORACLE)
        .id();
    let victim = scenario.add_creature(P0, "Sacrifice Fodder", 1, 1).id();
    let mut runner = scenario.build();

    let mut waiting = activate(&mut runner, pod, CastPaymentMode::Auto);
    for _ in 0..8 {
        match &waiting {
            WaitingFor::ManaPayment { .. } => waiting = pass(&mut runner),
            WaitingFor::PhyrexianPayment { .. } => break,
            other => panic!("unexpected waiting state reaching PhyrexianPayment: {other:?}"),
        }
    }
    let WaitingFor::PhyrexianPayment { shards, .. } = waiting else {
        panic!("expected PhyrexianPayment, got {waiting:?}");
    };
    assert_eq!(shards.len(), 1, "one Phyrexian symbol in {{1}}{{G/P}}");
    assert!(!pending(&runner).activation_cost_committed);
    assert!(
        runner.state().allows_cancel_cast,
        "an uncommitted PhyrexianPayment permits withdrawal"
    );
    assert!(
        matches!(viewer_mana_group_escape(&runner), Some(Some(_))),
        "uncommitted PhyrexianPayment must expose the ManaGroups escape"
    );
    assert!(legal_actions(runner.state()).contains(&GameAction::CancelCast));

    let waiting = runner
        .act(GameAction::CancelCast)
        .expect("uncommitted PhyrexianPayment cancel succeeds")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert!(!runner.state().objects[&pod].tapped);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    assert_eq!(life(&runner, P0), 20);
    assert_eq!(pool_total(&runner), 1);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_cast.is_none());

    let mut waiting = activate(&mut runner, pod, CastPaymentMode::Auto);
    for _ in 0..8 {
        match &waiting {
            WaitingFor::ManaPayment { .. } => waiting = pass(&mut runner),
            WaitingFor::PhyrexianPayment { .. } => break,
            other => panic!("unexpected waiting state reaching PhyrexianPayment: {other:?}"),
        }
    }
    assert!(matches!(waiting, WaitingFor::PhyrexianPayment { .. }));
    assert!(!pending(&runner).activation_cost_committed);
    assert!(runner.state().allows_cancel_cast);
    let waiting = runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("submit the Phyrexian choice")
        .waiting_for;
    assert!(
        matches!(
            waiting,
            WaitingFor::PayCost {
                kind: PayCostKind::Sacrifice,
                ..
            }
        ),
        "{waiting:?}"
    );
    assert!(pending(&runner).activation_cost_committed);
    assert_eq!(life(&runner, P0), 18);
    assert_eq!(pool_total(&runner), 0, "the {{1}} mana leg was paid");

    let before = runner.state().waiting_for.clone();
    reject_committed_cancel(&mut runner, &before);
    assert_eq!(life(&runner, P0), 18);
    assert_eq!(pool_total(&runner), 0);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);

    let waiting = runner
        .act(GameAction::SelectCards {
            cards: vec![victim],
        })
        .expect("sacrifice completes the activation")
        .waiting_for;
    assert!(matches!(waiting, WaitingFor::Priority { player } if player == P0));
    assert_eq!(runner.state().stack.len(), 1);
    assert!(runner.state().objects[&pod].tapped);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
}

#[test]
fn solphim_committed_phyrexian_projection_hides_escape_and_rejects_cancel() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, colorless(1));
    let solphim = scenario
        .add_creature(P0, "Solphim, Mayhem Dominus", 5, 4)
        .from_oracle_text(SOLPHIM_ORACLE)
        .id();
    let discard_a = scenario.add_card_to_hand(P0, "Discard Fodder A");
    let discard_b = scenario.add_card_to_hand(P0, "Discard Fodder B");
    let mut runner = scenario.build();

    let waiting = activate(&mut runner, solphim, CastPaymentMode::Auto);
    assert!(
        matches!(
            waiting,
            WaitingFor::PayCost {
                kind: PayCostKind::Discard,
                ..
            }
        ),
        "{waiting:?}"
    );
    assert!(!pending(&runner).activation_cost_committed);
    assert!(
        runner.state().allows_cancel_cast,
        "an uncommitted discard cost permits withdrawal"
    );

    let waiting = runner
        .act(GameAction::SelectCards {
            cards: vec![discard_a, discard_b],
        })
        .expect("discard two cards")
        .waiting_for;
    let WaitingFor::PhyrexianPayment { shards, .. } = waiting else {
        panic!("expected PhyrexianPayment, got {waiting:?}");
    };
    assert_eq!(
        shards.len(),
        2,
        "two Phyrexian symbols in {{1}}{{R/P}}{{R/P}}"
    );
    assert!(pending(&runner).activation_cost_committed);
    assert!(
        matches!(viewer_mana_group_escape(&runner), Some(None)),
        "committed PhyrexianPayment must hide the ManaGroups escape"
    );
    assert_eq!(runner.state().objects[&discard_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&discard_b].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&solphim].zone, Zone::Battlefield);
    assert_eq!(life(&runner, P0), 20);
    assert_eq!(pool_total(&runner), 1);

    let before = runner.state().waiting_for.clone();
    reject_committed_cancel(&mut runner, &before);
    assert_eq!(runner.state().objects[&discard_a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&discard_b].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&solphim].zone, Zone::Battlefield);
    assert_eq!(life(&runner, P0), 20);
    assert_eq!(pool_total(&runner), 1);
}

//! Issue #11473: Loop shortcut not offered for two Scute Swarms when their landfall triggers are
//! ordered differently from the prompt's listing.

use std::cell::RefCell;
use std::rc::Rc;

use engine::analysis::decision_template::IterationCount;
use engine::analysis::loop_check::ShortcutResponse;
use engine::database::card_db::CardDatabase;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastPaymentMode, GameState, LoopDetectionMode, PendingTriggerSummary, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

struct Answers<F> {
    untap: Option<ObjectId>,
    bounce: Option<ObjectId>,
    order: F,
}

fn settle<F: Fn(&[PendingTriggerSummary], &GameState) -> Vec<usize>>(
    runner: &mut GameRunner,
    answers: &Answers<F>,
) -> bool {
    for _ in 0..2_000 {
        match runner.state().waiting_for.clone() {
            WaitingFor::LoopShortcut { .. } => return true,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return false,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accept optional effect");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order = (answers.order)(&triggers, runner.state());
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("order triggers");
            }
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![0] })
                    .expect("choose mode 0");
            }
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: answers.untap.map(TargetRef::Object),
                    })
                    .expect("target untap");
            }
            WaitingFor::EffectZoneChoice { cards, .. } => {
                let land = answers
                    .bounce
                    .filter(|land| cards.contains(land))
                    .unwrap_or(cards[0]);
                runner
                    .act(GameAction::SelectCards { cards: vec![land] })
                    .expect("return land");
            }
            WaitingFor::ChooseOneOfBranch { branches, .. } => {
                let untap = branches
                    .iter()
                    .position(|branch| {
                        branch
                            .description
                            .as_deref()
                            .is_some_and(|text| text.to_lowercase().contains("untap"))
                    })
                    .expect("untap branch");
                runner
                    .act(GameAction::ChooseBranch { index: untap })
                    .expect("choose untap");
            }
            WaitingFor::ResolveAllConsent { .. }
            | WaitingFor::ResolveAllReady { .. }
            | WaitingFor::MeldPairChoice { .. }
            | WaitingFor::MeldAttackTargetChoice { .. }
            | WaitingFor::EntryAttackTargetChoice { .. }
            | WaitingFor::MulliganDecision { .. }
            | WaitingFor::OpeningHandBottomCards { .. }
            | WaitingFor::ManaPayment { .. }
            | WaitingFor::ManaSourceSelection { .. }
            | WaitingFor::AssistChoosePlayer { .. }
            | WaitingFor::AssistPayment { .. }
            | WaitingFor::ChooseXValue { .. }
            | WaitingFor::DeclareAttackers { .. }
            | WaitingFor::DeclareBlockers { .. }
            | WaitingFor::UntapChoice { .. }
            | WaitingFor::ChooseUntapSubset { .. }
            | WaitingFor::ExertChoice { .. }
            | WaitingFor::EnlistChoice { .. }
            | WaitingFor::GameOver { .. }
            | WaitingFor::ReplacementChoice { .. }
            | WaitingFor::ReplacementDecisionOrder { .. }
            | WaitingFor::EntryControllerChoice { .. }
            | WaitingFor::CopyTargetChoice { .. }
            | WaitingFor::ExploreChoice { .. }
            | WaitingFor::ReturnAsAuraTarget { .. }
            | WaitingFor::ChooseTokenHost { .. }
            | WaitingFor::EquipTarget { .. }
            | WaitingFor::CrewVehicle { .. }
            | WaitingFor::StationTarget { .. }
            | WaitingFor::SaddleMount { .. }
            | WaitingFor::ScryChoice { .. }
            | WaitingFor::RippleRevealChoice { .. }
            | WaitingFor::RippleBottomOrder { .. }
            | WaitingFor::RevealUntilBottomOrder { .. }
            | WaitingFor::DigBottomOrder { .. }
            | WaitingFor::ArrangePlanarDeckTopChoice { .. }
            | WaitingFor::RedistributeLifeTotals { .. }
            | WaitingFor::CoinFlipKeepChoice { .. }
            | WaitingFor::DieKeepChoice { .. }
            | WaitingFor::DigChoice { .. }
            | WaitingFor::DigRestSplitChoice { .. }
            | WaitingFor::SurveilChoice { .. }
            | WaitingFor::RevealChoice { .. }
            | WaitingFor::SearchChoice { .. }
            | WaitingFor::SearchPartitionChoice { .. }
            | WaitingFor::OutsideGameChoice { .. }
            | WaitingFor::ChooseFromZoneChoice { .. }
            | WaitingFor::BeholdChoice { .. }
            | WaitingFor::EmpowerJaceChoice { .. }
            | WaitingFor::MemberOrderChoice { .. }
            | WaitingFor::ConniveDiscard { .. }
            | WaitingFor::DiscardChoice { .. }
            | WaitingFor::HeroEventChoice { .. }
            | WaitingFor::DrawnThisTurnTopdeckChoice { .. }
            | WaitingFor::LearnChoice { .. }
            | WaitingFor::ManifestDreadChoice { .. }
            | WaitingFor::BetweenGamesSideboard { .. }
            | WaitingFor::BetweenGamesChoosePlayDraw { .. }
            | WaitingFor::ChooseStartingPlayer { .. }
            | WaitingFor::NamedChoice { .. }
            | WaitingFor::OpponentGuess { .. }
            | WaitingFor::SpellbookDraft { .. }
            | WaitingFor::DamageSourceChoice { .. }
            | WaitingFor::ModeChoice { .. }
            | WaitingFor::DiscardToHandSize { .. }
            | WaitingFor::OptionalCostChoice { .. }
            | WaitingFor::ChooseGiftRecipient { .. }
            | WaitingFor::SpliceOffer { .. }
            | WaitingFor::DefilerPayment { .. }
            | WaitingFor::OrderCostReductions { .. }
            | WaitingFor::CastOffer { .. }
            | WaitingFor::ModalFaceChoice { .. }
            | WaitingFor::AlternativeCastChoice { .. }
            | WaitingFor::MutateMergeChoice { .. }
            | WaitingFor::CipherEncodeChoice { .. }
            | WaitingFor::CastingVariantChoice { .. }
            | WaitingFor::ChoosePermanentTypeSlot { .. }
            | WaitingFor::MultiTargetSelection { .. }
            | WaitingFor::ResolutionOptionalPaymentChoice { .. }
            | WaitingFor::PairChoice { .. }
            | WaitingFor::TributeChoice { .. }
            | WaitingFor::MiracleReveal { .. }
            | WaitingFor::OpponentMayChoice { .. }
            | WaitingFor::RespondToShortcut { .. }
            | WaitingFor::PrecastCopyShortcutOffer { .. }
            | WaitingFor::RespondToPrecastCopyShortcut { .. }
            | WaitingFor::UnlessPayment { .. }
            | WaitingFor::UnlessPaymentChooseCost { .. }
            | WaitingFor::WardDiscardChoice { .. }
            | WaitingFor::UnlessBlightChoice { .. }
            | WaitingFor::WardSacrificeChoice { .. }
            | WaitingFor::UnlessBounceChoice { .. }
            | WaitingFor::ChooseRingBearer { .. }
            | WaitingFor::ChooseRoomDoor { .. }
            | WaitingFor::ChooseDungeon { .. }
            | WaitingFor::ChooseDungeonRoom { .. }
            | WaitingFor::SpecializeColor { .. }
            | WaitingFor::PayCost { .. }
            | WaitingFor::ActivationCostOneOfChoice { .. }
            | WaitingFor::CostTypeChoice { .. }
            | WaitingFor::BlightChoice { .. }
            | WaitingFor::PayManaAbilityMana { .. }
            | WaitingFor::ManaAbilityManaPayment { .. }
            | WaitingFor::ChooseManaColor { .. }
            | WaitingFor::CollectEvidenceChoice { .. }
            | WaitingFor::HarmonizeTapChoice { .. }
            | WaitingFor::RevealUntilKeptChoice { .. }
            | WaitingFor::RepeatDecision { .. }
            | WaitingFor::TopOrBottomChoice { .. }
            | WaitingFor::PopulateChoice { .. }
            | WaitingFor::ClashChooseOpponent { .. }
            | WaitingFor::ChooseFromZoneOpponentChooser { .. }
            | WaitingFor::ChooseAnnouncingOpponent { .. }
            | WaitingFor::ClashCardPlacement { .. }
            | WaitingFor::PhysicalContest { .. }
            | WaitingFor::VoteChoice { .. }
            | WaitingFor::SeparatePilesChooseOpponent { .. }
            | WaitingFor::SeparatePilesPartition { .. }
            | WaitingFor::SeparatePilesChoice { .. }
            | WaitingFor::SecretAgendaChoice { .. }
            | WaitingFor::CompanionReveal { .. }
            | WaitingFor::ChooseLegend { .. }
            | WaitingFor::CommanderZoneChoice { .. }
            | WaitingFor::BattleProtectorChoice { .. }
            | WaitingFor::ProliferateChoice { .. }
            | WaitingFor::TimeTravelChoice { .. }
            | WaitingFor::ChooseObjectsSelection { .. }
            | WaitingFor::CategoryChoice { .. }
            | WaitingFor::EachPlayerCopyChosenSelection { .. }
            | WaitingFor::KeepWithinTotalPowerChoice { .. }
            | WaitingFor::KeepExactPermanentsChoice { .. }
            | WaitingFor::CopyRetarget { .. }
            | WaitingFor::AssignCombatDamage { .. }
            | WaitingFor::AssignBlockerDamage { .. }
            | WaitingFor::DistributeAmong { .. }
            | WaitingFor::MoveCountersDistribution { .. }
            | WaitingFor::RemoveCountersChoice { .. }
            | WaitingFor::PayAmountChoice { .. }
            | WaitingFor::RetargetChoice { .. }
            | WaitingFor::CombatTaxPayment { .. }
            | WaitingFor::PhyrexianPayment { .. } => {
                panic!("unhandled prompt: {:?}", runner.state().waiting_for);
            }
        }
    }
    panic!("repetition did not settle");
}

fn repetition<F: Fn(&[PendingTriggerSummary], &GameState) -> Vec<usize>>(
    runner: &mut GameRunner,
    source: ObjectId,
    ability_index: usize,
    answers: &Answers<F>,
) -> bool {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate");
    settle(runner, answers)
}

struct TwoScuteBoard<F> {
    runner: GameRunner,
    gardener: ObjectId,
    answers: Answers<F>,
}

fn two_scute_board<F: Fn(&[PendingTriggerSummary], &GameState) -> Vec<usize>>(
    order: F,
    db: &CardDatabase,
) -> TwoScuteBoard<F> {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Scute Swarm", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Retreat to Coralhelm", Zone::Battlefield, db);
    let gardener = scenario.add_real_card(P0, "Budoka Gardener", Zone::Battlefield, db);
    for _ in 0..6 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let chancery = scenario.add_real_card(P0, "Azorius Chancery", Zone::Hand, db);
    for _ in 0..300 {
        scenario.add_real_card(P1, "Forest", Zone::Library, db);
    }
    let mut runner = scenario.build();
    runner.state_mut().loop_detection = LoopDetectionMode::Interactive;
    TwoScuteBoard {
        runner,
        gardener,
        answers: Answers {
            untap: Some(gardener),
            bounce: Some(chancery),
            order,
        },
    }
}

fn take(runner: &mut GameRunner, n: u32) -> Vec<GameEvent> {
    runner
        .act(GameAction::DeclareShortcut {
            count: IterationCount::Fixed(n),
            template: None,
        })
        .expect("P0 proposes the shortcut");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::RespondToShortcut { player, .. } if player == P1),
        "P1 responds: {:?}",
        runner.state().waiting_for
    );
    let events = runner
        .act(GameAction::RespondToShortcut {
            response: ShortcutResponse::Accept,
        })
        .expect("P1 accepts the shortcut")
        .events;
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the take ends with P0's priority: {:?}",
        runner.state().waiting_for
    );
    events
}

fn offered_count(state: &GameState) -> u32 {
    let WaitingFor::LoopShortcut { schema, .. } = &state.waiting_for else {
        panic!("expected loop shortcut, got {:?}", state.waiting_for);
    };
    match schema.iteration_count {
        IterationCount::Fixed(n) => n,
        IterationCount::WithoutEnd => panic!("states no count"),
    }
}

fn named_on_battlefield(state: &GameState, name: &str) -> usize {
    state
        .battlefield
        .iter()
        .filter(|id| state.objects[id].name == name)
        .count()
}

/// The source id of each trigger `events` resolved, in order, with `None` at each resolution of
/// `marker`'s ability, which begins a repetition.
fn resolutions(events: &[GameEvent], marker: ObjectId) -> Vec<Option<ObjectId>> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved { source_id, .. } if *source_id == marker => Some(None),
            GameEvent::EffectResolved { source_id, .. } => Some(Some(*source_id)),
            _ => None,
        })
        .collect()
}

/// CR 603.3b + CR 732.2a: the two original Scute Swarms keep their submitted relative resolution
/// order in every repetition the accepted shortcut performs. Stack order is bottom-to-top in the
/// submitted action, so resolution order is the reverse of the submitted action order.
fn assert_original_scute_resolution_order_preserved(
    events: &[GameEvent],
    marker: ObjectId,
    expected_resolution_order: &[ObjectId; 2],
) {
    let performed = resolutions(events, marker);
    let each: Vec<&[Option<ObjectId>]> = performed.split(Option::is_none).skip(1).collect();
    assert!(
        !each.is_empty(),
        "no repetitions found in events: {performed:?}"
    );
    for repetition in each {
        let scute_ids: Vec<ObjectId> = repetition
            .iter()
            .filter_map(|source| match source {
                Some(id)
                    if *id == expected_resolution_order[0]
                        || *id == expected_resolution_order[1] =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            scute_ids,
            expected_resolution_order.to_vec(),
            "original Scute Swarms resolved out of submitted order in repetition: {repetition:?}"
        );
    }
}

#[test]
fn two_scute_swarms_prompt_order_offers_shortcut() {
    let db =
        shared_card_db().expect("card database must be available for the Scute Swarm regression");
    let submitted = Rc::new(RefCell::new(None::<[ObjectId; 2]>));
    let submitted_capture = Rc::clone(&submitted);
    let mut board = two_scute_board(
        move |triggers, _| {
            let scute_ids: Vec<ObjectId> = triggers
                .iter()
                .filter(|t| t.source_name == "Scute Swarm")
                .map(|t| t.source_id)
                .collect();
            if scute_ids.len() == 2 {
                *submitted_capture.borrow_mut() = Some([scute_ids[0], scute_ids[1]]);
            }
            (0..triggers.len()).collect()
        },
        db,
    );
    let offered = repetition(&mut board.runner, board.gardener, 0, &board.answers);
    assert!(offered, "loop shortcut should be offered for prompt order");
    let submitted_scutes = submitted
        .borrow()
        .expect("should have captured Scute trigger order");
    let expected_resolution_order = [submitted_scutes[1], submitted_scutes[0]];
    let (before_scutes, n) = (
        named_on_battlefield(board.runner.state(), "Scute Swarm"),
        offered_count(board.runner.state()),
    );
    let events = take(&mut board.runner, n);
    let after_scutes = named_on_battlefield(board.runner.state(), "Scute Swarm");
    assert_eq!(after_scutes, before_scutes * 2usize.pow(n));
    assert_original_scute_resolution_order_preserved(
        &events,
        board.gardener,
        &expected_resolution_order,
    );
}

#[test]
fn two_scute_swarms_reversed_scute_orderings_offer_shortcut() {
    let db =
        shared_card_db().expect("card database must be available for the Scute Swarm regression");
    let submitted = Rc::new(RefCell::new(None::<[ObjectId; 2]>));
    let submitted_capture = Rc::clone(&submitted);
    let mut board = two_scute_board(
        move |triggers, _| {
            let order: Vec<usize> = (0..triggers.len()).rev().collect();
            let scute_ids: Vec<ObjectId> = order
                .iter()
                .filter_map(|&i| {
                    let t = &triggers[i];
                    (t.source_name == "Scute Swarm").then_some(t.source_id)
                })
                .collect();
            if scute_ids.len() == 2 {
                *submitted_capture.borrow_mut() = Some([scute_ids[0], scute_ids[1]]);
            }
            order
        },
        db,
    );
    let offered = repetition(&mut board.runner, board.gardener, 0, &board.answers);
    assert!(
        offered,
        "loop shortcut should be offered for reversed order"
    );
    let submitted_scutes = submitted
        .borrow()
        .expect("should have captured Scute trigger order");
    let expected_resolution_order = [submitted_scutes[1], submitted_scutes[0]];
    let (before_scutes, n) = (
        named_on_battlefield(board.runner.state(), "Scute Swarm"),
        offered_count(board.runner.state()),
    );
    let events = take(&mut board.runner, n);
    let after_scutes = named_on_battlefield(board.runner.state(), "Scute Swarm");
    assert_eq!(after_scutes, before_scutes * 2usize.pow(n));
    assert_original_scute_resolution_order_preserved(
        &events,
        board.gardener,
        &expected_resolution_order,
    );
}

#[test]
fn two_scute_swarms_swapped_scutes_offers_shortcut() {
    let db =
        shared_card_db().expect("card database must be available for the Scute Swarm regression");
    let submitted = Rc::new(RefCell::new(None::<[ObjectId; 2]>));
    let submitted_capture = Rc::clone(&submitted);
    let mut board = two_scute_board(
        move |triggers, _| {
            let scute_indices: Vec<usize> = triggers
                .iter()
                .enumerate()
                .filter(|(_, t)| t.source_name == "Scute Swarm")
                .map(|(i, _)| i)
                .collect();
            assert_eq!(
                scute_indices.len(),
                2,
                "expected 2 Scute Swarms in triggers: {triggers:?}"
            );
            let mut order: Vec<usize> = (0..triggers.len()).collect();
            order.swap(scute_indices[0], scute_indices[1]);
            let scute_ids: Vec<ObjectId> = order
                .iter()
                .filter_map(|&i| {
                    let t = &triggers[i];
                    (t.source_name == "Scute Swarm").then_some(t.source_id)
                })
                .collect();
            *submitted_capture.borrow_mut() = Some([scute_ids[0], scute_ids[1]]);
            order
        },
        db,
    );
    let offered = repetition(&mut board.runner, board.gardener, 0, &board.answers);
    assert!(
        offered,
        "loop shortcut should be offered for swapped Scute Swarms"
    );
    let submitted_scutes = submitted
        .borrow()
        .expect("should have captured Scute trigger order");
    let expected_resolution_order = [submitted_scutes[1], submitted_scutes[0]];
    let (before_scutes, n) = (
        named_on_battlefield(board.runner.state(), "Scute Swarm"),
        offered_count(board.runner.state()),
    );
    let events = take(&mut board.runner, n);
    let after_scutes = named_on_battlefield(board.runner.state(), "Scute Swarm");
    assert_eq!(after_scutes, before_scutes * 2usize.pow(n));
    assert_original_scute_resolution_order_preserved(
        &events,
        board.gardener,
        &expected_resolution_order,
    );
}

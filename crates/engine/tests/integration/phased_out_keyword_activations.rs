//! CR 702.26b: a phased-out permanent is treated as though it does not exist. It can't be crewed,
//! saddled or stationed, and a phased-out creature can't pay for crew, saddle or station.

use engine::ai_support::{candidate_actions, legal_actions};
use engine::game::engine::{
    creature_can_pay_crew, keyword_priority_preflight_for_tests, EngineError,
    KeywordPriorityPreflightCounts,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// A keyword ability whose cost is tapping creatures, on a real card.
struct TapActivation {
    card: &'static str,
    /// The action on the given source: with no creature it opens the prompt, with one it answers it.
    action: fn(ObjectId, Option<ObjectId>) -> GameAction,
    /// How many sources of this keyword the auto-pass preflight found.
    announced: fn(KeywordPriorityPreflightCounts) -> usize,
}

const TAP_ACTIVATIONS: [TapActivation; 3] = [
    TapActivation {
        card: "Smuggler's Copter",
        action: |vehicle_id, creature| GameAction::CrewVehicle {
            vehicle_id,
            creature_ids: creature.into_iter().collect(),
        },
        announced: |counts| counts.crew,
    },
    TapActivation {
        card: "Rambling Possum",
        action: |mount_id, creature| GameAction::SaddleMount {
            mount_id,
            creature_ids: creature.into_iter().collect(),
        },
        announced: |counts| counts.saddle,
    },
    TapActivation {
        card: "Uthros Research Craft",
        action: |spacecraft_id, creature_id| GameAction::ActivateStation {
            spacecraft_id,
            creature_id,
        },
        announced: |counts| counts.station,
    },
];

/// P0's precombat main phase with these cards of P0, this mana in P0's pool, and enough cards in
/// each library for the draws of two turns. Returns the ids in the order of the cards.
fn main_phase<const N: usize>(
    cards: [(&str, Zone); N],
    mana: &[ManaType],
) -> (GameRunner, [ObjectId; N]) {
    let db = shared_card_db().expect("the integration card fixture loads");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island"; 5]);
    }
    let ids = cards.map(|(name, zone)| scenario.add_real_card(P0, name, zone, db));
    let pool = mana
        .iter()
        .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]));
    scenario.with_mana_pool(P0, pool.collect());
    (scenario.build(), ids)
}

/// `player` has priority in their own precombat main phase and the stack is empty.
fn in_own_main_phase(state: &GameState, player: PlayerId) -> bool {
    state.active_player == player
        && state.phase == Phase::PreCombatMain
        && state.stack.is_empty()
        && state.waiting_for == WaitingFor::Priority { player }
}

/// Pass priority, attacking with nothing, until `player`'s precombat main phase.
fn advance_to_main(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..64 {
        if in_own_main_phase(runner.state(), player) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("a legal action");
    }
    panic!("never reached {player:?}'s precombat main phase");
}

fn phased_out(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].is_phased_out_permanent()
}

fn tapped(runner: &GameRunner) -> Vec<ObjectId> {
    let state = runner.state();
    let battlefield = state.battlefield.iter().copied();
    battlefield.filter(|id| state.objects[id].tapped).collect()
}

/// The legal actions, the raw candidates and the auto-pass preflight all offer `start`, or none do.
#[track_caller]
fn assert_offered(runner: &GameRunner, row: &TapActivation, start: &GameAction, expected: bool) {
    let (state, card) = (runner.state(), row.card);
    let legal = legal_actions(state).contains(start);
    assert_eq!(legal, expected, "{card}: legal actions");
    let raw = candidate_actions(state).iter().any(|c| c.action == *start);
    assert_eq!(raw, expected, "{card}: raw candidates");
    let announced = (row.announced)(keyword_priority_preflight_for_tests(state));
    assert_eq!(announced, usize::from(expected), "{card}: preflight");
}

/// The engine refuses `action`: nothing is tapped or put on the stack and the prompt stays.
#[track_caller]
fn assert_refused(runner: &mut GameRunner, action: GameAction, label: &str) -> EngineError {
    let prompt = runner.state().waiting_for.clone();
    let Err(error) = runner.act(action) else {
        panic!("{label}: accepted, tapped {:?}", tapped(runner));
    };
    assert_eq!(tapped(runner), [], "{label}");
    assert!(runner.state().stack.is_empty(), "{label}");
    assert_eq!(runner.state().waiting_for, prompt, "{label}");
    error
}

/// The engine accepts `action`: it taps exactly `payer` and the ability is on the stack.
#[track_caller]
fn assert_paid_by(runner: &mut GameRunner, action: GameAction, payer: ObjectId, label: &str) {
    if let Err(error) = runner.act(action) {
        panic!("{label}: refused: {error:?}");
    }
    assert_eq!(tapped(runner), [payer], "{label}");
    assert_eq!(runner.state().stack.len(), 1, "{label}");
}

/// The creatures the open prompt lists and, for crew and saddle, the power each contributes.
fn listed(runner: &GameRunner) -> (Vec<ObjectId>, Option<Vec<i32>>) {
    match &runner.state().waiting_for {
        WaitingFor::CrewVehicle {
            eligible_creatures,
            contributions,
            ..
        }
        | WaitingFor::SaddleMount {
            eligible_creatures,
            contributions,
            ..
        } => (eligible_creatures.clone(), Some(contributions.clone())),
        WaitingFor::StationTarget {
            eligible_creatures, ..
        } => (eligible_creatures.clone(), None),
        other => panic!("expected a crew, saddle or station prompt, got {other:?}"),
    }
}

#[test]
fn phased_out_permanent_is_neither_offered_nor_activated() {
    for row in &TAP_ACTIVATIONS {
        let card = row.card;
        let (mut runner, [source, _, protection, bears]) = main_phase(
            [
                (card, Zone::Battlefield),
                ("Grizzly Bears", Zone::Battlefield),
                ("Teferi's Protection", Zone::Hand),
                ("Grizzly Bears", Zone::Hand),
            ],
            &[
                ManaType::White,
                ManaType::White,
                ManaType::White,
                ManaType::Green,
                ManaType::Green,
            ],
        );
        let start = (row.action)(source, None);
        assert_offered(&runner, row, &start, true);

        // The Bears cast after Teferi's Protection could pay.
        runner.cast(protection).resolve();
        runner.cast(bears).resolve();
        assert!(phased_out(&runner, source), "{card}");
        assert!(!phased_out(&runner, bears), "{card}");
        assert!(in_own_main_phase(runner.state(), P0), "{card}");

        assert_offered(&runner, row, &start, false);
        let error = assert_refused(&mut runner, start.clone(), card);
        assert!(
            matches!(error, EngineError::ActionNotAllowed(_)),
            "{card}: {error:?}"
        );

        // CR 702.26a: it phases in during its controller's next untap step.
        advance_to_main(&mut runner, P1);
        advance_to_main(&mut runner, P0);
        assert!(!phased_out(&runner, source), "{card}");
        assert_offered(&runner, row, &start, true);
        runner.act(start).expect(card);
        assert_paid_by(&mut runner, (row.action)(source, Some(bears)), bears, card);
    }
}

#[test]
fn phased_out_creature_neither_enables_nor_pays() {
    for row in &TAP_ACTIVATIONS {
        let card = row.card;

        // The only creature that could pay phases out.
        let (mut runner, [source, bears, ripple]) = main_phase(
            [
                (card, Zone::Battlefield),
                ("Grizzly Bears", Zone::Battlefield),
                ("Reality Ripple", Zone::Hand),
            ],
            &[ManaType::Blue; 2],
        );
        let start = (row.action)(source, None);
        assert_offered(&runner, row, &start, true);
        assert!(creature_can_pay_crew(runner.state(), bears, P0), "{card}");

        runner.cast(ripple).target_object(bears).resolve();
        assert!(phased_out(&runner, bears), "{card}");
        assert_offered(&runner, row, &start, false);
        assert!(!creature_can_pay_crew(runner.state(), bears, P0), "{card}");
        assert_refused(&mut runner, start, card);

        // One of two creatures phases out, and the other can still pay.
        let (mut runner, [source, bears, seer, ripple]) = main_phase(
            [
                (card, Zone::Battlefield),
                ("Grizzly Bears", Zone::Battlefield),
                ("Fathom Seer", Zone::Battlefield),
                ("Reality Ripple", Zone::Hand),
            ],
            &[ManaType::Blue; 2],
        );
        let start = (row.action)(source, None);
        runner.cast(ripple).target_object(bears).resolve();
        assert!(phased_out(&runner, bears), "{card}");
        assert_offered(&runner, row, &start, true);

        runner.act(start).expect(card);
        let (creatures, contributions) = listed(&runner);
        assert_eq!(creatures, [seer], "{card}");
        if let Some(contributions) = contributions {
            assert_eq!(contributions, [1], "{card}");
        }
        assert_refused(&mut runner, (row.action)(source, Some(bears)), card);
        assert_paid_by(&mut runner, (row.action)(source, Some(seer)), seer, card);
    }
}

/// A prompt opened before Reality Ripple resolved is put back afterwards, so it still lists both
/// creatures.
#[test]
fn stale_prompt_refuses_a_phased_out_source_and_payer() {
    for row in &TAP_ACTIVATIONS {
        let card = row.card;
        let (mut runner, [source, bears, seer, ripple]) = main_phase(
            [
                (card, Zone::Battlefield),
                ("Grizzly Bears", Zone::Battlefield),
                ("Fathom Seer", Zone::Battlefield),
                ("Reality Ripple", Zone::Hand),
            ],
            &[ManaType::Blue; 2],
        );
        let before = runner.state().clone();
        runner.act((row.action)(source, None)).expect(card);
        assert_eq!(listed(&runner).0, [bears, seer], "{card}");
        let prompt = runner.state().waiting_for.clone();
        runner.act(GameAction::CancelCast).expect(card);

        let with_prompt = |state: &GameState| {
            let mut state = state.clone();
            state.waiting_for = prompt.clone();
            GameRunner::from_state(state)
        };
        let after_ripple_on = |target| {
            let mut runner = GameRunner::from_state(runner.state().clone());
            runner.cast(ripple).target_object(target).resolve();
            assert!(phased_out(&runner, target), "{card}");
            with_prompt(runner.state())
        };
        let pay_with = |creature| (row.action)(source, Some(creature));

        let mut unchanged = with_prompt(&before);
        assert_paid_by(&mut unchanged, pay_with(bears), bears, card);

        let label = format!("{card}: phased-out source");
        let mut no_source = after_ripple_on(source);
        let error = assert_refused(&mut no_source, pay_with(bears), &label);
        assert!(
            matches!(error, EngineError::ActionNotAllowed(_)),
            "{label}: {error:?}"
        );
        no_source.act(GameAction::CancelCast).expect(&label);
        assert!(in_own_main_phase(no_source.state(), P0), "{label}");

        let label = format!("{card}: phased-out payer");
        let mut no_payer = after_ripple_on(bears);
        assert_refused(&mut no_payer, pay_with(bears), &label);
        assert_paid_by(&mut no_payer, pay_with(seer), seer, &label);
    }
}

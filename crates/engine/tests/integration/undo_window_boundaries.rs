//! The local Undo's window (`engine::game::undo_window`): which applied
//! actions a player may step back one at a time, and which close the window.
//!
//! Each test drives real actions through the production action boundary and
//! reads `GameState::undo_window`, the counter every applied action that
//! crosses an irreversible boundary advances. A pre-action checkpoint is
//! restorable by Undo only while its window is still the game's, so a run of
//! actions that keeps the window open is a run Undo steps back through one
//! checkpoint at a time.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::undo_window::{crossed_boundary, UndoBoundary};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

/// Chromatic Sphere, verbatim Oracle text (Scryfall).
const CHROMATIC_SPHERE: &str =
    "{1}, {T}, Sacrifice this artifact: Add one mana of any color. Draw a card.";

/// Millikin, verbatim Oracle text (Scryfall).
const MILLIKIN: &str = "{T}, Mill a card: Add {C}.";

/// Lightning Strike, verbatim Oracle text (Scryfall).
const LIGHTNING_STRIKE: &str = "Lightning Strike deals 3 damage to any target.";

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Apply `action` and return the boundary it crossed, checking the counter
/// moved exactly when a boundary was crossed.
#[track_caller]
fn act(runner: &mut GameRunner, action: GameAction) -> Option<UndoBoundary> {
    let before: GameState = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();
    let label = format!("{action:?}");
    runner
        .act(action)
        .unwrap_or_else(|error| panic!("{label} must be accepted: {error}"));
    let after = runner.state();
    let crossed = crossed_boundary(&before, after, journal_start);
    assert_eq!(
        after.undo_window,
        before.undo_window + u64::from(crossed.is_some()),
        "{label}: the window closes exactly when a boundary is crossed ({crossed:?})"
    );
    assert_eq!(
        after.local_checkpoint_boundary().undo_window,
        after.undo_window,
        "the checkpoint boundary reports the game's window"
    );
    crossed
}

/// The engine-authored manual mana activation for `land` (CR 605.3a).
fn tap_for_mana(runner: &GameRunner, land: ObjectId) -> GameAction {
    let (_, _, grouped) = engine::ai_support::legal_actions_full(runner.state());
    grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find(|action| {
            matches!(
                action,
                GameAction::TapLandForMana { .. }
                    | GameAction::ActivateManaSource { .. }
                    | GameAction::ActivateAbility { .. }
            )
        })
        .cloned()
        .expect("the engine authors the land's mana activation")
}

fn assert_priority(runner: &GameRunner, player: engine::types::player::PlayerId) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: p } if p == player),
        "expected {player:?} to hold priority, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 605.3a + CR 605.3b: mana abilities activated while holding priority are
/// reversible steps, and so is reversing one (`UntapLandForMana`): the window
/// stays open across all of them, so Undo can step back through each tap.
#[test]
fn mana_taps_and_their_reversal_keep_the_window_open() {
    let mut scenario = main_phase();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    assert_priority(&runner, P0);
    let opened = runner.state().undo_window;

    let tap = tap_for_mana(&runner, forest);
    assert_eq!(act(&mut runner, tap), None, "tapping a land is reversible");
    let tap = tap_for_mana(&runner, mountain);
    assert_eq!(act(&mut runner, tap), None, "so is the next tap");
    assert_eq!(
        runner.state().lands_tapped_for_mana.get(&P0),
        Some(&vec![forest, mountain]),
        "reach guard: both taps were recorded"
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::UntapLandForMana {
                object_id: mountain
            }
        ),
        None,
        "reversing a tap is reversible too"
    );
    assert_eq!(runner.state().undo_window, opened);
    assert_priority(&runner, P0);
}

/// CR 117.3d: passing priority hands the decision on and closes the window.
#[test]
fn passing_priority_closes_the_window() {
    let mut scenario = main_phase();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let mut runner = scenario.build();
    let tap = tap_for_mana(&runner, forest);
    assert_eq!(act(&mut runner, tap), None);

    let crossed = act(&mut runner, GameAction::PassPriority);
    assert!(
        matches!(
            crossed,
            Some(UndoBoundary::PriorityPassed | UndoBoundary::TurnStructure)
        ),
        "a pass is irreversible: {crossed:?}"
    );
}

/// CR 601.2a + CR 601.2c + CR 733.1: the choices of a spell still being cast
/// are reversible — backing out of the cast keeps the window open — and
/// CR 601.2i: the cast completing commits the spell to the stack and closes it.
#[test]
fn casting_choices_are_reversible_until_the_spell_is_cast() {
    let mut scenario = main_phase();
    let bolt = scenario.add_bolt_to_hand(P0);
    scenario.add_vanilla(P1, 2, 2);
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&bolt].card_id;
    let cast = || GameAction::CastSpell {
        object_id: bolt,
        card_id,
        targets: Vec::new(),
        payment_mode: Default::default(),
    };

    assert_eq!(
        act(&mut runner, cast()),
        None,
        "announcing a spell from hand is reversible"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "reach guard: the cast stopped at its target choice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        act(&mut runner, GameAction::CancelCast),
        None,
        "backing out of the cast is reversible"
    );
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert_priority(&runner, P0);

    assert_eq!(act(&mut runner, cast()), None);
    let before = runner.state().clone();
    let journal_start = before.resolved_rules_journal.entries().len();
    runner
        .choose_first_legal_target()
        .expect("the target is accepted");
    assert_eq!(
        crossed_boundary(&before, runner.state(), journal_start),
        Some(UndoBoundary::StackCommitted),
        "the cast spell is committed to the stack"
    );
    assert_eq!(runner.state().undo_window, before.undo_window + 1);
    assert_priority(&runner, P0);
}

/// CR 400.2: playing a land moves a card out of a hidden zone.
#[test]
fn playing_a_land_closes_the_window() {
    let mut scenario = main_phase();
    let land = scenario.add_land_to_hand(P0, "Forest").id();
    let mut runner = scenario.build();
    let card_id = runner.state().objects[&land].card_id;

    assert_eq!(
        act(
            &mut runner,
            GameAction::PlayLand {
                object_id: land,
                card_id
            }
        ),
        Some(UndoBoundary::HiddenInformation)
    );
    assert_eq!(runner.state().objects[&land].zone, Zone::Battlefield);
}

/// CR 605.1a + CR 400.2: Chromatic Sphere's draw moves a card from a library, so
/// it is not a mana ability; its activation goes on the stack, which Undo cannot
/// step back across.
#[test]
fn activating_chromatic_sphere_closes_the_window() {
    let mut scenario = main_phase();
    scenario.with_library_top(P0, &["Forest"]);
    scenario.add_basic_land(P0, ManaColor::Green);
    let sphere = scenario
        .add_artifact_from_oracle(P0, "Chromatic Sphere", CHROMATIC_SPHERE)
        .id();
    let mut runner = scenario.build();
    let opened = runner.state().undo_window;

    act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: sphere,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    // A cost payment the activation stops at is confirmed like any other.
    for _ in 0..4 {
        if !matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            break;
        }
        act(&mut runner, GameAction::PassPriority);
    }
    assert!(
        runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == sphere),
        "CR 605.1a: the activation is on the stack: {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().undo_window > opened,
        "committing the activation to the stack closed the window"
    );
}

/// CR 605.1a + CR 400.2: Millikin's mill cost moves a card from a library; the
/// activation that pays it cannot be stepped back.
#[test]
fn activating_millikin_closes_the_window() {
    let mut scenario = main_phase();
    let milled = scenario.add_card_to_library_top(P0, "Forest");
    let millikin = scenario
        .add_artifact_from_oracle(P0, "Millikin", MILLIKIN)
        .as_artifact_creature()
        .id();
    let mut runner = scenario.build();

    let crossed = act(
        &mut runner,
        GameAction::ActivateAbility {
            source_id: millikin,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert_eq!(
        runner.state().objects[&milled].zone,
        Zone::Graveyard,
        "reach guard: the activation milled the card, {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(
            crossed,
            Some(UndoBoundary::HiddenInformation | UndoBoundary::StackCommitted)
        ),
        "milling a card is irreversible: {crossed:?}"
    );
}

/// CR 601.2c + CR 601.2g + CR 601.2h + CR 605.3a: every choice of a cast paid
/// by hand — its target, each land tapped for its cost, and reversing a tap —
/// is a step Undo can take back; CR 601.2i: confirming the payment completes
/// the cast, commits the spell to the stack and closes the window.
#[test]
fn a_manually_paid_cast_is_reversible_until_its_payment_completes() {
    let mut scenario = main_phase();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Strike", true, LIGHTNING_STRIKE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let target = scenario.add_vanilla(P1, 2, 2);
    let mountains = [
        scenario.add_basic_land(P0, ManaColor::Red),
        scenario.add_basic_land(P0, ManaColor::Red),
    ];
    let mut runner = scenario.build();
    let opened = runner.state().undo_window;
    let card_id = runner.state().objects[&strike].card_id;

    assert_eq!(
        act(
            &mut runner,
            GameAction::CastSpell {
                object_id: strike,
                card_id,
                targets: vec![],
                payment_mode: CastPaymentMode::Manual,
            }
        ),
        None
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            }
        ),
        None,
        "choosing the target is reversible"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        runner.state().waiting_for
    );

    let tap = tap_for_mana(&runner, mountains[0]);
    assert_eq!(
        act(&mut runner, tap),
        None,
        "a tap mid-payment is reversible"
    );
    assert_eq!(
        act(
            &mut runner,
            GameAction::UntapLandForMana {
                object_id: mountains[0]
            }
        ),
        None,
        "and so is reversing it"
    );
    let tap = tap_for_mana(&runner, mountains[0]);
    assert_eq!(act(&mut runner, tap), None);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: half the cost is paid, {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().undo_window,
        opened,
        "every step so far is reversible"
    );

    let tap = tap_for_mana(&runner, mountains[1]);
    assert_eq!(act(&mut runner, tap), None);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "reach guard: a manual payment waits for its confirmation, {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().undo_window,
        opened,
        "every step so far is reversible"
    );

    // CR 601.2h: confirming the payment pays the cost, and the spell becomes cast.
    assert_eq!(
        act(&mut runner, GameAction::PassPriority),
        Some(UndoBoundary::StackCommitted),
        "the payment that completes the cast commits the spell"
    );
    assert_eq!(runner.state().objects[&strike].zone, Zone::Stack);
    assert_priority(&runner, P0);
}

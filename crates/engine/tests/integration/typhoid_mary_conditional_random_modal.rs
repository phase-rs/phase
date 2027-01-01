//! Typhoid Mary, Fractured — a conditional override of how a modal trigger's
//! mode is selected.
//!
//! "Whenever Typhoid Mary attacks, choose one at random. If you discarded a
//! card this turn, you choose one instead."
//!
//! CR 700.2b + CR 603.3c: the controller of a modal triggered ability chooses
//! the mode as it is put on the stack, so the "discarded a card this turn"
//! condition is read at that moment and the outcome is latched. CR 603.4: the
//! "if" does not follow the trigger condition, so it is not an intervening-if —
//! the trigger always triggers and the condition only picks the selection.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, TargetSelectionMode};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;

/// Verbatim Oracle text (MTGJSON 5.3.0+20261124).
const TYPHOID_MARY: &str = "Whenever Typhoid Mary attacks, choose one at random. If you discarded a card this turn, you choose one instead.\n• Mary — Create a Treasure token.\n• Typhoid Mary — Draw a card.\n• Bloody Mary — Each opponent loses 2 life and you gain 2 life.";
/// Verbatim Oracle text of Merfolk Looter.
const MERFOLK_LOOTER: &str = "{T}: Draw a card, then discard a card.";
/// Verbatim Oracle text of Mind Rot.
const MIND_ROT: &str = "Target player discards two cards.";

/// Which of Typhoid Mary's three printed modes a stack entry carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum MaryMode {
    Treasure,
    Draw,
    Drain,
}

struct Board {
    runner: GameRunner,
    mary: ObjectId,
    looter: ObjectId,
}

fn board(seed: u64) -> Board {
    let mut scenario = GameScenario::new_n_player(2, seed);
    scenario.at_phase(Phase::PreCombatMain);
    let mary = scenario
        .add_creature_from_oracle(P0, "Typhoid Mary, Fractured", 3, 3, TYPHOID_MARY)
        .id();
    let looter = scenario
        .add_creature_from_oracle(P0, "Merfolk Looter", 1, 1, MERFOLK_LOOTER)
        .id();
    for i in 0..4 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    Board {
        runner: scenario.build(),
        mary,
        looter,
    }
}

fn activate_looter(runner: &mut GameRunner, looter: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: looter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Merfolk Looter activates");
}

fn discards(runner: &GameRunner, player: engine::types::player::PlayerId) -> u32 {
    runner
        .state()
        .cards_discarded_this_turn_by_player
        .get(&player)
        .copied()
        .unwrap_or(0)
}

/// Pass priority until the stack is empty with a `Priority` wait. Panics on any
/// other wait — in particular an `AbilityModeChoice` prompt.
fn settle(runner: &mut GameRunner) {
    for _ in 0..32 {
        if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
            let order = (0..triggers.len()).collect();
            runner
                .act(GameAction::OrderTriggers { order })
                .expect("order triggers");
            continue;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected Priority while settling, got {:?}",
            runner.state().waiting_for
        );
        if runner.state().stack.is_empty() {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("stack did not settle");
}

fn attack_with_mary(runner: &mut GameRunner, mary: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(mary, AttackTarget::Player(P1))])
        .expect("declare Typhoid Mary as an attacker");
}

/// The mode carried by Typhoid Mary's triggered ability on the stack, if any.
fn mary_trigger_mode(runner: &GameRunner, mary: ObjectId) -> Option<MaryMode> {
    runner.state().stack.iter().find_map(|entry| {
        if entry.source_id != mary {
            return None;
        }
        let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
            return None;
        };
        Some(match &ability.effect {
            Effect::Token { .. } => MaryMode::Treasure,
            Effect::Draw { .. } => MaryMode::Draw,
            Effect::LoseLife { .. } => MaryMode::Drain,
            other => panic!("Typhoid Mary's trigger carries an unprinted mode: {other:?}"),
        })
    })
}

fn treasures_controlled_by_p0(runner: &GameRunner) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|object| object.controller == P0 && object.name == "Treasure Token")
        .count()
}

/// The quantities Typhoid Mary's three modes move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModeResults {
    treasures: usize,
    hand: usize,
    library: usize,
    p0_life: i32,
    p1_life: i32,
}

fn mode_results(runner: &GameRunner) -> ModeResults {
    let state = runner.state();
    ModeResults {
        treasures: treasures_controlled_by_p0(runner),
        hand: state.players[0].hand.len(),
        library: state.players[0].library.len(),
        p0_life: state.players[0].life,
        p1_life: state.players[1].life,
    }
}

/// The state after exactly `mode` resolves from `before` (each line is one
/// bullet of the Oracle text).
fn after_only(mode: MaryMode, before: ModeResults) -> ModeResults {
    match mode {
        MaryMode::Treasure => ModeResults {
            treasures: before.treasures + 1,
            ..before
        },
        MaryMode::Draw => ModeResults {
            hand: before.hand + 1,
            library: before.library - 1,
            ..before
        },
        MaryMode::Drain => ModeResults {
            p0_life: before.p0_life + 2,
            p1_life: before.p1_life - 2,
            ..before
        },
    }
}

/// CR 700.2b + CR 603.3c: having discarded a card this turn, the controller
/// chooses the mode as the trigger is put on the stack.
#[test]
fn typhoid_mary_chooses_mode_when_controller_discarded_this_turn() {
    let Board {
        mut runner,
        mary,
        looter,
    } = board(0);
    activate_looter(&mut runner, looter);
    settle(&mut runner);
    assert_eq!(discards(&runner, P0), 1, "reach: P0 discarded a card");

    attack_with_mary(&mut runner, mary);
    match &runner.state().waiting_for {
        WaitingFor::AbilityModeChoice { player, modal, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(modal.selection, TargetSelectionMode::Chosen);
            assert_eq!(modal.max_choices, 1);
            assert_eq!(modal.mode_count, 3);
        }
        other => panic!("expected AbilityModeChoice, got {other:?}"),
    }

    let before = mode_results(&runner);

    // Choose the third mode (not the first), so a first-mode fallback is caught.
    runner
        .act(GameAction::SelectModes { indices: vec![2] })
        .expect("select Bloody Mary");
    assert_eq!(mary_trigger_mode(&runner, mary), Some(MaryMode::Drain));
    settle(&mut runner);

    assert!(runner.state().stack.is_empty());
    assert_eq!(
        mode_results(&runner),
        after_only(MaryMode::Drain, before),
        "only Bloody Mary resolves"
    );
}

/// With no discard this turn the game draws the mode at random: no prompt, and
/// exactly the announced mode resolves.
#[test]
fn typhoid_mary_draws_a_random_mode_without_a_discard() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..=31u64 {
        let Board {
            mut runner, mary, ..
        } = board(seed);
        attack_with_mary(&mut runner, mary);
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "seed {seed}: expected Priority, got {:?}",
            runner.state().waiting_for
        );
        let mode = mary_trigger_mode(&runner, mary)
            .unwrap_or_else(|| panic!("seed {seed}: Typhoid Mary's trigger is on the stack"));
        seen.insert(mode);
        let before = mode_results(&runner);
        settle(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            mode_results(&runner),
            after_only(mode, before),
            "seed {seed}: only {mode:?} resolves"
        );
    }
    assert_eq!(
        seen,
        std::collections::BTreeSet::from([MaryMode::Treasure, MaryMode::Draw, MaryMode::Drain]),
        "the random draw must cover all three modes across seeds"
    );
}

/// CR 603.3c: the condition is read as the trigger is put on the stack. A
/// discard made in response does not reopen the mode choice, and the announced
/// mode alone resolves.
#[test]
fn typhoid_mary_discarding_after_the_trigger_is_placed_does_not_reopen_the_mode() {
    let mut placed_modes = std::collections::BTreeSet::new();
    for seed in [0u64, 1, 2] {
        let Board {
            mut runner,
            mary,
            looter,
        } = board(seed);
        attack_with_mary(&mut runner, mary);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let placed =
            mary_trigger_mode(&runner, mary).expect("reach: Typhoid Mary's trigger placed");
        placed_modes.insert(placed);

        activate_looter(&mut runner, looter);
        // Resolve only the Looter ability, leaving Mary's trigger on the stack.
        while runner.state().stack.len() > 1 {
            assert!(
                matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
                "seed {seed}: got {:?}",
                runner.state().waiting_for
            );
            runner.pass_holding_team().expect("pass priority");
        }
        assert_eq!(
            discards(&runner, P0),
            1,
            "seed {seed}: reach: P0 discarded in response"
        );
        assert_eq!(
            mary_trigger_mode(&runner, mary),
            Some(placed),
            "seed {seed}: the mode placed before the discard stands"
        );

        // Measured after the Looter resolved, so only Mary's trigger moves it.
        let before = mode_results(&runner);
        // `settle` panics on any AbilityModeChoice prompt.
        settle(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert_eq!(
            mode_results(&runner),
            after_only(placed, before),
            "seed {seed}: only {placed:?} resolves"
        );
    }
    assert_eq!(
        placed_modes,
        std::collections::BTreeSet::from([MaryMode::Treasure, MaryMode::Draw, MaryMode::Drain]),
        "the seeds must place three distinct modes"
    );
}

/// "You" is the trigger's controller: an opponent's discard does not count.
#[test]
fn typhoid_mary_ignores_an_opponents_discard() {
    let mut scenario = GameScenario::new_n_player(2, 3);
    scenario.at_phase(Phase::PreCombatMain);
    let mary = scenario
        .add_creature_from_oracle(P0, "Typhoid Mary, Fractured", 3, 3, TYPHOID_MARY)
        .id();
    let rot = scenario
        .add_spell_to_hand_from_oracle(P0, "Mind Rot", false, MIND_ROT)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    // A random "Draw a card" mode must not deck P0 (CR 704.5b).
    for i in 0..4 {
        scenario.add_card_to_library_top(P0, &format!("Library Card {i}"));
    }
    scenario.add_card_to_hand(P1, "Opponent Card A");
    scenario.add_card_to_hand(P1, "Opponent Card B");
    let mut runner = scenario.build();

    let _ = runner.cast(rot).target_player(P1).resolve();
    settle(&mut runner);
    assert_eq!(discards(&runner, P1), 2, "reach: P1 discarded two cards");
    assert_eq!(discards(&runner, P0), 0);

    attack_with_mary(&mut runner, mary);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected Priority, got {:?}",
        runner.state().waiting_for
    );
    let mode =
        mary_trigger_mode(&runner, mary).expect("reach: Typhoid Mary's trigger is on the stack");
    let before = mode_results(&runner);
    settle(&mut runner);
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        mode_results(&runner),
        after_only(mode, before),
        "only {mode:?} resolves"
    );
}

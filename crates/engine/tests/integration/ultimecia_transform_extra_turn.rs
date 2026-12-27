//! phase-rs/phase#6772 — Ultimecia, Time Sorceress // Ultimecia, Omnipotent.
//!
//! Her end-step payment stops to ask which eight cards to exile, and she
//! transforms only after that answer. CR 701.27e + CR 603.2 + CR 603.3: the
//! back face's "transforms into" ability must still trigger from the resumed
//! resolution and give its controller the extra turn (CR 500.7).

use engine::game::printed_cards::snapshot_object_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::events::GameEvent;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const FRONT_NAME: &str = "Ultimecia, Time Sorceress";
const BACK_NAME: &str = "Ultimecia, Omnipotent";

const FRONT_ORACLE: &str = "Whenever Ultimecia enters or attacks, surveil 2. (Look at the top two cards of your library, then put any number of them into your graveyard and the rest on top of your library in any order.)\nAt the beginning of your end step, you may pay {4}{U}{U}{B}{B} and exile eight cards from your graveyard. If you do, transform Ultimecia.";

const BACK_ORACLE: &str = "Menace (This creature can't be blocked except by two or more creatures.)\nTime Compression \u{2014} When this creature transforms into Ultimecia, Omnipotent, take an extra turn after this one.";

const GRAVEYARD: [&str; 9] = [
    "Card A", "Card B", "Card C", "Card D", "Card E", "Card F", "Card G", "Card H", "Card I",
];

struct Board {
    runner: GameRunner,
    ultimecia: ObjectId,
    lands: Vec<ObjectId>,
}

/// P0's end step with Ultimecia's trigger resolved up to its "you may".
fn offered_at_end_step() -> Board {
    let mut back_scenario = GameScenario::new();
    let back_id = {
        let mut builder = back_scenario.add_creature(P0, BACK_NAME, 7, 7);
        builder.as_legendary();
        builder.with_subtypes(vec!["Nightmare", "Warlock"]);
        builder.from_oracle_text_with_keywords(&["Menace"], BACK_ORACLE);
        builder.id()
    };
    let mut back_face = snapshot_object_face(&back_scenario.build().state().objects[&back_id]);
    back_face.layout_kind = Some(LayoutKind::Transform);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    let ultimecia = {
        let mut builder = scenario.add_creature(P0, FRONT_NAME, 4, 5);
        builder.as_legendary();
        builder.with_subtypes(vec!["Human", "Warlock"]);
        builder.from_oracle_text(FRONT_ORACLE);
        builder.id()
    };
    let mut lands = Vec::new();
    for color in [ManaColor::Blue, ManaColor::Black] {
        for _ in 0..4 {
            lands.push(scenario.add_basic_land(P0, color));
        }
    }
    scenario.with_graveyard(P0, &GRAVEYARD);
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_card_to_library_top(player, "Island");
        }
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&ultimecia)
        .expect("Ultimecia is on the battlefield")
        .back_face = Some(back_face);

    runner.advance_to_phase(Phase::End);
    assert_eq!(runner.state().phase, Phase::End);
    assert_eq!(triggers_on_stack(&runner, ultimecia), 1);
    assert_eq!(runner.state().stack.len(), 1);
    runner.advance_until_stack_empty();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player, .. } if player == P0
        ),
        "the payment is offered, got {:?}",
        runner.state().waiting_for
    );

    Board {
        runner,
        ultimecia,
        lands,
    }
}

fn triggers_on_stack(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| {
            entry.source_id == source
                && matches!(entry.kind, StackEntryKind::TriggeredAbility { .. })
        })
        .count()
}

fn tapped_lands(runner: &GameRunner, lands: &[ObjectId]) -> usize {
    lands
        .iter()
        .filter(|id| runner.state().objects[*id].tapped)
        .count()
}

fn graveyard_size(runner: &GameRunner) -> usize {
    runner.state().players[0].graveyard.len()
}

/// Passes through the rest of this turn until the next one starts.
fn pass_to_next_turn(runner: &mut GameRunner) {
    for _ in 0..64 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            waiting => panic!("unexpected prompt while advancing the turn: {waiting:?}"),
        };
        let result = runner.act(action).expect("advance the turn");
        if result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::TurnStarted { .. }))
        {
            return;
        }
    }
    panic!("the next turn never started");
}

/// CR 118.12 + CR 701.27e + CR 500.7: accepting pays the mana, exiles the eight
/// chosen cards and transforms her; the "transforms into" trigger resolves and
/// P0 takes the next turn, then P1.
#[test]
fn paying_after_the_eight_card_choice_gives_an_extra_turn() {
    let Board {
        mut runner,
        ultimecia,
        lands,
    } = offered_at_end_step();
    let turn = runner.state().turn_number;

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional payment");
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("pay from untapped lands");
    }
    let chosen = match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice {
            player,
            cards,
            count,
            zone,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*zone, Zone::Graveyard);
            assert_eq!(*count, 8);
            assert_eq!(cards.len(), GRAVEYARD.len());
            cards.iter().take(8).copied().collect::<Vec<_>>()
        }
        other => panic!("expected the eight-card choice, got {other:?}"),
    };
    assert!(!runner.state().objects[&ultimecia].transformed);

    runner
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .expect("exile the chosen cards");

    assert!(chosen
        .iter()
        .all(|id| runner.state().objects[id].zone == Zone::Exile));
    assert_eq!(graveyard_size(&runner), 1);
    assert_eq!(tapped_lands(&runner, &lands), 8);
    assert!(runner.state().objects[&ultimecia].transformed);
    assert_eq!(runner.state().objects[&ultimecia].name, BACK_NAME);
    assert_eq!(
        triggers_on_stack(&runner, ultimecia),
        1,
        "the back face's trigger must be on the stack"
    );

    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().extra_turns.len(), 1);
    assert_eq!(runner.state().extra_turns[0].player, P0);
    assert_eq!(runner.state().extra_turns[0].anchor, P0);

    pass_to_next_turn(&mut runner);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().extra_turns.is_empty());

    pass_to_next_turn(&mut runner);
    assert_eq!(runner.state().turn_number, turn + 2);
    assert_eq!(runner.state().active_player, P1);
}

/// CR 118.12: declining pays and exiles nothing, so she does not transform and
/// the opponent takes the next turn.
#[test]
fn declining_the_payment_changes_nothing() {
    let Board {
        mut runner,
        ultimecia,
        lands,
    } = offered_at_end_step();
    let turn = runner.state().turn_number;

    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the optional payment");

    // Reach guard: the trigger finished resolving.
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(graveyard_size(&runner), GRAVEYARD.len());
    assert!(runner.state().exile.is_empty());
    assert_eq!(tapped_lands(&runner, &lands), 0);
    assert!(!runner.state().objects[&ultimecia].transformed);
    assert_eq!(runner.state().objects[&ultimecia].name, FRONT_NAME);
    assert!(runner.state().extra_turns.is_empty());

    pass_to_next_turn(&mut runner);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, P1);
}

use crate::support::shared_card_db;
use engine::ai_support::legal_actions;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

fn tap_forest(runner: &mut GameRunner, forest: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: forest,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap Forest for mana");
}

fn foretell(runner: &mut GameRunner, player: PlayerId, card: ObjectId) {
    let action = legal_actions(runner.state())
        .into_iter()
        .find(
            |action| matches!(action, GameAction::Foretell { object_id, .. } if *object_id == card),
        )
        .expect("the card should have a legal foretell special action");
    let result = runner.act(action).expect("foretell the card");
    let events: Vec<_> = result
        .events
        .into_iter()
        .filter(|event| matches!(event, GameEvent::Foretold { .. }))
        .collect();
    assert_eq!(
        events,
        [GameEvent::Foretold {
            player_id: player,
            object_id: card,
        }]
    );
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
}

fn advance_to_next_main(runner: &mut GameRunner, player: PlayerId) {
    let turn = runner.state().turn_number;
    runner.advance_to_end_step();
    // The engine prompts for attackers only when the active player has a
    // creature that can attack.
    if let WaitingFor::DeclareAttackers { .. } = runner.state().waiting_for {
        runner.declare_attackers(&[]).expect("declare no attackers");
        runner.advance_to_end_step();
    }
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().turn_number, turn + 1);
    assert_eq!(runner.state().active_player, player);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
}

fn assert_no_devourer_trigger(runner: &GameRunner, devourer: ObjectId, player: PlayerId) {
    let state = runner.state();
    assert!(!state.stack.iter().any(|entry| {
        matches!(&entry.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == devourer)
    }));
    assert!(state.pending_trigger.is_none());
    assert!(state.pending_trigger_order.is_none());
    assert!(state.deferred_triggers.is_empty());
    assert_eq!(state.waiting_for, WaitingFor::Priority { player });
}

/// Dream Devourer's printed Oracle text (MTGJSON), parsed in the positive case
/// so a parser regression fails it independently of the committed fixture.
const DREAM_DEVOURER: &str = "Each nonland card in your hand without foretell has foretell. \
    Its foretell cost is equal to its mana cost reduced by {2}. (During your turn, you may pay \
    {2} and exile it from your hand face down. Cast it on a later turn for its foretell cost.)\n\
    Whenever you foretell a card, this creature gets +2/+0 until end of turn.";

#[test]
fn devourer_pumps_when_its_controller_foretells_and_ignores_the_later_cast() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let devourer = scenario
        .add_creature_from_oracle(P0, "Dream Devourer", 0, 3, DREAM_DEVOURER)
        .id();
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    let second_forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let mut runner = scenario.build();

    tap_forest(&mut runner, forest);
    tap_forest(&mut runner, second_forest);
    foretell(&mut runner, P0, bears);
    let stack = &runner.state().stack;
    assert_eq!(
        stack.len(),
        1,
        "expected exactly one trigger, got {stack:?}"
    );
    let entry = &stack[0];
    assert_eq!(entry.controller, P0);
    assert!(matches!(
        &entry.kind,
        StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == devourer
    ));

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert_no_devourer_trigger(&runner, devourer, P0);
    let object = &runner.state().objects[&devourer];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(2), Some(3))
    );

    advance_to_next_main(&mut runner, P1);
    let object = &runner.state().objects[&devourer];
    assert_eq!(
        (
            object.power(Reader::Outside),
            object.toughness(Reader::Outside)
        ),
        (Some(0), Some(3))
    );

    advance_to_next_main(&mut runner, P0);
    tap_forest(&mut runner, forest);
    let card_id = runner.state().objects[&bears].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bears,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast foretold Grizzly Bears for its reduced cost");
    assert!(runner
        .state()
        .stack
        .iter()
        .any(|entry| { entry.id == bears && matches!(entry.kind, StackEntryKind::Spell { .. }) }));
    let spell = &runner.state().objects[&bears];
    assert_eq!(spell.zone, Zone::Stack);
    assert_eq!(spell.cast_from_zone, Some(Zone::Exile));
    assert_no_devourer_trigger(&runner, devourer, P0);
}

#[test]
fn devourer_ignores_an_opponents_printed_foretell() {
    let db = shared_card_db().expect("integration card database");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let devourer = scenario.add_real_card(P0, "Dream Devourer", Zone::Battlefield, db);
    let farmer = scenario.add_real_card(P1, "Stoic Farmer", Zone::Hand, db);
    let forest = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let second_forest = scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let mut runner = scenario.build();

    advance_to_next_main(&mut runner, P1);
    tap_forest(&mut runner, forest);
    tap_forest(&mut runner, second_forest);
    foretell(&mut runner, P1, farmer);
    assert!(runner.state().stack.is_empty());
    assert_no_devourer_trigger(&runner, devourer, P1);
}

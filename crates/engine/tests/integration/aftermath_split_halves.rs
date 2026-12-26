//! CR 702.127a: split cards whose second half has aftermath. That half may be cast only from
//! a graveyard its caster may cast from, and it is exiled however it leaves the stack,
//! whichever effect allowed the cast.
//!
//! Every card is the printed one, from the integration fixture, except the Islands that fill
//! the libraries: those are placeholders with only a name.
//!
//! Casting the aftermath half by its own permission, from its caster's graveyard, selects
//! `CastingVariant::Aftermath`, which exiles by itself. To show that the exile doesn't depend
//! on that variant, these tests cast the half another way: through Memory Plunder when it
//! resolves, is countered, loses its target or returns to hand, and by escape when it
//! resolves. The two library tests cast it by its own permission and through Memory Plunder.

use engine::ai_support::{candidate_actions, legal_actions};
use engine::database::card_db::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::rehydrate_game_from_card_db;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{CastPaymentMode, CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use engine::types::TargetRef;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("integration card fixture")
}

/// P0's precombat main phase, with libraries deep enough that Memory's seven draws don't
/// end the game.
fn board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island"; 20]);
    }
    scenario
}

fn mana(scenario: &mut GameScenario, player: PlayerId, units: &[(ManaType, usize)]) {
    let pool = units
        .iter()
        .flat_map(|&(mana, count)| {
            std::iter::repeat_with(move || ManaUnit::new(mana, ObjectId(0), false, vec![]))
                .take(count)
        })
        .collect();
    scenario.with_mana_pool(player, pool);
}

fn start(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    rehydrate_game_from_card_db(runner.state_mut(), db());
    runner
}

fn cast_action(runner: &GameRunner, card: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: card,
        card_id: runner.state().objects[&card].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The halves the face prompt for `card` lists, as `back_face` flags.
fn offered_halves(runner: &GameRunner, card: ObjectId) -> Vec<bool> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { player: P0, object_id, .. } if object_id == card
        ),
        "expected the face prompt, got {:?}",
        runner.state().waiting_for
    );
    legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseModalFace { back_face } => Some(back_face),
            _ => None,
        })
        .collect()
}

fn zone(runner: &GameRunner, card: ObjectId) -> Zone {
    runner.state().objects[&card].zone
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        runner.state().waiting_for
    );
}

/// `split` in P1's graveyard and Memory Plunder in P0's hand, paid for.
fn plunder_board(split: &str) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = board();
    let split = scenario.add_real_card(P1, split, Zone::Graveyard, db());
    let plunder = scenario.add_real_card(P0, "Memory Plunder", Zone::Hand, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Blue, 2), (ManaType::Black, 2)],
    );
    (scenario, split, plunder)
}

/// Resolve Memory Plunder on `card` and choose a half. The half is cast without paying its
/// mana cost, so P0 holds priority with only that spell on the stack.
fn cast_half_through_plunder(
    runner: &mut GameRunner,
    plunder: ObjectId,
    card: ObjectId,
    back_face: bool,
    target: Option<ObjectId>,
) {
    runner.cast(plunder).target_object(card).commit();
    runner.resolve_top();
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Memory Plunder's cast");
    assert_eq!(
        offered_halves(runner, card),
        [false, true],
        "CR 702.127a: another effect's permission covers either half"
    );
    runner
        .act(GameAction::ChooseModalFace { back_face })
        .expect("choose the half");
    // The engine picks a lone legal target itself, so the prompt isn't always there.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: target.map(TargetRef::Object),
            })
            .expect("choose the half's target");
    }
    let state = runner.state();
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.stack[0].id, card);
    let targets = &state.stack[0].ability().expect("a spell").targets;
    assert_eq!(targets.first().cloned(), target.map(TargetRef::Object));
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 702.127a: Memory is offered from its owner's graveyard, and from no other player's.
#[test]
fn aftermath_half_is_cast_from_its_owners_graveyard_and_exiled() {
    let mut scenario = board();
    let own = scenario.add_real_card(P0, "Commit", Zone::Graveyard, db());
    let opposing = scenario.add_real_card(P1, "Commit", Zone::Graveyard, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Blue, 2), (ManaType::Colorless, 4)],
    );
    let mut runner = start(scenario);

    let actions = legal_actions(runner.state());
    assert!(actions.contains(&cast_action(&runner, own)));
    assert!(!actions.contains(&cast_action(&runner, opposing)));

    let hand = runner.state().players[0].hand.len();
    let commit = runner.cast(own).modal_back_face(true).commit();
    assert_eq!(commit.state().objects[&own].name, "Memory");
    commit.resolve();

    assert_eq!(hand, 0);
    assert_eq!(runner.state().players[0].hand.len(), 7, "Memory resolved");
    assert_eq!(zone(&runner, own), Zone::Exile);
    assert_settled(&runner);
}

/// CR 709.3a: in a graveyard the prompt lists only the halves castable now.
#[test]
fn graveyard_prompt_lists_only_the_aftermath_half() {
    let mut scenario = board();
    let card = scenario.add_real_card(P0, "Commit", Zone::Graveyard, db());
    // A legal target for Commit, so only its zone keeps it off the list.
    scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Blue, 2), (ManaType::Colorless, 4)],
    );
    let mut runner = start(scenario);

    let announce = cast_action(&runner, card);
    runner.act(announce).expect("announce from the graveyard");
    assert_eq!(offered_halves(&runner, card), [true]);

    // `legal_actions` also drops an action the engine would refuse; the list it starts from
    // must leave Commit out too.
    let listed: Vec<_> = candidate_actions(runner.state())
        .into_iter()
        .map(|candidate| candidate.action)
        .filter(|action| matches!(action, GameAction::ChooseModalFace { .. }))
        .collect();
    assert_eq!(listed, [GameAction::ChooseModalFace { back_face: true }]);

    assert!(matches!(
        runner.act(GameAction::ChooseModalFace { back_face: false }),
        Err(EngineError::InvalidAction(_))
    ));
    assert_eq!(offered_halves(&runner, card), [true], "the prompt survives");
    assert_eq!(zone(&runner, card), Zone::Graveyard);

    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("cast Memory");
    let spell = runner.state().stack.back().expect("Memory on the stack");
    assert_eq!(runner.state().objects[&spell.id].name, "Memory");
}

/// CR 702.127a: exile reads where the spell was cast from, whatever allowed the cast. A half
/// without aftermath goes to its owner's graveyard (CR 608.2n).
#[test]
fn memory_plunder_exiles_the_aftermath_half_only() {
    let (scenario, card, plunder) = plunder_board("Commit");
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, true, None);
    assert_eq!(runner.state().objects[&card].name, "Memory");
    runner.resolve_top();
    assert_eq!(runner.state().players[0].hand.len(), 7, "Memory resolved");
    assert_eq!(zone(&runner, card), Zone::Exile);
    assert_settled(&runner);

    let (mut scenario, card, plunder) = plunder_board("Commit");
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, false, Some(bears));
    assert_eq!(runner.state().objects[&card].name, "Commit");
    runner.resolve_top();
    assert_eq!(runner.state().library_of(P1)[1], bears, "Commit resolved");
    assert_eq!(zone(&runner, card), Zone::Graveyard);
    assert!(runner.state().players[1].graveyard.contains(&card));
    assert_settled(&runner);
}

/// CR 702.127a + CR 702.138a: escape allows the cast and has no exile rule of its own, so
/// the aftermath half's rule is the one that applies.
#[test]
fn escaped_aftermath_half_is_exiled_and_escaped_front_half_is_not() {
    for (back_face, blue, colorless, end) in
        [(true, 2, 4, Zone::Exile), (false, 1, 3, Zone::Graveyard)]
    {
        let mut scenario = board();
        scenario.add_real_card(P0, "Underworld Breach", Zone::Battlefield, db());
        let card = scenario.add_real_card(P0, "Commit", Zone::Graveyard, db());
        let fodder: Vec<ObjectId> = (0..3)
            .map(|_| scenario.add_real_card(P0, "Grizzly Bears", Zone::Graveyard, db()))
            .collect();
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
        mana(
            &mut scenario,
            P0,
            &[(ManaType::Blue, blue), (ManaType::Colorless, colorless)],
        );
        let mut runner = start(scenario);

        let commit = runner
            .cast(card)
            .modal_back_face(back_face)
            .casting_variant(CastingVariant::Escape)
            .pay_cost_with(&fodder)
            .target_object(bears)
            .commit();
        for paid in &fodder {
            assert_eq!(commit.state().objects[paid].zone, Zone::Exile, "escaped");
        }
        commit.resolve();

        if back_face {
            assert_eq!(runner.state().players[0].hand.len(), 7, "Memory resolved");
        } else {
            assert_eq!(runner.state().library_of(P1)[1], bears, "Commit resolved");
        }
        assert_eq!(zone(&runner, card), end, "back_face: {back_face}");
        assert_settled(&runner);
    }
}

/// CR 709.4: the loaded card carries both halves, and only the second has aftermath.
#[test]
fn loaded_aftermath_card_has_a_split_back_half() {
    let mut scenario = board();
    let card = scenario.add_real_card(P0, "Commit", Zone::Hand, db());
    let runner = start(scenario);

    let object = &runner.state().objects[&card];
    assert_eq!(object.name, "Commit");
    assert!(!object.keywords.contains(&Keyword::Aftermath));
    let back = object.back_face.as_ref().expect("Memory is loaded");
    assert_eq!(back.name, "Memory");
    assert_eq!(back.layout_kind, Some(LayoutKind::Split));
    assert!(back.keywords.contains(&Keyword::Aftermath));
}

/// CR 709.4b + CR 709.3b: the card has both halves' mana value and colors in the graveyard,
/// and only the cast half's on the stack.
#[test]
fn split_characteristics_combine_off_the_stack() {
    let (scenario, card, plunder) = plunder_board("Destined");
    let mut scenario = scenario;
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let mut runner = start(scenario);
    let object = &runner.state().objects[&card];
    assert_eq!(object.effective_mana_value(), 6);
    assert_eq!(
        object.effective_colors(),
        [ManaColor::Black, ManaColor::Green]
    );

    cast_half_through_plunder(&mut runner, plunder, card, true, Some(bears));
    let lead = &runner.state().objects[&card];
    assert_eq!(lead.name, "Lead");
    assert_eq!(lead.effective_mana_value(), 4);
    assert_eq!(lead.effective_colors(), [ManaColor::Green]);
}

/// CR 702.127a: the aftermath half can't be cast from hand, so there is no half to choose.
#[test]
fn front_half_is_cast_from_hand_without_a_prompt() {
    let mut scenario = board();
    let card = scenario.add_real_card(P0, "Commit", Zone::Hand, db());
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Blue, 2), (ManaType::Colorless, 4)],
    );
    let mut runner = start(scenario);

    // The driver panics on a face prompt the test didn't declare an answer for.
    let commit = runner.cast(card).target_object(bears).commit();
    assert_eq!(commit.state().stack.len(), 1);
    assert_eq!(commit.state().objects[&card].name, "Commit");
    commit.resolve();
    assert_eq!(runner.state().library_of(P1)[1], bears);
    assert_eq!(zone(&runner, card), Zone::Graveyard);
}

/// P0 passes, then P1 casts `response` on `spell` and it resolves.
fn respond(runner: &mut GameRunner, response: ObjectId, spell: ObjectId) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    runner.cast(response).target_object(spell).commit();
    runner.resolve_top();
}

/// P0's Lightning Bolt from hand, aimed at P1: the spell with no exile rule that each
/// response is also tried on.
fn cast_bolt(runner: &mut GameRunner, bolt: ObjectId) {
    runner.cast(bolt).target_player(P1).commit();
}

/// `response` in P1's hand and paid for, and a Lightning Bolt in P0's hand and paid for.
fn response_board(
    mut scenario: GameScenario,
    response: &str,
    units: &[(ManaType, usize)],
) -> (GameScenario, ObjectId, ObjectId) {
    let response = scenario.add_real_card(P1, response, Zone::Hand, db());
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db());
    mana(&mut scenario, P0, &[(ManaType::Red, 1)]);
    mana(&mut scenario, P1, units);
    (scenario, response, bolt)
}

/// CR 702.127a + CR 701.6a: a countered aftermath spell is exiled, also when the counter
/// names another destination.
#[test]
fn countered_aftermath_half_is_exiled() {
    for (counter, units) in [
        ("Counterspell", [(ManaType::Blue, 2)].as_slice()),
        (
            "Memory Lapse",
            &[(ManaType::Blue, 1), (ManaType::Colorless, 1)],
        ),
    ] {
        let (scenario, card, plunder) = plunder_board("Commit");
        let (scenario, response, _) = response_board(scenario, counter, units);
        let mut runner = start(scenario);
        cast_half_through_plunder(&mut runner, plunder, card, true, None);
        respond(&mut runner, response, card);
        assert_eq!(zone(&runner, card), Zone::Exile, "{counter}");
        assert!(
            runner.state().players[0].hand.len() < 7,
            "Memory never resolved"
        );
        assert_settled(&runner);
    }

    let (scenario, response, bolt) = response_board(
        board(),
        "Memory Lapse",
        &[(ManaType::Blue, 1), (ManaType::Colorless, 1)],
    );
    let mut runner = start(scenario);
    cast_bolt(&mut runner, bolt);
    respond(&mut runner, response, bolt);
    assert_eq!(runner.state().library_of(P0)[0], bolt);
}

/// CR 702.127a + CR 608.2b: an aftermath spell whose only target is gone leaves the stack
/// without resolving, and is exiled.
#[test]
fn aftermath_half_with_no_legal_target_is_exiled() {
    let (mut scenario, card, plunder) = plunder_board("Destined");
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let bolt = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db());
    mana(&mut scenario, P1, &[(ManaType::Red, 1)]);
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, true, Some(bears));
    respond(&mut runner, bolt, bears);
    assert_eq!(zone(&runner, bears), Zone::Graveyard, "the target is gone");

    let mut events = Vec::new();
    while !runner.state().stack.is_empty() {
        events.extend(runner.pass_holding_team().expect("both players pass"));
    }
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::StackResolved {
            object_id,
            outcome: StackResolutionOutcome::AllTargetsIllegal,
        } if *object_id == card
    )));
    assert_eq!(zone(&runner, card), Zone::Exile);
    assert_settled(&runner);
}

/// CR 702.127a: an aftermath spell returned to hand from the stack is exiled instead.
#[test]
fn aftermath_half_returned_to_hand_is_exiled() {
    let units = [(ManaType::Blue, 1), (ManaType::Colorless, 1)];
    let (scenario, card, plunder) = plunder_board("Commit");
    let (scenario, response, _) = response_board(scenario, "Unsubstantiate", &units);
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, true, None);
    respond(&mut runner, response, card);
    assert_eq!(zone(&runner, card), Zone::Exile);
    assert_settled(&runner);

    let (scenario, response, bolt) = response_board(board(), "Unsubstantiate", &units);
    let mut runner = start(scenario);
    cast_bolt(&mut runner, bolt);
    respond(&mut runner, response, bolt);
    assert_eq!(zone(&runner, bolt), Zone::Hand);
}

/// CR 702.127a: Commit on an aftermath spell exiles it instead of putting it into a library.
#[test]
fn aftermath_half_put_into_a_library_position_is_exiled() {
    let units = [(ManaType::Blue, 1), (ManaType::Colorless, 3)];
    let mut scenario = board();
    let card = scenario.add_real_card(P0, "Commit", Zone::Graveyard, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Blue, 2), (ManaType::Colorless, 4)],
    );
    let (scenario, response, _) = response_board(scenario, "Commit", &units);
    let mut runner = start(scenario);
    runner.cast(card).modal_back_face(true).commit();
    respond(&mut runner, response, card);
    assert_eq!(zone(&runner, card), Zone::Exile);
    assert_eq!(runner.state().library_of(P0).len(), 20);
    assert_settled(&runner);

    let (scenario, card, plunder) = plunder_board("Commit");
    let (scenario, response, _) = response_board(scenario, "Commit", &units);
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, true, None);
    respond(&mut runner, response, card);
    assert_eq!(zone(&runner, card), Zone::Exile, "cast by Memory Plunder");
    assert_eq!(runner.state().library_of(P1).len(), 20);
    assert_settled(&runner);

    let (scenario, response, bolt) = response_board(board(), "Commit", &units);
    let mut runner = start(scenario);
    cast_bolt(&mut runner, bolt);
    respond(&mut runner, response, bolt);
    assert_eq!(runner.state().library_of(P0)[1], bolt);
}

/// CR 702.127a: The owner of the spell Aether Gust targets still chooses top or bottom, and
/// the aftermath spell is exiled instead.
#[test]
fn aftermath_half_put_on_top_or_bottom_is_exiled() {
    let units = [(ManaType::Blue, 1), (ManaType::Colorless, 1)];
    let choose_top = |runner: &mut GameRunner, owner: PlayerId, spell: ObjectId| {
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::TopOrBottomChoice { player, object_id, .. }
                    if player == owner && object_id == spell
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseTopOrBottom { top: true })
            .expect("the owner chooses top");
    };

    let mut scenario = board();
    let card = scenario.add_real_card(P0, "Destined", Zone::Graveyard, db());
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    mana(
        &mut scenario,
        P0,
        &[(ManaType::Green, 1), (ManaType::Colorless, 3)],
    );
    let (scenario, response, _) = response_board(scenario, "Aether Gust", &units);
    let mut runner = start(scenario);
    runner
        .cast(card)
        .modal_back_face(true)
        .target_object(bears)
        .commit();
    respond(&mut runner, response, card);
    choose_top(&mut runner, P0, card);
    assert_eq!(zone(&runner, card), Zone::Exile);
    assert_eq!(runner.state().library_of(P0).len(), 20);
    assert_settled(&runner);

    let (mut scenario, card, plunder) = plunder_board("Destined");
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db());
    let (scenario, response, _) = response_board(scenario, "Aether Gust", &units);
    let mut runner = start(scenario);
    cast_half_through_plunder(&mut runner, plunder, card, true, Some(bears));
    respond(&mut runner, response, card);
    choose_top(&mut runner, P1, card);
    assert_eq!(zone(&runner, card), Zone::Exile, "cast by Memory Plunder");
    assert_eq!(runner.state().library_of(P1).len(), 20);
    assert_settled(&runner);

    let (scenario, response, bolt) = response_board(board(), "Aether Gust", &units);
    let mut runner = start(scenario);
    cast_bolt(&mut runner, bolt);
    respond(&mut runner, response, bolt);
    choose_top(&mut runner, P0, bolt);
    assert_eq!(runner.state().library_of(P0)[0], bolt);
}

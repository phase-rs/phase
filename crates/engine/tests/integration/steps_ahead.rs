//! CR 500.1 + CR 500.7 + CR 614.10a: [`steps_ahead`] names the steps that then come.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::turns::{steps_ahead, StepAhead};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// CR 502.4: the steps and main phases in which players get priority when nobody attacks.
const A_TURN: [Phase; 6] = [
    Phase::Upkeep,
    Phase::Draw,
    Phase::PreCombatMain,
    Phase::BeginCombat,
    Phase::PostCombatMain,
    Phase::End,
];

/// `step` of `active`'s turn, with `mine` and `theirs` in play beside three Islands each.
fn board(active: PlayerId, step: Phase, mine: &[&str], theirs: &[&str]) -> GameRunner {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(step);
    for (player, cards) in [
        (P0, [&["Island"; 3][..], mine].concat()),
        (P1, [&["Island"; 3][..], theirs].concat()),
    ] {
        scenario.with_library_top(player, &["Wastes"; 20]);
        for card in cards {
            scenario.add_real_card(player, card, Zone::Battlefield, db);
        }
    }
    let mut run = scenario.build();
    run.state_mut().active_player = active;
    run
}

fn add_to_hand(run: &mut GameRunner, player: PlayerId, card: &str) -> ObjectId {
    let face = shared_card_db().and_then(|db| db.get_face_by_name(card));
    let state = run.state_mut();
    let id = engine::game::zones::create_object(
        state,
        engine::types::identifiers::CardId(9_000),
        player,
        card.to_string(),
        Zone::Hand,
    );
    let object = state.objects.get_mut(&id).expect("the card");
    engine::game::printed_cards::apply_card_face_to_object(object, face.expect("its face"));
    id
}

/// `player` resolves `card`, and P0 has priority again.
fn resolve(run: &mut GameRunner, player: PlayerId, card: &str) {
    let id = add_to_hand(run, player, card);
    if player != P0 {
        run.act(GameAction::PassPriority).expect("a pass");
    }
    run.cast(id).resolve();
    while run.state().waiting_for != (WaitingFor::Priority { player: P0 }) {
        run.act(GameAction::PassPriority).expect("a pass");
    }
}

/// Of `steps`, those that `begins` says, each with whether it is in a turn of P0's.
fn named(steps: &[StepAhead], begins: bool) -> Vec<(bool, Phase)> {
    (steps.iter())
        .filter(|one| one.begins == begins && A_TURN.contains(&one.step))
        .map(|one| (one.own_turn, one.step))
        .collect()
}

/// What P0 is told comes is what comes until P1's next turn begins, and what it is told is skipped
/// is `skipped`.
fn assert_told_apart(what: &str, mut run: GameRunner, skipped: &[(bool, Phase)]) {
    let told = steps_ahead(run.state(), P0).expect("no choice decides them");
    assert_eq!(named(&told, false), skipped, "{what}");
    let at = |run: &GameRunner| (run.state().turn_number, run.state().phase);
    let (mut came, mut last, turn) = (Vec::new(), at(&run), run.state().turn_number);
    for _ in 0..200 {
        let played = match &run.state().waiting_for {
            WaitingFor::DeclareAttackers { .. } => run.declare_attackers(&[]),
            WaitingFor::Priority { .. } => run.act(GameAction::PassPriority),
            other => panic!("{what}: {other:?}"),
        };
        played.expect("a pass");
        let state = run.state();
        if state.turn_number > turn && state.active_player == P1 {
            assert_eq!(named(&told, true), came, "{what}");
            return;
        }
        let is_asked = matches!(state.waiting_for, WaitingFor::Priority { .. });
        if is_asked && at(&run) != last && A_TURN.contains(&state.phase) {
            last = at(&run);
            came.push((state.active_player == P0, state.phase));
        }
    }
    panic!("{what}: P1's turn does not come");
}

#[test]
fn the_steps_named_are_the_steps_that_come() {
    use Phase::{Draw, End, PreCombatMain, Upkeep};
    let whole_turn = |own_turn: bool| A_TURN.map(|step| (own_turn, step));
    let hub = &["Eon Hub"];

    assert_told_apart("main phase", board(P0, PreCombatMain, &[], &[]), &[]);
    assert_told_apart("P1's end step", board(P1, End, &[], &[]), &[]);
    assert_told_apart("Eon Hub", board(P1, End, &[], hub), &[(true, Upkeep)]);
    let necropotence = board(P1, End, &["Necropotence"], &[]);
    assert_told_apart("Necropotence", necropotence, &[(true, Draw)]);

    let mut meditate = board(P1, End, &[], &[]);
    resolve(&mut meditate, P0, "Meditate");
    assert_told_apart("Meditate", meditate, &whole_turn(true));

    let mut their_turn_skipped = board(P0, PreCombatMain, &[], &[]);
    resolve(&mut their_turn_skipped, P1, "Meditate");
    assert_told_apart("P1's Meditate", their_turn_skipped, &whole_turn(false));

    let mut extra_turn = board(P0, PreCombatMain, &[], &[]);
    resolve(&mut extra_turn, P0, "Time Walk");
    assert_told_apart("Time Walk", extra_turn, &[]);

    let mut extra_turn_skipped = board(P0, PreCombatMain, &[], &["Stranglehold"]);
    resolve(&mut extra_turn_skipped, P0, "Time Walk");
    assert_told_apart("Stranglehold", extra_turn_skipped, &whole_turn(true));
}

/// CR 614.10a: "skips their next draw step" skips one, not that of the extra turn after it.
#[test]
fn a_step_skipped_once_comes_the_next_time() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Wastes"; 20]);
    }
    let mut spell = |name, text| {
        scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .id()
    };
    let walks = ["Time Walk"; 2].map(|name| spell(name, "Take an extra turn after this one."));
    let fatigue = spell("Fatigue", "Target player skips their next draw step.");
    let mut run = scenario.build();
    for walk in walks {
        run.cast(walk).resolve();
    }
    run.cast(fatigue).target_player(P0).resolve();

    let draws = |run: &GameRunner, begins| {
        let steps = steps_ahead(run.state(), P0).expect("no choice decides them");
        let is_draw = |one: &&(bool, Phase)| **one == (true, Phase::Draw);
        named(&steps, begins).iter().filter(is_draw).count()
    };
    assert_eq!((draws(&run, false), draws(&run, true)), (1, 1));
    assert_told_apart("Fatigue", run, &[(true, Phase::Draw)]);
}

/// Before the end step of an opponent's turn, what comes after that turn is not asked.
#[test]
fn an_opponents_turn_is_named_to_its_end() {
    let run = board(P1, Phase::PreCombatMain, &[], &["Eon Hub"]);
    let steps = steps_ahead(run.state(), P0).expect("no choice decides them");
    let rest = [Phase::BeginCombat, Phase::PostCombatMain, Phase::End];
    assert_eq!(named(&steps, true), rest.map(|step| (false, step)));
    assert_eq!(named(&steps, false), []);
}

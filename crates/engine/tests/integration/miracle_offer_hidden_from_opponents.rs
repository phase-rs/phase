//! CR 702.94a + CR 402.3: a card with miracle is an unknown card in hand until its owner reveals
//! it. Aminatou, Veil Piercer's ruling: "You don't have to reveal a drawn card with miracle if you
//! don't wish to cast it at that time." So opponents and spectators learn neither that a reveal is
//! on offer nor that one was refused. Every test drives the draw through a real spell.

use engine::game::derived_views::derive_filtered_views;
use engine::game::engine::select_priority_passing_mode;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{
    filter_events_for_viewer, filter_state_for_unseated_viewer, filter_state_for_viewer,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    ActionResult, CastPaymentMode, GameState, PersistedGameState, PriorityPassingMode, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

const P2: PlayerId = PlayerId(2);
/// The server's spectator seat.
const SPECTATOR: PlayerId = PlayerId(u8::MAX);

const CAREFUL_STUDY: &str = "Draw two cards, then discard two cards.";
const VISION_SKEINS: &str = "Each player draws two cards.";
const THUNDEROUS_WRATH: &str = "Thunderous Wrath deals 5 damage to any target.\nMiracle {R} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const TERMINUS: &str = "Put all creatures on the bottom of their owners' libraries.\nMiracle {W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const MOLECULE_MAN: &str = "Nonland cards in your hand have miracle {0}. (You may cast a card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const SHOCK: &str = "Shock deals 2 damage to any target.";

fn wrath(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Thunderous Wrath", true)
        .from_oracle_text_with_keywords(&["Miracle"], THUNDEROUS_WRATH)
        .id()
}

fn shock(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .from_oracle_text(SHOCK)
        .id()
}

/// P0 has cast Careful Study and drawn `first` first; its discard is being chosen.
fn at_the_discard(
    setup: impl FnOnce(&mut GameScenario),
    first: impl FnOnce(&mut GameScenario) -> ObjectId,
) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    setup(&mut scenario);
    scenario.with_library_top(P0, &["Island", "Forest", "Swamp"]);
    let drawn = first(&mut scenario);
    scenario.with_cards_in_hand(P0, &["Plains", "Mountain"]);
    let study = scenario
        .add_spell_to_hand_from_oracle(P0, "Careful Study", false, CAREFUL_STUDY)
        .id();
    let mut runner = scenario.build();
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("private-miracle-offer".into()),
    )
    .expect("the session binds");
    resolve(&mut runner, study);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DiscardChoice {
                player: P0,
                count: 2,
                ..
            }
        ),
        "reach: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    (runner, drawn)
}

/// Cast `spell` and pass priority until its resolution asks something or ends.
fn resolve(runner: &mut GameRunner, spell: ObjectId) {
    let mut cast = runner.cast(spell).free_cast().commit();
    while matches!(cast.state().waiting_for, WaitingFor::Priority { .. })
        && !cast.state().stack.is_empty()
    {
        cast.act(GameAction::PassPriority).expect("pass priority");
    }
}

/// Finish Careful Study by discarding two cards other than `drawn`.
fn discard_others(runner: &mut GameRunner, drawn: ObjectId) -> ActionResult {
    let WaitingFor::DiscardChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("reach: {:?}", runner.state().waiting_for);
    };
    let cards = cards
        .iter()
        .copied()
        .filter(|id| *id != drawn)
        .take(2)
        .collect();
    runner
        .act(GameAction::SelectCards { cards })
        .expect("discard two cards")
}

/// [`at_the_discard`] with Thunderous Wrath, moved on to the open prompt.
fn at_the_offer() -> (GameRunner, ObjectId) {
    let (mut runner, drawn) = at_the_discard(|_| {}, wrath);
    discard_others(&mut runner, drawn);
    assert_offered(runner.state(), P0, drawn);
    (runner, drawn)
}

#[track_caller]
fn assert_offered(state: &GameState, player: PlayerId, card: ObjectId) {
    assert!(
        matches!(&state.waiting_for, WaitingFor::MiracleReveal { player: seat, object_id, .. }
            if *seat == player && *object_id == card),
        "reach: {:?}",
        state.waiting_for
    );
}

/// The projections of `state` that everyone but P0 receives.
fn everyone_else(state: &GameState) -> [GameState; 3] {
    [
        filter_state_for_viewer(state, P1),
        filter_state_for_viewer(state, SPECTATOR),
        filter_state_for_unseated_viewer(state),
    ]
}

/// What a seat's transport frame says about `state`.
fn frame(state: &GameState, seat: PlayerId) -> Value {
    let filtered = filter_state_for_viewer(state, seat);
    json!({
        "derived": derive_filtered_views(state, &filtered, (seat != SPECTATOR).then_some(seat)),
        "interaction": derive_viewer_interaction(state, &filtered, seat),
        "state": filtered,
    })
}

fn window(state: &GameState, seat: PlayerId) -> Option<u64> {
    frame(state, seat)["derived"]["priority_window_identity"].as_u64()
}

fn decline(runner: &mut GameRunner) -> ActionResult {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline the reveal")
}

fn accept(runner: &mut GameRunner, card: ObjectId) -> Vec<GameEvent> {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpellAsMiracle {
            object_id: card,
            card_id,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("reveal the card")
        .events
}

fn restored(state: &GameState) -> GameState {
    let saved = serde_json::to_string(&PersistedGameState::capture(state.clone())).unwrap();
    serde_json::from_str::<PersistedGameState>(&saved)
        .unwrap()
        .into_game_state()
        .expect("the save restores")
}

#[track_caller]
fn assert_queued_offer_hidden(state: &GameState) {
    assert_eq!(state.pending_miracle_offers.len(), 1, "reach");
    assert_eq!(
        filter_state_for_viewer(state, P0).pending_miracle_offers,
        state.pending_miracle_offers
    );
    for view in everyone_else(state) {
        assert!(view.pending_miracle_offers.is_empty());
        let wire = serde_json::to_value(&view).unwrap();
        assert!(wire.get("pending_miracle_offers").is_none());
    }
}

#[track_caller]
fn assert_open_offer_hidden(state: &GameState, card: ObjectId) {
    assert_offered(state, P0, card);
    assert_offered(&filter_state_for_viewer(state, P0), P0, card);
    for view in everyone_else(state) {
        assert_eq!(view.waiting_for, WaitingFor::Priority { player: P0 });
    }
}

#[track_caller]
fn assert_sees_only_priority(state: &GameState, seat: PlayerId) {
    let view = filter_state_for_viewer(state, seat);
    assert!(matches!(view.waiting_for, WaitingFor::Priority { .. }));
    assert!(view.pending_miracle_offers.is_empty());
    assert!(window(state, seat).is_some());
}

#[test]
fn queued_miracle_offer_is_hidden_from_everyone_else() {
    let (runner, _) = at_the_discard(|_| {}, wrath);
    assert_queued_offer_hidden(runner.state());
}

#[test]
fn first_draw_id_is_hidden_from_everyone_else() {
    let (runner, drawn) = at_the_discard(|_| {}, wrath);
    let state = runner.state();
    assert_eq!(state.first_card_drawn_this_turn.get(&P0), Some(&drawn));
    assert_eq!(
        filter_state_for_viewer(state, P0)
            .first_card_drawn_this_turn
            .get(&P0),
        Some(&drawn)
    );
    for view in everyone_else(state) {
        assert!(!view.first_card_drawn_this_turn.contains_key(&P0));
    }
}

#[test]
fn open_miracle_prompt_is_hidden_from_everyone_else() {
    let (runner, drawn) = at_the_offer();
    assert_open_offer_hidden(runner.state(), drawn);
}

/// CR 702.94a: the prompt stands where Priority would have opened, so to everyone else the frame is
/// the one an ordinary window sends: same board, but the drawn card has no miracle.
#[test]
fn concealed_prompt_frame_equals_an_ordinary_window() {
    let (mut offered, drawn) = at_the_discard(|_| {}, wrath);
    let (mut plain, other) = at_the_discard(|_| {}, shock);
    assert_eq!(
        drawn, other,
        "reach: the boards differ only in the drawn card"
    );
    let before = offered.state().priority_windows_opened;
    for seat in [P1, SPECTATOR] {
        assert_eq!(frame(offered.state(), seat), frame(plain.state(), seat));
    }

    let prompted = discard_others(&mut offered, drawn);
    let opened = discard_others(&mut plain, other);
    assert_offered(offered.state(), P0, drawn);
    assert_eq!(
        plain.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(prompted.log_entries, opened.log_entries);
    assert_eq!(window(offered.state(), P0), None, "P0 is at a prompt");
    for seat in [P1, SPECTATOR] {
        assert_eq!(window(offered.state(), seat), Some(before + 1), "{seat:?}");
        assert_eq!(frame(offered.state(), seat), frame(plain.state(), seat));
        assert_eq!(
            filter_events_for_viewer(&prompted.events, offered.state(), seat),
            filter_events_for_viewer(&opened.events, plain.state(), seat)
        );
    }
}

/// A refusal is as private as the offer: what it changes for everyone else is what a private
/// preference write changes in the same window.
#[test]
fn refused_offer_frame_equals_a_private_preference_write() {
    let (mut offered, drawn) = at_the_discard(|_| {}, wrath);
    let (mut plain, other) = at_the_discard(|_| {}, shock);
    discard_others(&mut offered, drawn);
    discard_others(&mut plain, other);
    assert_offered(offered.state(), P0, drawn);
    let shown = window(offered.state(), P1);

    let refused = decline(&mut offered);
    plain
        .act(GameAction::SetPhaseStops { stops: vec![] })
        .expect("write a preference");

    assert_eq!(
        offered.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(offered.state().objects[&drawn].zone, Zone::Hand);
    assert!(shown.is_some());
    for seat in [P1, SPECTATOR] {
        assert_eq!(window(offered.state(), seat), shown, "{seat:?}");
        assert_eq!(frame(offered.state(), seat), frame(plain.state(), seat));
    }
    assert!(refused.events.is_empty() && refused.log_entries.is_empty());
}

/// CR 117.3d: when P0's standing Auto-pass passes the window the refusal leaves, priority moves to
/// P1, and that is a new window.
#[test]
fn a_pass_after_a_refused_offer_opens_a_window() {
    let (mut runner, _) = at_the_offer();
    let shown = window(runner.state(), P1).expect("reach: P1 is shown Priority");
    select_priority_passing_mode(runner.state_mut(), P0, PriorityPassingMode::AutoPass)
        .expect("set the passing mode");
    assert_eq!(window(runner.state(), P1), Some(shown), "a preference");
    decline(&mut runner);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(window(runner.state(), P1), Some(shown + 1));
}

/// CR 702.94a + CR 702.94b: accepting reveals the card to everyone and puts the ability on the
/// stack, which is a new window.
#[test]
fn accepted_offer_reveals_the_card_and_opens_a_window() {
    let (mut runner, drawn) = at_the_offer();
    let shown = window(runner.state(), P1).expect("reach: P1 is shown Priority");
    let events = accept(&mut runner, drawn);
    let state = runner.state();
    assert_eq!(state.stack.len(), 1);
    assert_eq!(state.waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(window(state, P1), Some(shown + 1));
    assert!(filter_events_for_viewer(&events, state, P1).iter().any(
        |event| matches!(event, GameEvent::CardsRevealed { card_names, .. }
            if card_names.as_slice() == ["Thunderous Wrath"])
    ));
}

/// CR 702.94a + CR 104.3a: Vision Skeins gives P0 and then P1 an offer. P2 sees Priority at both,
/// refusing the last one opens no window, and a concession at a concealed prompt opens one, as it
/// does at Priority.
#[test]
fn two_offers_in_a_row_stay_hidden_from_a_third_player() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2] {
        scenario.with_library_top(seat, &["Island", "Forest", "Swamp"]);
    }
    let first = wrath(&mut scenario);
    let second = scenario
        .add_spell_to_library_top(P1, "Terminus", false)
        .from_oracle_text_with_keywords(&["Miracle"], TERMINUS)
        .id();
    let skeins = scenario
        .add_spell_to_hand_from_oracle(P0, "Vision Skeins", true, VISION_SKEINS)
        .id();
    let mut runner = scenario.build();
    resolve(&mut runner, skeins);

    assert_offered(runner.state(), P0, first);
    assert_eq!(runner.state().pending_miracle_offers.len(), 1, "reach");
    assert_sees_only_priority(runner.state(), P2);
    let mut conceded = GameRunner::from_state(runner.state().clone());

    decline(&mut runner);
    assert_offered(runner.state(), P1, second);
    assert_sees_only_priority(runner.state(), P2);
    let shown = window(runner.state(), P2);

    decline(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(window(runner.state(), P2), shown);

    let shown = window(conceded.state(), P1).expect("reach: P1 is shown Priority");
    conceded
        .act(GameAction::Concede { player_id: P2 })
        .expect("P2 concedes");
    assert_offered(conceded.state(), P0, first);
    assert_eq!(window(conceded.state(), P1), Some(shown + 1));
}

/// A save stores the unfiltered offer and drops the window count, which restarts at 0. The restored
/// prompt must show the number a restored ordinary window shows.
#[test]
fn restored_games_still_hide_the_offer() {
    let (mut runner, drawn) = at_the_discard(|_| {}, wrath);
    assert_queued_offer_hidden(&restored(runner.state()));
    discard_others(&mut runner, drawn);
    let state = restored(runner.state());
    assert_open_offer_hidden(&state, drawn);

    let (mut plain, other) = at_the_discard(|_| {}, shock);
    discard_others(&mut plain, other);
    for seat in [P1, SPECTATOR] {
        assert_eq!(window(&state, seat), Some(0));
        assert_eq!(window(&restored(plain.state()), seat), Some(0));
    }
}

#[test]
fn granted_miracle_offer_is_hidden_from_everyone_else() {
    let (mut runner, drawn) = at_the_discard(
        |scenario| {
            scenario
                .add_creature(P0, "Molecule Man", 5, 5)
                .from_oracle_text(MOLECULE_MAN);
        },
        shock,
    );
    assert_queued_offer_hidden(runner.state());
    discard_others(&mut runner, drawn);
    assert_open_offer_hidden(runner.state(), drawn);
}

/// CR 724.4: whoever controls P0 sees what P0 sees; nobody else does.
#[test]
fn controlled_player_and_controller_both_see_the_offer() {
    let (mut runner, drawn) = at_the_offer();
    runner.state_mut().turn_decision_controller = Some(P1);
    let state = runner.state();
    for seat in [P0, P1] {
        assert_offered(&filter_state_for_viewer(state, seat), P0, drawn);
    }
    assert_eq!(
        filter_state_for_viewer(state, SPECTATOR).waiting_for,
        WaitingFor::Priority { player: P0 }
    );
}

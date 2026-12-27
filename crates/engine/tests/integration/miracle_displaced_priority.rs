//! CR 117.5 + CR 117.3b + CR 702.94a: a miracle offer stands where a priority window would have
//! opened, possibly another player's. Answering it gives priority to the player who would have
//! received it, and after the miracle ability resolves the active player receives it. Every test
//! drives the draw through a real spell.

use engine::game::derived_views::derive_filtered_views;
use engine::game::interaction::{bind_interaction_authority, derive_viewer_interaction};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::turn_control::next_decision_actor;
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::interaction::InteractionSessionId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;
use serde_json::{json, Value};

const P2: PlayerId = PlayerId(2);
/// The server's spectator seat.
const SPECTATOR: PlayerId = PlayerId(u8::MAX);

const VISION_SKEINS: &str = "Each player draws two cards.";
const THUNDEROUS_WRATH: &str = "Thunderous Wrath deals 5 damage to any target.\nMiracle {R} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const TERMINUS: &str = "Put all creatures on the bottom of their owners' libraries.\nMiracle {W} (You may cast this card for its miracle cost when you draw it if it's the first card you drew this turn.)";
const SHOCK: &str = "Shock deals 2 damage to any target.";

fn wrath(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P1, "Thunderous Wrath", true)
        .from_oracle_text_with_keywords(&["Miracle"], THUNDEROUS_WRATH)
        .id()
}

fn shock(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P1, "Shock", true)
        .from_oracle_text(SHOCK)
        .id()
}

/// P0 casts Vision Skeins on their own turn and passes until it has resolved.
/// Only P1 has a card of note on top of their library.
fn after_vision_skeins(top: fn(&mut GameScenario) -> ObjectId) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1] {
        scenario.with_library_top(seat, &["Island", "Forest", "Swamp"]);
    }
    scenario.add_basic_land(P1, ManaColor::Red);
    let drawn = top(&mut scenario);
    let skeins = scenario
        .add_spell_to_hand_from_oracle(P0, "Vision Skeins", true, VISION_SKEINS)
        .id();
    let mut runner = scenario.build();
    bind_interaction_authority(
        runner.state_mut(),
        InteractionSessionId("displaced-priority".into()),
    )
    .expect("the session binds");
    resolve(&mut runner, skeins);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert_eq!(runner.state().active_player, P0);
    (runner, drawn)
}

fn at_the_offer() -> (GameRunner, ObjectId) {
    let (runner, drawn) = after_vision_skeins(wrath);
    assert_offered(runner.state(), P1, drawn);
    (runner, drawn)
}

fn resolve(runner: &mut GameRunner, spell: ObjectId) {
    runner.cast(spell).free_cast().commit();
    pass_until_asked(runner);
}

/// Pass priority until something asks for a decision or the stack empties.
fn pass_until_asked(runner: &mut GameRunner) {
    while matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        && !runner.state().stack.is_empty()
    {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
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

#[track_caller]
fn assert_priority(state: &GameState, player: PlayerId) {
    assert_eq!(state.waiting_for, WaitingFor::Priority { player });
    assert_eq!(state.priority_player, player);
}

fn decline(runner: &mut GameRunner) {
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline");
}

fn cast_as_miracle(runner: &mut GameRunner, card: ObjectId) {
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpellAsMiracle {
            object_id: card,
            card_id,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("answer the offer with a miracle cast");
}

/// Accept the reveal and pass until the miracle ability offers the cast.
fn at_the_cast_offer() -> (GameRunner, ObjectId) {
    let (mut runner, drawn) = at_the_offer();
    cast_as_miracle(&mut runner, drawn);
    pass_until_asked(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::CastOffer {
                player: P1,
                kind: CastOfferKind::Miracle { object_id, .. },
            } if object_id == drawn
        ),
        "reach: {:?}",
        runner.state().waiting_for
    );
    (runner, drawn)
}

#[test]
fn refused_reveal_returns_priority_to_the_displaced_player() {
    let (mut runner, _) = at_the_offer();
    decline(&mut runner);
    assert_priority(runner.state(), P0);
}

#[test]
fn accepted_reveal_leaves_priority_with_the_displaced_player() {
    let (mut runner, drawn) = at_the_offer();
    cast_as_miracle(&mut runner, drawn);
    assert_eq!(runner.state().stack.len(), 1, "the miracle ability");
    assert_priority(runner.state(), P0);
}

/// CR 117.3b: the miracle ability has resolved.
#[test]
fn refused_cast_offer_gives_the_active_player_priority() {
    let (mut runner, drawn) = at_the_cast_offer();
    decline(&mut runner);
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Hand);
    assert_priority(runner.state(), P0);
}

/// CR 608.2g + CR 117.3b: the spell is cast while the miracle ability resolves; the active player
/// receives priority afterward.
#[test]
#[ignore = "CR 117.3b: the shared cast finalization still gives the miracle spell's caster priority"]
fn a_miracle_cast_leaves_the_active_player_with_priority() {
    let (mut runner, drawn) = at_the_cast_offer();
    cast_as_miracle(&mut runner, drawn);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::SelectTargets {
                targets: vec![TargetRef::Player(P0)],
            })
            .expect("target P0");
    }
    assert_eq!(runner.state().stack.len(), 1, "reach: the spell");
    assert_eq!(runner.state().objects[&drawn].zone, Zone::Stack);
    assert_priority(runner.state(), P0);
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

#[test]
fn open_offer_shows_everyone_else_the_displaced_players_priority() {
    let (offered, _) = at_the_offer();
    let (plain, _) = after_vision_skeins(shock);
    let displaced = WaitingFor::Priority { player: P0 };
    assert_eq!(plain.state().waiting_for, displaced, "reach");
    for view in [
        filter_state_for_viewer(offered.state(), P0),
        filter_state_for_viewer(offered.state(), SPECTATOR),
        filter_state_for_unseated_viewer(offered.state()),
    ] {
        assert_eq!(view.waiting_for, displaced);
        assert_eq!(view.priority_player, P0);
    }
    // P0 is named as the holder, but can't pass while the offer is open, so their frame is
    // compared field by field.
    for pointer in [
        "/derived/unique_authorized_submitter",
        "/interaction/authorizedSubmitters",
        "/interaction/waitingForKind",
    ] {
        let shown = frame(offered.state(), P0);
        assert!(shown.pointer(pointer).is_some(), "reach: {pointer}");
        assert_eq!(
            shown.pointer(pointer),
            frame(plain.state(), P0).pointer(pointer),
            "{pointer}"
        );
    }
    assert_eq!(
        frame(offered.state(), SPECTATOR),
        frame(plain.state(), SPECTATOR)
    );
}

/// P0 resolves Vision Skeins with two opponents, P1 with a miracle card on top and P2 with `second`.
fn three_player_offer(second: fn(&mut GameScenario) -> ObjectId) -> (GameRunner, [ObjectId; 2]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2] {
        scenario.with_library_top(seat, &["Island", "Forest", "Swamp"]);
    }
    let cards = [wrath(&mut scenario), second(&mut scenario)];
    let skeins = scenario
        .add_spell_to_hand_from_oracle(P0, "Vision Skeins", true, VISION_SKEINS)
        .id();
    let mut runner = scenario.build();
    resolve(&mut runner, skeins);
    assert_offered(runner.state(), P1, cards[0]);
    (runner, cards)
}

fn terminus(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P2, "Terminus", false)
        .from_oracle_text_with_keywords(&["Miracle"], TERMINUS)
        .id()
}

fn second_shock(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P2, "Shock", true)
        .from_oracle_text(SHOCK)
        .id()
}

/// CR 117.5: P1 and then P2 have an offer. The second replaces the window the first one did.
#[test]
fn consecutive_offers_keep_the_first_displaced_player() {
    let (mut runner, [_, second]) = three_player_offer(terminus);
    decline(&mut runner);
    assert_offered(runner.state(), P2, second);
    assert_eq!(
        filter_state_for_viewer(runner.state(), P1).waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    decline(&mut runner);
    assert_priority(runner.state(), P0);
}

/// CR 117.5 + CR 702.94a: the player who leaves never had priority, so it doesn't pass on from
/// them, and P2 is asked about their own card before P0 has it.
#[test]
fn an_offered_player_who_concedes_leaves_the_displaced_player_priority() {
    let concede = |runner: &mut GameRunner| {
        runner
            .act(GameAction::Concede { player_id: P1 })
            .expect("P1 concedes");
    };

    let (mut runner, _) = three_player_offer(second_shock);
    concede(&mut runner);
    assert_priority(runner.state(), P0);

    let (mut runner, [_, second]) = three_player_offer(terminus);
    concede(&mut runner);
    assert_offered(runner.state(), P2, second);
    decline(&mut runner);
    assert_priority(runner.state(), P0);
}

/// The host asks the engine which AI seat to drive; the human's view shows their own Priority.
#[test]
fn the_ai_with_a_concealed_offer_is_asked_and_the_game_goes_on() {
    let (mut runner, _) = at_the_offer();
    assert_eq!(
        filter_state_for_viewer(runner.state(), P0).priority_player,
        P0,
        "reach"
    );
    assert_eq!(next_decision_actor(runner.state(), &[P1]), Some(P1));
    decline(&mut runner);
    assert_priority(runner.state(), P0);
    assert_eq!(next_decision_actor(runner.state(), &[P1]), None);
}

/// Two AI seats: P2 has the offer during P1's turn.
#[test]
fn the_offered_ai_seat_is_asked_during_another_ai_seats_turn() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in [P0, P1, P2] {
        scenario.with_library_top(seat, &["Island", "Forest", "Swamp"]);
    }
    let drawn = scenario
        .add_spell_to_library_top(P2, "Terminus", false)
        .from_oracle_text_with_keywords(&["Miracle"], TERMINUS)
        .id();
    let skeins = scenario
        .add_spell_to_hand_from_oracle(P1, "Vision Skeins", true, VISION_SKEINS)
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    resolve(&mut runner, skeins);

    assert_offered(runner.state(), P2, drawn);
    assert_eq!(next_decision_actor(runner.state(), &[P1, P2]), Some(P2));
    decline(&mut runner);
    assert_priority(runner.state(), P1);
    assert_eq!(next_decision_actor(runner.state(), &[P1, P2]), Some(P1));
}

fn remove_key(value: &mut Value, key: &str) {
    match value {
        Value::Object(map) => {
            map.remove(key);
            map.values_mut().for_each(|value| remove_key(value, key));
        }
        Value::Array(values) => values.iter_mut().for_each(|value| remove_key(value, key)),
        _ => {}
    }
}

/// A save written before the prompt recorded whose window it replaced.
#[test]
fn a_saved_offer_without_a_displaced_player_loads_as_the_active_player() {
    let (runner, drawn) = at_the_offer();
    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    remove_key(&mut saved, "displaced_player");
    let state = serde_json::from_value::<PersistedGameState>(saved)
        .unwrap()
        .into_game_state()
        .expect("the save restores");

    assert_offered(&state, P1, drawn);
    assert_eq!(
        serde_json::to_value(&state).unwrap()["waiting_for"]["data"]["displaced_player"],
        json!(P0)
    );
    let mut runner = GameRunner::from_state(state);
    decline(&mut runner);
    assert_priority(runner.state(), P0);
}

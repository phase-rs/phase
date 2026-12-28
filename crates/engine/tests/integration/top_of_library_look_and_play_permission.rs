//! CR 604.1 + CR 401.5 + CR 611.3d + CR 601.3: one static sentence that coordinates a look
//! permission with a top-of-library play permission.
//!
//! Radha, Heart of Keld — "You may look at the top card of your library any time,
//! and you may play lands from the top of your library." — is built from her
//! verbatim Oracle text, printed mana cost, type line and P/T, parsed at runtime
//! and driven through the public action path. Case of the Locked Hothouse and
//! Case of the Lost Witness print the same sentence behind "Solved — "
//! (CR 702.169b: "As long as this Case is solved, ..."); each is built from its
//! verbatim Oracle text with the keyword names production passes, and is solved
//! through its own "To solve" trigger (CR 719.3a), never by writing the
//! designation. Future Sight is likewise built from its verbatim text. Every
//! other object is a textless filler.

use engine::ai_support::legal_actions;
use engine::game::casting::spell_objects_available_to_cast;
use engine::game::derived::derive_display_state;
use engine::game::engine::EngineError;
use engine::game::layers::{evaluate_layers, flush_layers};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    CardPlayMode, StaticCondition, StaticDefinition, TargetFilter, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

const RADHA_NAME: &str = "Radha, Heart of Keld";

/// Radha, Heart of Keld, verbatim from Scryfall
/// (oracle_id 927fb139-0493-48be-8cc4-2c7d854d6a55).
const RADHA_ORACLE: &str = "During your turn, Radha has first strike.\n\
You may look at the top card of your library any time, and you may play lands from the top of your library.\n\
{4}{R}{G}: Radha gets +X/+X until end of turn, where X is the number of lands you control.";

/// Future Sight, verbatim from Scryfall.
const FUTURE_SIGHT_ORACLE: &str = "Play with the top card of your library revealed.\n\
You may play lands and cast spells from the top of your library.";

/// Case of the Locked Hothouse, verbatim from Scryfall.
const CASE_OF_THE_LOCKED_HOTHOUSE: &str = "You may play an additional land on each of your turns.\nTo solve \u{2014} You control seven or more lands. (If unsolved, solve at the beginning of your end step.)\nSolved \u{2014} You may look at the top card of your library any time, and you may play lands and cast creature and enchantment spells from the top of your library.";

/// Case of the Lost Witness, verbatim from Scryfall.
const CASE_OF_THE_LOST_WITNESS: &str = "When this Case enters, conjure four cards named Fblthp, the Lost into your library, then shuffle. Draw a card.\nTo solve \u{2014} You control a legendary Homunculus.\nSolved \u{2014} You may look at the top card of your library any time and you may play lands and cast spells from the top of your library.";

/// A two-player game in `phase` of P0's turn, P0 holding priority.
fn at(phase: Phase) -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(phase);
    scenario
}

/// Radha as printed: Legendary Creature — Elf Warrior, {1}{R}{G}, 3/3.
fn add_radha(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    let mut card = scenario.add_creature(controller, RADHA_NAME, 3, 3);
    card.as_legendary()
        .with_subtypes(vec!["Elf", "Warrior"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red, ManaCostShard::Green],
            generic: 1,
        })
        .from_oracle_text(RADHA_ORACLE);
    card.id()
}

/// A Case on the battlefield under P0 as printed: an Enchantment — Case. Its
/// abilities are parsed from its Oracle text with the keyword names production
/// passes (MTGJSON's, lowercased). The enchantment is created with no text, the
/// Case subtype is set, and only then is the Oracle text parsed: the solve
/// trigger is synthesized for Case faces.
fn add_case(
    scenario: &mut GameScenario,
    name: &str,
    keyword_names: &[&str],
    oracle: &str,
) -> ObjectId {
    let mut builder = scenario.add_enchantment_from_oracle(P0, name, "");
    builder
        .with_subtypes(vec!["Case"])
        .from_oracle_text_with_keywords(keyword_names, oracle);
    builder.id()
}

/// Flush the layer re-evaluation the engine has pending and re-derive the
/// display state it marked dirty. This marks nothing itself.
fn settle(runner: &mut GameRunner) {
    flush_layers(runner.state_mut());
    derive_display_state(runner.state_mut());
}

/// Whether `viewer`'s projection of the game shows `card` by its name (CR 401.5
/// + CR 701.20e: a look is shown only to the player allowed to look).
fn sees(runner: &mut GameRunner, viewer: PlayerId, card: ObjectId) -> bool {
    settle(runner);
    let name = runner.state().objects[&card].name.clone();
    filter_state_for_viewer(runner.state(), viewer)
        .objects
        .get(&card)
        .is_some_and(|obj| obj.name == name)
}

fn play_land_offered(state: &GameState, land: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == land),
    )
}

fn castable(state: &GameState, player: PlayerId, card: ObjectId) -> bool {
    spell_objects_available_to_cast(state, player).contains(&card)
}

fn cast_offered(state: &GameState, card: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
    )
}

/// Cast `card` through the real cast pipeline — `GameRunner::cast` announces it
/// with `GameAction::CastSpell` — and let it resolve. Returns whether the cast
/// took the card from the library to the stack.
fn cast_from_library(runner: &mut GameRunner, card: ObjectId) -> bool {
    let outcome = runner.cast(card).resolve();
    outcome.events().iter().any(|event| {
        matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Stack,
                ..
            } if *object_id == card
        )
    })
}

/// Whether the engine refuses the cast announcement. Tried on a copy of the
/// game, so the runner's own state is exactly as it was.
fn cast_refused(runner: &GameRunner, card: ObjectId) -> bool {
    let mut branch = GameRunner::from_state(runner.state().clone());
    let card_id = branch.state().objects[&card].card_id;
    branch
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .is_err()
}

fn play_land(runner: &mut GameRunner, land: ObjectId) -> Result<Vec<GameEvent>, EngineError> {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .map(|result| result.events)
}

/// Whether the engine refuses the play. Tried on a copy of the game, so the
/// runner's own state is exactly as it was.
fn play_land_refused(runner: &GameRunner, land: ObjectId) -> bool {
    let mut branch = GameRunner::from_state(runner.state().clone());
    play_land(&mut branch, land).is_err()
}

fn played_from_library(events: &[GameEvent], player: PlayerId) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            GameEvent::LandPlayed {
                player_id,
                from_zone: Zone::Library,
                ..
            } if *player_id == player
        )
    })
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

/// CR 305.2a: the number of lands already played this turn.
fn lands_played(runner: &GameRunner) -> u8 {
    runner.state().lands_played_this_turn
}

fn is_solved(runner: &GameRunner, case: ObjectId) -> bool {
    runner.state().objects[&case]
        .case_state
        .as_ref()
        .is_some_and(|case| case.is_solved)
}

/// The top-of-library play permission printed on `source`, read from the object
/// whether or not it currently applies.
fn library_permission(state: &GameState, source: ObjectId) -> Option<&StaticDefinition> {
    state.objects[&source]
        .static_definitions
        .iter_unchecked()
        .find(|def| {
            matches!(
                def.mode,
                StaticMode::TopOfLibraryCastPermission {
                    play_mode: CardPlayMode::Play,
                    ..
                }
            )
        })
}

/// Radha, Heart of Keld carries "you may play lands from the top of your
/// library": an ungated permission whose filter is lands.
fn has_land_only_permission(state: &GameState, radha: ObjectId) -> bool {
    library_permission(state, radha).is_some_and(|def| {
        def.condition.is_none()
            && matches!(
                &def.affected,
                Some(TargetFilter::Typed(tf)) if tf.type_filters.as_slice() == [TypeFilter::Land]
            )
    })
}

/// The Case carries its play permission, gated on being solved (CR 702.169b).
fn has_solved_gated_permission(state: &GameState, case: ObjectId) -> bool {
    library_permission(state, case)
        .is_some_and(|def| def.condition == Some(StaticCondition::SourceIsSolved))
}

/// Nothing is left on the stack and `player` holds priority (an empty stack alone
/// can coexist with a suspended resolution).
fn assert_settled(runner: &GameRunner, player: PlayerId) {
    assert!(
        runner.state().stack.is_empty(),
        "{:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player),
        "{:?}",
        runner.state().waiting_for
    );
}

/// Drive the real turn structure (CR 500.1) until `done` holds: pass priority,
/// declare no attackers and no blockers.
fn advance_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..128 {
        if done(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            unexpected => panic!("unexpected prompt while advancing: {unexpected:?}"),
        };
        runner.act(action).expect("the turn advances");
    }
    panic!(
        "the awaited point was not reached: turn {} {:?} active {:?} waiting {:?}",
        runner.state().turn_number,
        runner.state().phase,
        runner.state().active_player,
        runner.state().waiting_for
    );
}

/// P0 holds priority in the precombat main phase of a turn of their own later
/// than `after_turn`.
fn advance_to_p0_next_main(runner: &mut GameRunner, after_turn: u32) {
    advance_until(runner, |state| {
        state.turn_number > after_turn
            && state.active_player == P0
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
    });
}

/// The real solve path: P0's end step begins, the "To solve" trigger is put on
/// the stack if its condition holds, and it resolves (CR 719.3a).
fn pass_to_p0_end_step_and_resolve(runner: &mut GameRunner) {
    runner.advance_to_end_step();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().phase,
        Phase::End,
        "REACH-GUARD: P0's end step"
    );
    assert_eq!(runner.state().active_player, P0);
}

// ---------------------------------------------------------------------------
// Radha, Heart of Keld
// ---------------------------------------------------------------------------

/// Radha's controller may look at the top card of their library (CR 401.5) and may
/// play it if it is a land (CR 611.3d: a static ability may allow a player to play a
/// land; CR 116.2a: the land is put onto the battlefield from the zone it was in).
#[test]
fn radha_controller_may_look_at_and_play_the_top_land() {
    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P0);
    let land = scenario.add_land_to_library_top(P0, "Filler Land").id();
    let mut runner = scenario.build();

    assert!(has_land_only_permission(runner.state(), radha));
    assert!(sees(&mut runner, P0, land));
    assert!(
        !sees(&mut runner, P1, land),
        "CR 701.20e: the look is shown to Radha's controller only"
    );

    assert!(
        play_land_offered(runner.state(), land),
        "the top land must be offered as a land play"
    );
    let events = play_land(&mut runner, land).expect("the top land is playable");
    assert!(played_from_library(&events, P0), "{events:?}");
    assert_eq!(zone_of(&runner, land), Zone::Battlefield);
    assert_eq!(runner.state().objects[&land].controller, P0);
    assert_eq!(lands_played(&runner), 1);
    assert_settled(&runner, P0);
}

/// CR 305.2a + CR 305.2b: a player can't play a land if they have already played
/// as many lands as they may this turn. A land played from the top of the library
/// is that land play (Courser of Kruphix ruling, 2021-03-19), and a second source
/// of the same permission adds none (Verge Rangers ruling, 2020-04-17) — shown
/// with Radha alone and with Radha beside Future Sight.
#[test]
fn radha_land_play_is_the_turns_land_play() {
    for with_future_sight in [false, true] {
        let mut scenario = at(Phase::PreCombatMain);
        let radha = add_radha(&mut scenario, P0);
        if with_future_sight {
            scenario.add_enchantment_from_oracle(P0, "Future Sight", FUTURE_SIGHT_ORACLE);
        }
        let second = scenario
            .add_land_to_library_top(P0, "Second Filler Land")
            .id();
        let first = scenario
            .add_land_to_library_top(P0, "First Filler Land")
            .id();
        let mut runner = scenario.build();

        play_land(&mut runner, first).expect("the first top land is playable");
        assert_eq!(zone_of(&runner, first), Zone::Battlefield);
        assert_eq!(runner.state().library_of(P0).front(), Some(&second));

        // Reach guards: the permissions still function and name the new top
        // card; what refuses the second play is the land count.
        assert!(has_land_only_permission(runner.state(), radha));
        assert!(
            sees(&mut runner, P0, second),
            "with_future_sight={with_future_sight}"
        );
        assert!(
            !play_land_offered(runner.state(), second),
            "with_future_sight={with_future_sight}"
        );
        assert!(
            play_land_refused(&runner, second),
            "with_future_sight={with_future_sight}"
        );
        assert_eq!(zone_of(&runner, second), Zone::Library);
        assert_eq!(lands_played(&runner), 1);
        assert_settled(&runner, P0);
    }
}

/// Radha's permission names lands. A nonland card on top can be looked at but
/// neither played (CR 305.1: playing is for land cards) nor cast (CR 601.3: no
/// effect allows casting it from the library).
#[test]
fn radha_does_not_let_a_nonland_top_card_be_played_or_cast() {
    // Reach guard: on this board Radha's permission offers a land on top.
    let mut scenario = at(Phase::PreCombatMain);
    add_radha(&mut scenario, P0);
    let land = scenario.add_land_to_library_top(P0, "Filler Land").id();
    let runner = scenario.build();
    assert!(play_land_offered(runner.state(), land));

    // The same board with a creature card on top.
    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P0);
    let creature = scenario
        .add_creature_to_library_top(P0, "Filler Creature", 2, 2)
        .id();
    let mut runner = scenario.build();

    // Reach guards: Radha carries the permission and her statics function here.
    assert!(has_land_only_permission(runner.state(), radha));
    assert!(sees(&mut runner, P0, creature));

    assert!(!play_land_offered(runner.state(), creature));
    assert!(!castable(runner.state(), P0, creature));
    assert!(play_land_refused(&runner, creature));
    assert!(
        cast_refused(&runner, creature),
        "CR 601.3: no effect allows casting it from the library"
    );
    assert_eq!(zone_of(&runner, creature), Zone::Library);
    assert_eq!(lands_played(&runner), 0);

    // Positive control for the cast: under Future Sight ("You may play lands and
    // cast spells from the top of your library.") the same top card is a cast
    // candidate and the real cast completes.
    let mut scenario = at(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Future Sight", FUTURE_SIGHT_ORACLE);
    let creature = scenario
        .add_creature_to_library_top(P0, "Filler Creature", 2, 2)
        .id();
    let mut runner = scenario.build();
    assert!(
        castable(runner.state(), P0, creature),
        "sanity: the library top is a cast candidate"
    );
    assert!(
        cast_from_library(&mut runner, creature),
        "the real cast takes the card from the library to the stack"
    );
    assert_eq!(zone_of(&runner, creature), Zone::Battlefield);
    assert_settled(&runner, P0);
}

/// CR 109.5: "you" and "your" on a static ability are its controller. With Radha
/// under the other player, the active player may neither look at nor play the top
/// card of their own library, and may not look at her controller's.
///
/// CR 305.3: a player can't play a land, for any reason, if it isn't their turn.
/// Radha's controller, holding priority in the active player's main phase with an
/// empty stack and no land played this turn, still may not play the top land of
/// their library — while still looking at it (Augur of Autumn ruling, 2021-09-24:
/// the permission "doesn't change the times when you can play a land card from the
/// top of your library"; the look works "even if you don't have priority").
#[test]
fn radha_gives_an_opponent_neither_permission_and_her_controller_none_off_turn() {
    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P1);
    let opponent_top = scenario
        .add_land_to_library_top(P0, "Opponent Top Land")
        .id();
    let controller_top = scenario
        .add_land_to_library_top(P1, "Controller Top Land")
        .id();
    let hand_land = scenario.add_land_to_hand(P0, "Opponent Hand Land").id();
    let mut runner = scenario.build();

    // Reach guards: Radha carries the permission and functions for her controller.
    assert!(has_land_only_permission(runner.state(), radha));
    assert!(sees(&mut runner, P1, controller_top));

    // The opponent of Radha's controller: P0, the active player.
    assert!(!sees(&mut runner, P0, opponent_top));
    assert!(!sees(&mut runner, P1, opponent_top));
    assert!(!sees(&mut runner, P0, controller_top));
    assert!(!play_land_offered(runner.state(), opponent_top));
    assert!(play_land_refused(&runner, opponent_top));
    assert_eq!(zone_of(&runner, opponent_top), Zone::Library);

    // Reach guard: P0 may play a land right now (CR 305.1), just not that one.
    assert!(play_land_offered(runner.state(), hand_land));
    let mut branch = GameRunner::from_state(runner.state().clone());
    play_land(&mut branch, hand_land).expect("a land from hand is playable");
    assert_eq!(zone_of(&branch, hand_land), Zone::Battlefield);

    // Radha's controller gets priority in P0's main phase. No land has been
    // played this turn, so the land count is not what refuses the play.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    assert_settled(&runner, P1);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(lands_played(&runner), 0);

    assert!(
        sees(&mut runner, P1, controller_top),
        "the look permission applies at any time"
    );
    assert!(has_land_only_permission(runner.state(), radha));
    assert!(!play_land_offered(runner.state(), controller_top));
    assert!(play_land_refused(&runner, controller_top));
    assert_eq!(zone_of(&runner, controller_top), Zone::Library);
}

/// CR 401.5: with no card in the library there is no top card to look at or play.
#[test]
fn radha_with_an_empty_library_offers_no_library_land() {
    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P0);
    let hand_land = scenario.add_land_to_hand(P0, "Hand Land").id();
    let mut runner = scenario.build();
    assert!(runner.state().library_of(P0).is_empty());

    settle(&mut runner);
    let state = runner.state();
    // Reach guards: Radha carries the permission, and land plays are offered.
    assert!(has_land_only_permission(state, radha));
    assert!(play_land_offered(state, hand_land));
    assert!(
        !legal_actions(state).iter().any(|action| matches!(
            action,
            GameAction::PlayLand { object_id, .. } if state.objects[object_id].zone == Zone::Library
        )),
        "no land play from an empty library"
    );
}

/// Preservation witness for the two sentences this change does not touch; it holds
/// before and after. "During your turn, Radha has first strike." (CR 702.7a; the
/// window is re-read as the turn changes, CR 611.3a) and "{4}{R}{G}: Radha gets
/// +X/+X until end of turn, where X is the number of lands you control."
/// (CR 602.1).
#[test]
fn radha_first_strike_and_pump_sentences_resolve() {
    for (controller, has_first_strike) in [(P0, true), (P1, false)] {
        let mut scenario = at(Phase::PreCombatMain);
        let radha = add_radha(&mut scenario, controller);
        let mut runner = scenario.build();
        evaluate_layers(runner.state_mut());
        assert_eq!(
            runner.state().objects[&radha].has_keyword(&Keyword::FirstStrike),
            has_first_strike,
            "it is P0's turn; Radha's controller is {controller:?}"
        );
    }

    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P0);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let pool: Vec<ManaUnit> = [
        ManaType::Red,
        ManaType::Green,
        ManaType::Green,
        ManaType::Green,
        ManaType::Green,
        ManaType::Green,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
    .collect();
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();

    runner.activate(radha, 0).resolve();

    let radha_now = &runner.state().objects[&radha];
    assert_eq!(
        (
            radha_now.power(Reader::Outside),
            radha_now.toughness(Reader::Outside)
        ),
        (Some(5), Some(5)),
        "3/3 plus X = 2 lands"
    );
    assert_settled(&runner, P0);
}

/// CR 305.1 + CR 116.2a: a land is played during a main phase of its player's
/// turn, with priority and an empty stack. In her controller's end step Radha
/// still shows the top card ("any time") but offers no land play, and the same
/// land was offered on the same board in the main phase.
#[test]
fn radha_land_play_waits_for_a_main_phase() {
    let mut scenario = at(Phase::PreCombatMain);
    let radha = add_radha(&mut scenario, P0);
    let land = scenario.add_land_to_library_top(P0, "Filler Land").id();
    let mut runner = scenario.build();

    // Reach guard: in the main phase this land is offered.
    assert!(play_land_offered(runner.state(), land));

    let turn = runner.state().turn_number;
    advance_until(&mut runner, |state| {
        state.turn_number == turn
            && state.phase == Phase::End
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    assert!(runner.state().stack.is_empty());
    assert_eq!(lands_played(&runner), 0, "no land was played this turn");
    assert_eq!(runner.state().library_of(P0).front(), Some(&land));

    assert!(has_land_only_permission(runner.state(), radha));
    assert!(sees(&mut runner, P0, land));
    assert!(!play_land_offered(runner.state(), land));
    assert!(play_land_refused(&runner, land));
    assert_eq!(zone_of(&runner, land), Zone::Library);
}

// ---------------------------------------------------------------------------
// The same sentence behind "Solved — "
// ---------------------------------------------------------------------------

/// Case of the Locked Hothouse: "Solved — You may look at the top card of your
/// library any time, and you may play lands and cast creature and enchantment
/// spells from the top of your library." (CR 702.169b: as long as this Case is
/// solved.) Unsolved, its controller neither sees nor may play the top land. With
/// seven lands the Case solves at its controller's end step (CR 719.3a). From then
/// on its controller sees the top card; a land is still played only in a main
/// phase (CR 305.1), so the play comes on their next turn, from the library; a
/// creature card on top is then cast from the library, and an instant under it —
/// neither a creature spell nor an enchantment spell — is refused. The Case's
/// first line, "You may play an additional land on each of your turns.", is not a
/// Solved ability and raises the turn's allowance to two (CR 305.2), one of which
/// the library land used.
#[test]
fn case_of_the_locked_hothouse_grants_library_plays_only_once_solved() {
    let mut scenario = at(Phase::PreCombatMain);
    for _ in 0..7 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    // CR 504.1: P1 draws on their turn; an empty library would end the game
    // (CR 704.5b).
    scenario.with_library_top(P1, &["Opponent Library Card A", "Opponent Library Card B"]);
    // P0's library, top first: a land, a land, a creature card, an instant.
    let fourth = scenario
        .add_spell_to_library_top(P0, "Hothouse Fourth Card", true)
        .id();
    let third = scenario
        .add_creature_to_library_top(P0, "Hothouse Third Card", 2, 2)
        .id();
    let next_land = scenario
        .add_land_to_library_top(P0, "Hothouse Next Land")
        .id();
    let top_land = scenario
        .add_land_to_library_top(P0, "Hothouse Top Land")
        .id();
    let hand_land = scenario.add_land_to_hand(P0, "Hothouse Hand Land").id();
    let case = add_case(
        &mut scenario,
        "Case of the Locked Hothouse",
        &["solved"],
        CASE_OF_THE_LOCKED_HOTHOUSE,
    );
    let mut runner = scenario.build();

    // Unsolved. Reach guards: the Case carries the gated permission, and a land
    // play is otherwise available right now.
    assert!(!is_solved(&runner, case));
    assert!(has_solved_gated_permission(runner.state(), case));
    assert_eq!(runner.state().library_of(P0).front(), Some(&top_land));
    assert!(play_land_offered(runner.state(), hand_land));
    assert!(
        !sees(&mut runner, P0, top_land),
        "CR 702.169b: an unsolved Case grants no look"
    );
    assert!(
        !play_land_offered(runner.state(), top_land),
        "CR 702.169b: an unsolved Case grants no play from the library"
    );
    assert!(play_land_refused(&runner, top_land));

    // The real solve path.
    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: seven lands solve the Case at its controller's end step (CR 719.3a)"
    );
    assert_eq!(runner.state().library_of(P0).front(), Some(&top_land));
    assert!(sees(&mut runner, P0, top_land));
    assert!(!sees(&mut runner, P1, top_land), "\"your library\"");
    // CR 305.1: solved, but this is the end step.
    assert!(!play_land_offered(runner.state(), top_land));
    assert!(play_land_refused(&runner, top_land));

    // P0's next turn. CR 504.1: P0 drew the land that was on top.
    let solved_turn = runner.state().turn_number;
    advance_to_p0_next_main(&mut runner, solved_turn);
    assert!(is_solved(&runner, case), "CR 719.3b: it stays solved");
    assert_eq!(
        zone_of(&runner, top_land),
        Zone::Hand,
        "REACH-GUARD: a turn passed and P0 drew for the turn"
    );
    assert_eq!(runner.state().library_of(P0).front(), Some(&next_land));

    assert!(sees(&mut runner, P0, next_land));
    assert!(
        play_land_offered(runner.state(), next_land),
        "the solved Case lets its controller play the top land"
    );
    let events = play_land(&mut runner, next_land).expect("the top land is playable");
    assert!(played_from_library(&events, P0), "{events:?}");
    assert_eq!(zone_of(&runner, next_land), Zone::Battlefield);
    assert_eq!(lands_played(&runner), 1);

    // "... and cast creature and enchantment spells from the top of your library."
    assert_eq!(runner.state().library_of(P0).front(), Some(&third));
    assert!(sees(&mut runner, P0, third));
    assert!(
        castable(runner.state(), P0, third),
        "sanity: the creature card on top is a cast candidate"
    );
    assert!(cast_offered(runner.state(), third));
    assert!(
        cast_from_library(&mut runner, third),
        "the solved Case lets its controller cast a creature card from the top"
    );
    assert_eq!(zone_of(&runner, third), Zone::Battlefield);
    assert_eq!(runner.state().objects[&third].controller, P0);
    assert_settled(&runner, P0);

    // Nothing else: an instant on top is seen, but it is neither offered nor
    // castable. Reach guard: the creature's cast just completed from this
    // library, under this permission, in this main phase.
    assert_eq!(runner.state().library_of(P0).front(), Some(&fourth));
    assert!(sees(&mut runner, P0, fourth));
    assert!(!castable(runner.state(), P0, fourth));
    assert!(!cast_offered(runner.state(), fourth));
    assert!(
        cast_refused(&runner, fourth),
        "an instant is neither a creature spell nor an enchantment spell"
    );
    assert_eq!(zone_of(&runner, fourth), Zone::Library);

    // "You may play an additional land on each of your turns." — one more land
    // this turn (CR 305.2), then none.
    assert!(play_land_offered(runner.state(), top_land));
    play_land(&mut runner, top_land).expect("the additional land play");
    assert_eq!(zone_of(&runner, top_land), Zone::Battlefield);
    assert_eq!(lands_played(&runner), 2);
    assert!(!play_land_offered(runner.state(), hand_land));
    assert!(play_land_refused(&runner, hand_land));
    assert_settled(&runner, P0);
}

/// Case of the Lost Witness: "Solved — You may look at the top card of your
/// library any time and you may play lands and cast spells from the top of your
/// library." Unsolved, its controller neither sees nor may cast the instant on
/// top. With a legendary Homunculus the Case solves at its controller's end step
/// (CR 719.3a); the same card is then visible and is cast from the library in
/// that end step (CR 117.1a: an instant may be cast any time its player has
/// priority). On their next turn, after the draw, the land now on top is played
/// from the library.
#[test]
fn case_of_the_lost_witness_grants_library_plays_only_once_solved() {
    // Postcombat main: the Homunculus is not asked to attack on the way to the
    // end step.
    let mut scenario = at(Phase::PostCombatMain);
    scenario
        .add_creature(P0, "Filler Homunculus", 1, 1)
        .as_legendary()
        .with_subtypes(vec!["Homunculus"]);
    scenario.with_library_top(P1, &["Opponent Library Card A", "Opponent Library Card B"]);
    // P0's library, top first: an instant, the card P0 draws next turn, a land.
    let next_land = scenario
        .add_land_to_library_top(P0, "Witness Next Land")
        .id();
    let drawn = scenario
        .add_creature_to_library_top(P0, "Witness Drawn Card", 2, 2)
        .id();
    let top_instant = scenario
        .add_spell_to_library_top(P0, "Witness Top Instant", true)
        .id();
    let case = add_case(
        &mut scenario,
        "Case of the Lost Witness",
        &["conjure", "solved"],
        CASE_OF_THE_LOST_WITNESS,
    );
    let mut runner = scenario.build();

    // Unsolved. Reach guard: the Case carries the gated permission; the same card
    // is seen and cast below, once the Case is solved.
    assert!(!is_solved(&runner, case));
    assert!(has_solved_gated_permission(runner.state(), case));
    assert_eq!(runner.state().library_of(P0).front(), Some(&top_instant));
    assert!(
        !sees(&mut runner, P0, top_instant),
        "CR 702.169b: an unsolved Case grants no look"
    );
    assert!(
        !castable(runner.state(), P0, top_instant),
        "CR 702.169b: an unsolved Case grants no cast from the library"
    );
    assert!(
        cast_refused(&runner, top_instant),
        "CR 702.169b: an unsolved Case allows no cast from the library"
    );

    // The real solve path.
    pass_to_p0_end_step_and_resolve(&mut runner);
    assert!(
        is_solved(&runner, case),
        "REACH-GUARD: a legendary Homunculus solves the Case at its controller's end step (CR 719.3a)"
    );
    assert_eq!(runner.state().library_of(P0).front(), Some(&top_instant));
    assert!(sees(&mut runner, P0, top_instant));
    assert!(!sees(&mut runner, P1, top_instant), "\"your library\"");
    assert!(
        castable(runner.state(), P0, top_instant),
        "sanity: the card on top is a cast candidate"
    );
    // CR 117.1a: an instant may be cast any time its player has priority — here,
    // in the end step.
    assert!(
        cast_from_library(&mut runner, top_instant),
        "the solved Case lets its controller cast the card on top"
    );
    assert_eq!(
        zone_of(&runner, top_instant),
        Zone::Graveyard,
        "it resolved"
    );
    assert_eq!(runner.state().phase, Phase::End);
    assert_settled(&runner, P0);

    // P0's next turn. CR 504.1: P0 drew the card that was under the instant; the
    // land is on top.
    let solved_turn = runner.state().turn_number;
    advance_to_p0_next_main(&mut runner, solved_turn);
    assert!(is_solved(&runner, case), "CR 719.3b: it stays solved");
    assert_eq!(
        zone_of(&runner, drawn),
        Zone::Hand,
        "REACH-GUARD: a turn passed and P0 drew for the turn"
    );
    assert_eq!(runner.state().library_of(P0).front(), Some(&next_land));

    assert!(sees(&mut runner, P0, next_land));
    assert!(
        play_land_offered(runner.state(), next_land),
        "the solved Case lets its controller play the top land"
    );
    let events = play_land(&mut runner, next_land).expect("the top land is playable");
    assert!(played_from_library(&events, P0), "{events:?}");
    assert_eq!(zone_of(&runner, next_land), Zone::Battlefield);
    assert_eq!(lands_played(&runner), 1);
    assert_settled(&runner, P0);
}

/// Preservation witness for the sentence of Case of the Lost Witness this change
/// does not touch; it holds before and after. "When this Case enters, conjure four
/// cards named Fblthp, the Lost into your library, then shuffle. Draw a card."
/// Cast from hand so that entering emits the event. P0's library is empty before,
/// so afterwards the four conjured cards are three in the library and one drawn.
/// (Conjure has no Comprehensive Rules entry.)
#[test]
fn case_of_the_lost_witness_conjures_four_fblthp_then_draws() {
    let mut scenario = at(Phase::PreCombatMain);
    let case = {
        let mut builder =
            scenario.add_enchantment_to_hand_from_oracle(P0, "Case of the Lost Witness", "");
        builder
            .with_subtypes(vec!["Case"])
            .from_oracle_text_with_keywords(&["conjure", "solved"], CASE_OF_THE_LOST_WITNESS);
        builder.id()
    };
    let mut runner = scenario.build();
    assert!(runner.state().library_of(P0).is_empty());

    runner.cast(case).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner, P0);
    assert_eq!(zone_of(&runner, case), Zone::Battlefield);

    let state = runner.state();
    let conjured_in = |zone: Zone| {
        state
            .objects
            .values()
            .filter(|obj| {
                obj.owner == P0
                    && obj.zone == zone
                    && !obj.is_token
                    && obj.name == "Fblthp, the Lost"
            })
            .count()
    };
    assert_eq!(conjured_in(Zone::Library), 3, "four conjured, one drawn");
    assert_eq!(conjured_in(Zone::Hand), 1, "\"Draw a card.\"");
    assert_eq!(state.library_of(P0).len(), 3);
    assert!(!is_solved(&runner, case));
}

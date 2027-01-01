//! "If an opponent would begin an extra turn, that player skips that turn
//! instead." (Trouble in Pairs, Stranglehold) skips opponents' extra turns only.
//! The enchantment's controller keeps their own.
//!
//! CR 500.7: extra turns are added after the specified turn. CR 614.1b +
//! CR 614.10: a skip is a replacement effect, and it replaces only the events it
//! names. CR 102.3: "opponent" never includes the player themself.
//!
//! The control cases are Ugin's Nexus and Gerrard's Hourglass Pendant, which say
//! "a player" and so skip their controller's extra turns too.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::turns::projected_turn_order;
use engine::types::ability::{ContinuousModification, Duration, PlayerScope, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;

const P2: PlayerId = PlayerId(2);

const TROUBLE_IN_PAIRS: &str = "If an opponent would begin an extra turn, that player skips that turn instead.\nWhenever an opponent attacks you with two or more creatures, draws their second card each turn, or casts their second spell each turn, you draw a card.";
const STRANGLEHOLD: &str = "Your opponents can't search libraries.\nIf an opponent would begin an extra turn, that player skips that turn instead.";
const UGINS_NEXUS: &str = "If a player would begin an extra turn, that player skips that turn instead.\nIf Ugin's Nexus would be put into a graveyard from the battlefield, instead exile it and take an extra turn after this one.";
const GERRARDS_HOURGLASS_PENDANT: &str = "Flash\nIf a player would begin an extra turn, that player skips that turn instead.\n{4}, {T}, Exile Gerrard's Hourglass Pendant: Return to the battlefield tapped all artifact, creature, enchantment, and land cards in your graveyard that were put there from the battlefield this turn.";
const TIME_WARP: &str = "Target player takes an extra turn after this one.";
const WORD_OF_SEIZING: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.";

#[derive(Clone, Copy)]
enum Skipper {
    TroubleInPairs,
    Stranglehold,
    UginsNexus,
    HourglassPendant,
}

/// Walk the real priority loop into the next turn that actually begins.
fn pass_into_next_turn(runner: &mut GameRunner, cast_turn: u32) {
    for _ in 0..200 {
        if runner.state().turn_number > cast_turn {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            other => panic!("unexpected prompt while advancing: {other:?}"),
        }
    }
    panic!("the next turn never began");
}

/// Three players, P0 controls `skipper`, and `taker` holds Time Warp during
/// their own turn. Returns the runner, the skipper, Time Warp and, when asked
/// for, Word of Seizing.
fn board(
    skipper: Skipper,
    taker: PlayerId,
    with_word_of_seizing: bool,
) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Lib A", "Lib B", "Lib C"]);
    scenario.with_library_top(P1, &["Opp A", "Opp B", "Opp C"]);
    scenario.with_library_top(P2, &["Far A", "Far B", "Far C"]);
    let skipper = match skipper {
        Skipper::TroubleInPairs => scenario
            .add_enchantment_from_oracle(P0, "Trouble in Pairs", TROUBLE_IN_PAIRS)
            .id(),
        Skipper::Stranglehold => scenario
            .add_enchantment_from_oracle(P0, "Stranglehold", STRANGLEHOLD)
            .id(),
        Skipper::UginsNexus => scenario
            .add_artifact_from_oracle(P0, "Ugin's Nexus", UGINS_NEXUS)
            .id(),
        Skipper::HourglassPendant => scenario
            .add_artifact_from_oracle(
                P0,
                "Gerrard's Hourglass Pendant",
                GERRARDS_HOURGLASS_PENDANT,
            )
            .id(),
    };
    let time_warp = scenario
        .add_spell_to_hand_from_oracle(taker, "Time Warp", true, TIME_WARP)
        .id();
    // Naming Split second lets that line parse as a keyword, as it does in card
    // data; unnamed, it becomes the spell's ability and control never changes.
    let seizing = with_word_of_seizing.then(|| {
        scenario
            .add_spell_to_hand(taker, "Word of Seizing", true)
            .from_oracle_text_with_keywords(&["Split second"], WORD_OF_SEIZING)
            .id()
    });

    let mut runner = scenario.build();
    if taker != P0 {
        let state = runner.state_mut();
        state.active_player = taker;
        state.priority_player = taker;
        state.waiting_for = WaitingFor::Priority { player: taker };
    }
    (runner, skipper, time_warp, seizing)
}

fn cast_time_warp(runner: &mut GameRunner, time_warp: ObjectId, taker: PlayerId) {
    runner.cast(time_warp).target_player(taker).resolve();
    // Reach-guard: the extra turn was really granted to `taker`, after their
    // own turn.
    let queued: Vec<_> = runner
        .state()
        .extra_turns
        .iter()
        .map(|turn| (turn.player, turn.anchor))
        .collect();
    assert_eq!(queued, [(taker, taker)]);
}

/// Returns who is active in the next turn that begins, and how far the turn
/// number moved (a skipped turn still consumes a number).
fn next_turn_after_self_time_warp(skipper: Skipper, taker: PlayerId) -> (PlayerId, u32) {
    let (mut runner, _, time_warp, _) = board(skipper, taker, false);
    let cast_turn = runner.state().turn_number;
    cast_time_warp(&mut runner, time_warp, taker);

    pass_into_next_turn(&mut runner, cast_turn);
    assert!(
        runner.state().extra_turns.is_empty(),
        "the granted turn was either taken or skipped"
    );
    (
        runner.state().active_player,
        runner.state().turn_number - cast_turn,
    )
}

fn projection_after_self_time_warp(skipper: Skipper, taker: PlayerId) -> Vec<PlayerId> {
    let (mut runner, _, time_warp, _) = board(skipper, taker, false);
    cast_time_warp(&mut runner, time_warp, taker);
    projected_turn_order(runner.state(), 3)
}

#[test]
fn trouble_in_pairs_leaves_its_controllers_extra_turn_alone() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::TroubleInPairs, P0),
        (P0, 1),
        "P0 is not their own opponent, so P0 takes the extra turn"
    );
}

#[test]
fn stranglehold_leaves_its_controllers_extra_turn_alone() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::Stranglehold, P0),
        (P0, 1),
        "P0 is not their own opponent, so P0 takes the extra turn"
    );
}

#[test]
fn trouble_in_pairs_skips_an_opponents_extra_turn() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::TroubleInPairs, P1),
        (P2, 2),
        "P1's extra turn is skipped and P2's natural turn begins"
    );
}

#[test]
fn stranglehold_skips_an_opponents_extra_turn() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::Stranglehold, P1),
        (P2, 2),
        "P1's extra turn is skipped and P2's natural turn begins"
    );
}

#[test]
fn ugins_nexus_skips_every_players_extra_turn() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::UginsNexus, P0),
        (P1, 2),
        "\"a player\" includes the controller, so P1's natural turn begins"
    );
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::UginsNexus, P1),
        (P2, 2)
    );
}

#[test]
fn hourglass_pendant_skips_every_players_extra_turn() {
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::HourglassPendant, P0),
        (P1, 2),
        "\"a player\" includes the controller, so P1's natural turn begins"
    );
    assert_eq!(
        next_turn_after_self_time_warp(Skipper::HourglassPendant, P1),
        (P2, 2)
    );
}

#[test]
fn turn_order_preview_keeps_the_controllers_own_extra_turn() {
    for skipper in [Skipper::Stranglehold, Skipper::TroubleInPairs] {
        assert_eq!(projection_after_self_time_warp(skipper, P0), [P0, P0, P1]);
        assert_eq!(projection_after_self_time_warp(skipper, P1), [P1, P2, P0]);
    }
    for skipper in [Skipper::UginsNexus, Skipper::HourglassPendant] {
        assert_eq!(projection_after_self_time_warp(skipper, P0), [P0, P1, P2]);
    }
}

/// CR 514.2: Word of Seizing's control ends at cleanup, before the extra turn
/// would begin, so Stranglehold is P0's again when it is checked.
#[test]
fn temporary_control_of_stranglehold_ends_before_the_extra_turn() {
    let (mut runner, stranglehold, time_warp, seizing) = board(Skipper::Stranglehold, P1, true);
    let cast_turn = runner.state().turn_number;
    cast_time_warp(&mut runner, time_warp, P1);
    runner
        .cast(seizing.expect("Word of Seizing is in hand"))
        .target_object(stranglehold)
        .resolve();
    assert_eq!(runner.state().objects[&stranglehold].controller, P1);

    assert_eq!(projected_turn_order(runner.state(), 3), [P1, P2, P0]);

    pass_into_next_turn(&mut runner, cast_turn);
    assert_eq!(runner.state().objects[&stranglehold].controller, P0);
    assert!(runner.state().extra_turns.is_empty());
    assert_eq!(
        (
            runner.state().active_player,
            runner.state().turn_number - cast_turn
        ),
        (P2, 2)
    );
}

/// CR 514.2: control "until the end of your next turn" (Stilt-Man, Towering
/// Terror's duration, installed directly here) lasts through the taker's first extra turn and ends at its cleanup,
/// so Stranglehold is P0's again when the second would begin.
#[test]
fn turn_order_preview_ends_borrowed_control_after_the_takers_next_turn() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P1, &["Opp A", "Opp B", "Opp C"]);
    scenario.with_library_top(P2, &["Far A", "Far B", "Far C"]);
    let stranglehold = scenario
        .add_enchantment_from_oracle(P0, "Stranglehold", STRANGLEHOLD)
        .id();
    let time_stretch = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Time Stretch",
            false,
            "Target player takes two extra turns after this one.",
        )
        .id();
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    let cast_turn = state.turn_number;
    runner.state_mut().add_transient_continuous_effect(
        stranglehold,
        P1,
        Duration::UntilEndOfNextTurnOf {
            player: PlayerScope::Controller,
        },
        TargetFilter::SpecificObject { id: stranglehold },
        vec![ContinuousModification::ChangeController],
        None,
    );
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&stranglehold].controller, P1);
    runner.cast(time_stretch).target_player(P1).resolve();
    let recipients: Vec<_> = runner
        .state()
        .extra_turns
        .iter()
        .map(|turn| turn.player)
        .collect();
    assert_eq!(recipients, [P1, P1]);

    assert_eq!(projected_turn_order(runner.state(), 3), [P1, P1, P2]);

    pass_into_next_turn(&mut runner, cast_turn);
    assert_eq!(runner.state().active_player, P1);
    pass_into_next_turn(&mut runner, cast_turn + 1);
    assert_eq!(runner.state().objects[&stranglehold].controller, P0);
    assert_eq!(runner.state().active_player, P2);
}

/// CR 613.1f + CR 514.2: Ugin's Nexus with no abilities until end of turn skips
/// nothing now, but has its skip back before the extra turn would begin. The
/// loss is installed directly; in a game, Karn, Silver Golem makes the Nexus a
/// creature until end of turn while Humility is on the battlefield.
#[test]
fn turn_order_preview_restores_ugins_nexus_abilities_before_the_extra_turn() {
    let (mut runner, nexus, time_warp, _) = board(Skipper::UginsNexus, P0, false);
    let cast_turn = runner.state().turn_number;
    cast_time_warp(&mut runner, time_warp, P0);
    let has_skip = |runner: &GameRunner| {
        runner.state().objects[&nexus]
            .replacement_definitions
            .iter_all()
            .any(|d| d.event == ReplacementEvent::BeginTurn)
    };
    assert!(has_skip(&runner));
    runner.state_mut().add_transient_continuous_effect(
        nexus,
        P0,
        Duration::UntilEndOfTurn,
        TargetFilter::SpecificObject { id: nexus },
        vec![ContinuousModification::RemoveAllAbilities],
        None,
    );
    engine::game::layers::flush_layers(runner.state_mut());
    // Reach-guard: the Nexus really has no begin-turn replacement right now.
    assert!(!has_skip(&runner));

    assert_eq!(projected_turn_order(runner.state(), 3), [P0, P1, P2]);

    pass_into_next_turn(&mut runner, cast_turn);
    assert!(has_skip(&runner));
    assert!(runner.state().extra_turns.is_empty());
    assert_eq!(
        (
            runner.state().active_player,
            runner.state().turn_number - cast_turn
        ),
        (P1, 2)
    );
}

/// CR 500.4: Ugin's Nexus with no abilities until its controller's next upkeep
/// skips nothing when the first extra turn begins, but has its skip back by the
/// second. The loss is installed directly; in a game, Xenic Poltergeist makes
/// the Nexus a creature for that long while Humility is on the battlefield.
#[test]
fn turn_order_preview_restores_ugins_nexus_abilities_at_the_next_upkeep() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Lib A", "Lib B", "Lib C"]);
    scenario.with_library_top(P1, &["Opp A", "Opp B", "Opp C"]);
    let nexus = scenario
        .add_artifact_from_oracle(P0, "Ugin's Nexus", UGINS_NEXUS)
        .id();
    let time_stretch = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Time Stretch",
            false,
            "Target player takes two extra turns after this one.",
        )
        .id();
    let mut runner = scenario.build();
    let cast_turn = runner.state().turn_number;
    runner.cast(time_stretch).target_player(P0).resolve();
    let recipients: Vec<_> = runner
        .state()
        .extra_turns
        .iter()
        .map(|turn| turn.player)
        .collect();
    assert_eq!(recipients, [P0, P0]);
    runner.state_mut().add_transient_continuous_effect(
        nexus,
        P0,
        Duration::UntilNextStepOf {
            step: Phase::Upkeep,
            player: PlayerScope::Controller,
        },
        TargetFilter::SpecificObject { id: nexus },
        vec![ContinuousModification::RemoveAllAbilities],
        None,
    );
    engine::game::layers::flush_layers(runner.state_mut());
    let has_skip = |runner: &GameRunner| {
        runner.state().objects[&nexus]
            .replacement_definitions
            .iter_all()
            .any(|d| d.event == ReplacementEvent::BeginTurn)
    };
    // Reach-guard: the Nexus really has no begin-turn replacement right now.
    assert!(!has_skip(&runner));

    assert_eq!(projected_turn_order(runner.state(), 3), [P0, P0, P1]);

    // The same board before this turn's upkeep: the Nexus is back before even
    // the first extra turn.
    let mut before_upkeep = runner.state().clone();
    before_upkeep.phase = Phase::Untap;
    assert_eq!(projected_turn_order(&before_upkeep, 3), [P0, P1, P2]);

    pass_into_next_turn(&mut runner, cast_turn);
    assert_eq!(runner.state().active_player, P0);
    pass_into_next_turn(&mut runner, cast_turn + 1);
    assert!(has_skip(&runner));
    assert!(runner.state().extra_turns.is_empty());
    assert_eq!(
        (
            runner.state().active_player,
            runner.state().turn_number - cast_turn
        ),
        (P1, 3)
    );
}

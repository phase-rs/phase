//! Misparse root cause 25 ("wrong / dropped effect duration"): the duration
//! grammar's step-deadline family only recognized two hardcoded phrasings
//! ("your next end step", "the next end step"), so every other
//! "until \[the beginning of\] <possessor> next <step>" phrase fell through
//! `oracle_nom::duration::parse_duration` and its clause lost the duration.
//!
//! Two distinct harms shipped from that one gap:
//!
//!   * **Orcish Farmer** — "{T}: Target land becomes a Swamp until its
//!     controller's next untap step." The trailing clause never matched, so
//!     `strip_trailing_duration` returned no duration and the type change was
//!     stamped `Duration::Permanent` (CR 611.2a's no-stated-duration default).
//!     The card looked fully supported — no `Effect::Unimplemented`, no parse
//!     warning — while permanently turning an opponent's land into a Swamp.
//!   * **"until your next upkeep"** (Xenic Poltergeist, Erhnam Djinn, Gabriel
//!     Angelfire, Cycle of Life, Spatial Binding, plus Elkin Bottle / Grinning
//!     Totem's "until the beginning of your next upkeep" spelling) — the clause
//!     lowered to `Effect::Unimplemented` and nothing happened at all.
//!
//! Coverage honesty: recognizing the duration does not by itself make all of
//! those cards supported. Some carry a second, independent gap in the same
//! clause: Cycle of Life's "you cast this turn" is dropped, and Spatial
//! Binding's "can't phase out" lowers to `Effect::unimplemented`. Only the
//! duration axis is claimed here.
//!
//! The fix factors the production into its two real axes (possessor →
//! `PlayerScope`, step → `Phase`) and maps every pair onto the existing
//! `Duration::UntilNextStepOf` variant. No new engine variant is introduced,
//! and each emitted pair has a runtime expiry authority implementing CR 500.4
//! ("as a step or phase begins, if there are effects that last until that step
//! or phase, those effects expire"): `layers::prune_controller_untap_step_effects`
//! (CR 502.3), the new `layers::prune_until_next_upkeep_effects` (CR 503.1), and
//! `layers::prune_until_next_end_step_effects` (CR 513.1).
//!
//! The tests drive the real activate/cast → target → resolve pipeline and then
//! the real turn machinery (`turns::auto_advance`).
//!
//! CR 800.4m: a player who has left reaches no more upkeeps, so their "until your
//! next upkeep" ends when that turn would have begun. The Xenic Poltergeist tests
//! hold the engine to that.
//!
//! The one-step untap/upkeep boundary itself is pinned by the `layers.rs` unit
//! tests (`until_next_upkeep_effect_survives_untap_and_expires_at_controllers_upkeep`)
//! rather than here, because no player receives priority during the untap step
//! (CR 502.4), so no runtime observation point exists between it and upkeep.

use engine::game::keywords::has_keyword;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingPermission, Duration};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

/// Drive the real turn machinery until `phase` is reached, answering the combat
/// turn-based-action prompts with "no attackers / no blockers" so a creature on
/// the battlefield cannot stall the advance. Mirrors
/// `charging_cinderhorn_issue_2868.rs::advance_to_end_step`; `GameRunner::advance_to_phase`
/// cannot be used here because it stops on any non-priority prompt.
fn drive_to(runner: &mut GameRunner, phase: Phase, min_turn: u32) {
    for _ in 0..400 {
        if runner.state().phase == phase && runner.state().turn_number >= min_turn {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority while advancing");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner
                    .act(GameAction::DeclareAttackers {
                        attacks: vec![],
                        bands: vec![],
                    })
                    .expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .act(GameAction::DeclareBlockers {
                        assignments: vec![],
                    })
                    .expect("declare no blockers");
            }
            other => panic!(
                "unexpected prompt advancing to {phase:?}: {other:?} (phase={:?}, turn={})",
                runner.state().phase,
                runner.state().turn_number
            ),
        }
    }
    panic!("never reached {phase:?} on turn >= {min_turn}");
}

/// True iff `id` currently has `keyword` after a fresh layer evaluation —
/// the same helper idiom the suite uses in
/// `angelic_field_marshal_lieutenant_2885.rs`.
fn has_kw(runner: &mut GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    has_keyword(&runner.state().objects[&id], keyword)
}

/// Land subtypes of `id` after a fresh layer evaluation (CR 613.1d layer 4).
fn land_subtypes(runner: &mut GameRunner, id: ObjectId) -> Vec<String> {
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());
    runner.state().objects[&id].card_types.subtypes.clone()
}

/// Orcish Farmer, verbatim.
const ORCISH_FARMER: &str =
    "{T}: Target land becomes a Swamp until its controller's next untap step.";
/// Gabriel Angelfire's flying mode, isolated as a one-shot instant so a single
/// clause exercises the same duration arm its upkeep trigger reaches. (The same
/// isolation precedent the suite uses in
/// `arcum_weathervane_supertype_removal.rs`.)
const GAINS_FLYING_UNTIL_YOUR_NEXT_UPKEEP: &str =
    "Target creature gains flying until your next upkeep.";
/// Elkin Bottle, verbatim (the "the beginning of" spelling of the same
/// deadline). Placed on a creature body so the activated ability is reachable
/// without a separate artifact fixture; the clause parse is body-independent.
const ELKIN_BOTTLE: &str = "{3}, {T}: Exile the top card of your library. Until the beginning of your next upkeep, you may play that card.";

/// CR 502.3 + CR 305.7: the Swamp change must wear off at the untap step of the
/// LAND'S controller — not never (the `Permanent` misparse) and not at end of
/// turn.
#[test]
fn orcish_farmer_swamp_change_expires_at_the_lands_controllers_untap_step() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let farmer = scenario
        .add_creature_from_oracle(P0, "Orcish Farmer", 1, 1, ORCISH_FARMER)
        .id();
    // The opponent's basic Forest is the target, so "its controller" is P1 while
    // the resolving ability's controller is P0 — the two are deliberately
    // different players.
    let forest = scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = scenario.build();

    assert!(
        land_subtypes(&mut runner, forest)
            .iter()
            .any(|i| i == "Forest"),
        "precondition: the targeted land starts as a Forest"
    );

    let waiting = {
        let outcome = runner
            .activate(farmer, 0)
            .target_objects(&[forest])
            .resolve();
        format!("{:?}", outcome.state().waiting_for)
    };
    let subtypes = land_subtypes(&mut runner, forest);
    assert!(
        subtypes.iter().any(|i| i == "Swamp") && !subtypes.iter().any(|i| i == "Forest"),
        "CR 305.7: setting a land's basic type replaces its other land types; \
         got subtypes={subtypes:?} waiting_for={waiting}",
    );

    // Still a Swamp at P0's end step: the deadline is a step on a LATER turn,
    // so an `UntilEndOfTurn` mapping would already be wrong here.
    let farmer_turn = runner.state().turn_number;
    drive_to(&mut runner, Phase::End, farmer_turn);
    let subtypes = land_subtypes(&mut runner, forest);
    assert!(
        subtypes.iter().any(|i| i == "Swamp"),
        "the change must outlive the turn it was created on; subtypes={subtypes:?}",
    );

    // P1's turn begins: their untap step runs, and the deadline is reached.
    // Observed at P1's upkeep, the first priority window after that untap step
    // (CR 502.4 gives none inside it).
    drive_to(&mut runner, Phase::Upkeep, farmer_turn + 1);
    assert_eq!(
        runner.state().active_player,
        P1,
        "the observation point must be the LAND controller's turn"
    );
    let subtypes = land_subtypes(&mut runner, forest);
    assert!(
        subtypes.iter().any(|i| i == "Forest") && !subtypes.iter().any(|i| i == "Swamp"),
        "the Swamp change must expire at its controller's next untap step \
         (CR 502.3); still a Swamp means the duration was dropped and stamped \
         Permanent. subtypes={subtypes:?}",
    );
}

/// CR 500.4 + CR 503.1: the same deadline on a *casting permission* rather than
/// a continuous effect. Elkin Bottle lowers its clause to
/// `CastingPermission::PlayFromExile { duration: UntilNextStepOf { Upkeep, .. } }`,
/// which `prune_until_next_upkeep_effects` does not touch — that half of the
/// deadline is owned by `prune_upkeep_step_casting_permissions`. Without it the
/// exiled card stays playable forever.
#[test]
fn elkin_bottle_play_permission_expires_at_the_controllers_next_upkeep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest", "Forest"]);
    let bottle = scenario
        .add_creature_from_oracle(P0, "Elkin Bottle", 1, 1, ELKIN_BOTTLE)
        .id();
    // Three untapped lands to pay the ability's {3}.
    let lands: Vec<_> = (0..3)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Green))
        .collect();
    let mut runner = scenario.build();

    let waiting = {
        let outcome = runner.activate(bottle, 0).pay_with(&lands).resolve();
        format!("{:?}", outcome.state().waiting_for)
    };
    let granted = |runner: &GameRunner| {
        runner
            .state()
            .objects
            .values()
            .filter(|o| {
                o.casting_permissions.iter().any(|p| {
                    matches!(
                        p,
                        CastingPermission::PlayFromExile {
                            duration: Duration::UntilNextStepOf {
                                step: Phase::Upkeep,
                                ..
                            },
                            ..
                        }
                    )
                })
            })
            .count()
    };
    assert_eq!(
        granted(&runner),
        1,
        "the exiled card must carry an upkeep-scoped play permission — on main \
         the clause lowered to Effect::Unimplemented. waiting_for={waiting}",
    );

    // The opponent's upkeep is not the grantee's upkeep (CR 109.5).
    let cast_turn = runner.state().turn_number;
    drive_to(&mut runner, Phase::Upkeep, cast_turn + 1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(
        granted(&runner),
        1,
        "the permission must survive an OPPONENT's upkeep"
    );

    drive_to(&mut runner, Phase::Upkeep, cast_turn + 2);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(
        granted(&runner),
        0,
        "the play permission must expire as its grantee's upkeep step begins \
         (CR 500.4 + CR 503.1); still granted means nothing prunes the \
         casting-permission half of the deadline"
    );
}

/// CR 503.1: an "until your next upkeep" grant must be created at all (it was
/// `Effect::Unimplemented` before), must survive the intervening opponent turn,
/// and must expire when its CONTROLLER's upkeep step begins.
#[test]
fn until_your_next_upkeep_grant_survives_the_opponents_turn_and_expires_at_your_upkeep() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // The deadline is two turns out, so both players take a draw step; stock
    // their libraries so nobody decks out (CR 704.5b) before the observation
    // point.
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest", "Forest"]);
    let grantee = scenario.add_creature(P0, "Grantee", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Angelfire Flying Mode",
            true,
            GAINS_FLYING_UNTIL_YOUR_NEXT_UPKEEP,
        )
        .id();
    let mut runner = scenario.build();

    let waiting = {
        let outcome = runner.cast(spell).target_objects(&[grantee]).resolve();
        format!("{:?}", outcome.state().waiting_for)
    };
    assert!(
        has_kw(&mut runner, grantee, &Keyword::Flying),
        "the grant must happen at all — on main the clause lowered to \
         Effect::Unimplemented and nothing was granted. waiting_for={waiting}",
    );

    // The opponent's upkeep is NOT "your next upkeep" (CR 109.5): a
    // Controller-scoped deadline must not expire there.
    let cast_turn = runner.state().turn_number;
    drive_to(&mut runner, Phase::Upkeep, cast_turn + 1);
    assert_eq!(
        runner.state().active_player,
        P1,
        "expected the opponent's turn, at phase {:?}",
        runner.state().phase
    );
    assert!(
        has_kw(&mut runner, grantee, &Keyword::Flying),
        "a Controller-scoped upkeep deadline must survive an OPPONENT's upkeep"
    );

    // Back around to P0's upkeep: the deadline is reached.
    drive_to(&mut runner, Phase::Upkeep, cast_turn + 2);
    assert_eq!(
        runner.state().active_player,
        P0,
        "expected the grant controller's own next turn"
    );
    assert!(
        !has_kw(&mut runner, grantee, &Keyword::Flying),
        "the grant must expire as its controller's upkeep step begins \
         (CR 500.4 + CR 503.1); still flying means nothing prunes \
         UntilNextStepOf {{ step: Upkeep }}"
    );
}

const P2: PlayerId = PlayerId(2);

const XENIC_POLTERGEIST: &str = "{T}: Until your next upkeep, target noncreature artifact becomes an artifact creature with power and toughness each equal to its mana value.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

/// A three-player game in P0's main phase, with `owner`'s Xenic Poltergeist and P2's Sol Ring.
fn poltergeist_and_ring(owner: PlayerId) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 4]);
    }
    let poltergeist = scenario
        .add_creature_from_oracle(owner, "Xenic Poltergeist", 1, 1, XENIC_POLTERGEIST)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
        .id();
    let ring = scenario
        .add_artifact_from_oracle(P2, "Sol Ring", "{T}: Add {C}{C}.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}"))
        .id();
    (scenario, poltergeist, ring)
}

/// Sol Ring's power and toughness while it is a creature. Reads the state as the engine left it: an
/// effect that ended without the layers being reapplied would still show here.
fn animation(runner: &GameRunner, ring: ObjectId) -> Option<(Option<i32>, Option<i32>)> {
    let ring = &runner.state().objects[&ring];
    assert!(ring.card_types.core_types.contains(&CoreType::Artifact));
    ring.card_types
        .core_types
        .contains(&CoreType::Creature)
        .then_some((ring.power(Reader::Outside), ring.toughness(Reader::Outside)))
}

/// Mana value 1, where Xenic Poltergeist's is 3.
const ANIMATED: Option<(Option<i32>, Option<i32>)> = Some((Some(1), Some(1)));

/// CR 800.4m: P1 activates in P0's turn and concedes. The Ring stays a creature until P1's turn
/// would have begun, which is as P2's begins.
#[test]
fn xenic_poltergeists_animation_ends_where_its_departed_activators_turn_would_begin() {
    let (scenario, poltergeist, ring) = poltergeist_and_ring(P1);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    );
    assert_eq!(animation(&runner, ring), None);
    runner
        .activate(poltergeist, 0)
        .target_object(ring)
        .resolve();
    assert_eq!(animation(&runner, ring), ANIMATED);

    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert_eq!(animation(&runner, ring), ANIMATED);
    drive_to(&mut runner, Phase::End, turn);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(animation(&runner, ring), ANIMATED);

    drive_to(&mut runner, Phase::Upkeep, turn + 1);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(animation(&runner, ring), None);
}

/// P0 takes P1's Poltergeist with Act of Treason and animates P2's Ring, so the effect's controller,
/// its source's owner and the Ring's controller are three players. Then `leaver` concedes.
fn animate_with_a_stolen_poltergeist(leaver: PlayerId) -> (GameRunner, ObjectId, u32) {
    let (mut scenario, poltergeist, ring) = poltergeist_and_ring(P1);
    let red = ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]);
    scenario.with_mana_pool(P0, vec![red; 3]);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
        .id();
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;
    runner.cast(treason).target_object(poltergeist).resolve();
    assert_eq!(runner.state().objects[&poltergeist].controller, P0);
    runner
        .activate(poltergeist, 0)
        .target_object(ring)
        .resolve();
    assert_eq!(animation(&runner, ring), ANIMATED);
    runner
        .act(GameAction::Concede { player_id: leaver })
        .unwrap();
    assert_eq!(animation(&runner, ring), ANIMATED);
    (runner, ring, turn)
}

/// CR 800.4m: the active player who leaves has begun this turn already, so the effect waits for the
/// next one: it outlasts both other players' turns, though its source is back with P1.
#[test]
fn xenic_poltergeists_animation_lasts_a_full_round_when_its_activator_leaves_in_their_own_turn() {
    let (mut runner, ring, turn) = animate_with_a_stolen_poltergeist(P0);
    for (later, player) in [(1, P1), (2, P2)] {
        drive_to(&mut runner, Phase::Upkeep, turn + later);
        assert_eq!(runner.state().active_player, player);
        assert_eq!(animation(&runner, ring), ANIMATED);
    }
    drive_to(&mut runner, Phase::Upkeep, turn + 3);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(animation(&runner, ring), None);
}

/// CR 109.5: "your" is the activator. The turn of the Poltergeist's departed owner passes without
/// ending the effect, which still ends at P0's upkeep.
#[test]
fn xenic_poltergeists_animation_outlasts_its_departed_owner() {
    let (mut runner, ring, turn) = animate_with_a_stolen_poltergeist(P1);
    drive_to(&mut runner, Phase::Upkeep, turn + 1);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(animation(&runner, ring), ANIMATED);
    drive_to(&mut runner, Phase::Upkeep, turn + 2);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(animation(&runner, ring), None);
}

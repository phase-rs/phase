//! Runtime witnesses for the `wrong_duration` census rows whose printed text binds an
//! effect to an opponent's "**their next turn**" when that opponent opts in or accepts: the
//! opt-in attack ban (Zagorka, Mother of Sanctum) and the damage-triggered attack ban
//! (Willie Lumpkin, Postman).
//!
//! The census read the parsed duration as the *creating controller's* next turn. At runtime
//! the window belongs to the restricted player: the restriction snapshots that player and the
//! pre-armed `UntilEndOfNextTurnOf` marker is converted to `EndOfTurn` at the start of that
//! player's own turn — their team's turn in a shared-team-turn format — in
//! `game/turns.rs::begin_next_turn`, then pruned at their cleanup. Every
//! witness below therefore measures two windows of the same effect:
//!
//! 1. the restricted player's next turn — the effect is in force;
//! 2. that player's following turn — the effect has expired.
//!
//! Every released face is the printed card loaded through `add_real_card`, and its full
//! printed Oracle text is asserted against the database face before any behavior is measured
//! ([`card`]), so a paraphrased or drifted face fails first. Support cards are printed too;
//! only the library fillers are synthetic no-rules cards.
//!
//! Every prompt is asserted and answered explicitly: optional effects are matched on their
//! seat and source (both Zagorka seats answer in their own name), and every negative
//! assertion is paired with a positive control (the declined opt-in, the unaffected seat, or
//! the following turn).

use engine::game::combat::{declare_attackers, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    GameRestriction, ProhibitedActivity, RestrictionExpiry, RestrictionPlayerScope,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// A printed card and the Oracle text the test relies on.
#[derive(Clone, Copy)]
struct Printed {
    name: &'static str,
    oracle: &'static str,
}

const ZAGORKA: Printed = Printed {
    name: "Zagorka, Mother of Sanctum",
    oracle: "Vigilance, trample\nAt the beginning of your end step, each player may create a tapped land token named Sanctum with \"{T}: Add one mana of any color.\" Each opponent who does can't attack you during their next turn.",
};
const WILLIE_LUMPKIN: Printed = Printed {
    name: "Willie Lumpkin, Postman",
    oracle: "Willie Lumpkin can't be blocked.\nWhenever Willie Lumpkin deals combat damage to an opponent, you draw a card and that player may draw a card. If they do, that player can't attack you or permanents you control during their next turn.",
};

/// Places a printed card after checking its database face carries the Oracle text the test
/// relies on. `add_real_card` panics if the face is absent from the fixture.
fn card(s: &mut GameScenario, player: PlayerId, printed: Printed, zone: Zone) -> ObjectId {
    let face = db()
        .get_face_by_name(printed.name)
        .unwrap_or_else(|| panic!("{} missing from the fixture", printed.name));
    assert_eq!(
        face.oracle_text.as_deref(),
        Some(printed.oracle),
        "{} Oracle text",
        printed.name
    );
    s.add_real_card(player, printed.name, zone, db())
}

/// Places a printed support card whose text the test does not quote (a vanilla creature or a
/// basic planeswalker).
fn plain(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, db())
}

/// Stasis (CR 614.10a): every player skips their untap step; at its controller's
/// upkeep it is sacrificed unless {U} is paid.
fn stasis(s: &mut GameScenario, controller: PlayerId) -> ObjectId {
    plain(s, controller, "Stasis", Zone::Battlefield)
}

/// Pool mana for every printed cost used below, so a cast pays exactly its printed cost.
fn pool() -> Vec<ManaUnit> {
    let mut kinds = Vec::new();
    for kind in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        kinds.extend([kind; 6]);
    }
    kinds.extend([ManaType::Colorless; 4]);
    kinds
        .into_iter()
        .enumerate()
        .map(|(i, kind)| ManaUnit::new(kind, ObjectId(9900 + i as u64), false, vec![]))
        .collect()
}

/// Two players, P0 acting in the precombat main phase with `pool()`.
fn table() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool());
    scenario
}

/// Two-Headed Giant: P0/P1 are team A (representative P0), P2/P3 are team B
/// (representative P2), P0 acting in the precombat main phase with `pool()`.
fn two_headed_giant_table() -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool());
    stock_seats(&mut scenario, &[P0, P1, P2, P3]);
    scenario
}

/// Textless library filler for each seat. The 2HG walk crosses several team turns; with
/// empty libraries a player would lose by drawing from an empty library.
fn stock_seats(s: &mut GameScenario, seats: &[PlayerId]) {
    for &seat in seats {
        s.with_library_top(
            seat,
            &[
                "Filler 1", "Filler 2", "Filler 3", "Filler 4", "Filler 5", "Filler 6", "Filler 7",
                "Filler 8",
            ],
        );
    }
}

/// Textless library fillers for both players. The turn walks cross several draw steps; with
/// empty libraries a player would lose by drawing from an empty library.
fn stock(s: &mut GameScenario) {
    s.with_library_top(
        P0,
        &[
            "P0 filler 1",
            "P0 filler 2",
            "P0 filler 3",
            "P0 filler 4",
            "P0 filler 5",
            "P0 filler 6",
            "P0 filler 7",
            "P0 filler 8",
        ],
    );
    s.with_library_top(
        P1,
        &[
            "P1 filler 1",
            "P1 filler 2",
            "P1 filler 3",
            "P1 filler 4",
            "P1 filler 5",
            "P1 filler 6",
            "P1 filler 7",
            "P1 filler 8",
        ],
    );
}

fn life_of(r: &GameRunner, player: PlayerId) -> i32 {
    r.state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.life)
        .expect("player exists")
}

fn hand_len(r: &GameRunner, player: PlayerId) -> usize {
    r.state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.hand.len())
        .expect("player exists")
}

/// Pass priority until the stack is empty and priority returns, handling only trigger
/// ordering. A target or optional prompt here would itself be a defect.
fn settle(r: &mut GameRunner, what: &str) {
    for _ in 0..40 {
        match r.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .unwrap_or_else(|err| panic!("{what}: ordering triggers: {err:?}"));
            }
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                r.pass_holding_team()
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    panic!("{what}: the stack did not settle");
}

/// Drive the engine with default answers (no attacks, no blocks, pass priority) until it
/// reaches `phase` holding priority with an empty stack.
///
/// During a walk the optional-effect default is DECLINE: the measured prompt of every witness
/// is answered before its first walk, and any later repeat (Zagorka's end-step trigger on a
/// later turn) must not install a second effect under test.
fn drive_to_priority(r: &mut GameRunner, phase: Phase, what: &str) {
    for _ in 0..400 {
        if r.state().phase == phase
            && r.state().stack.is_empty()
            && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.pass_holding_team()
                .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            continue;
        }
        let action = match r.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::AssignCombatDamage {
                total_damage,
                ref blockers,
                ..
            } => GameAction::AssignCombatDamage {
                mode: Default::default(),
                assignments: vec![(blockers[0].blocker_id, total_damage)],
                trample_damage: 0,
                controller_damage: 0,
            },
            WaitingFor::AbilityModeChoice { ref modal, .. } if modal.min_choices == 0 => {
                GameAction::SelectModes { indices: vec![] }
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            ref other => panic!(
                "{what}: unexpected prompt {other:?} in {:?} (turn {})",
                r.state().phase,
                r.state().turn_number
            ),
        };
        r.act(action)
            .unwrap_or_else(|err| panic!("{what}: {err:?}"));
    }
    panic!("{what}: never reached {phase:?}");
}

/// Drive to the first moment `phase` is current, stopping BEFORE any prompt raised in that
/// phase is answered. Used only to park at the beginning of an end step, where the measured
/// optional trigger must be answered by the witness, not by a walk default.
fn drive_to_phase_boundary(r: &mut GameRunner, phase: Phase, what: &str) {
    for _ in 0..400 {
        if r.state().phase == phase {
            return;
        }
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.pass_holding_team()
                .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            continue;
        }
        let action = match r.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::OrderTriggers { ref triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            ref other => panic!(
                "{what}: unexpected prompt {other:?} in {:?} (turn {})",
                r.state().phase,
                r.state().turn_number
            ),
        };
        r.act(action)
            .unwrap_or_else(|err| panic!("{what}: {err:?}"));
    }
    panic!("{what}: never reached {phase:?}");
}

/// Advance to `player`'s next precombat main. The first priority window after an untap step
/// is that turn's upkeep, and reaching a main from there crosses the intervening draw step, so
/// the walk goes End -> Upkeep -> PreCombatMain instead of asking for the untap step directly.
fn advance_to_player_main(r: &mut GameRunner, player: PlayerId, what: &str) {
    for _ in 0..8 {
        drive_to_priority(r, Phase::End, what);
        drive_to_priority(r, Phase::Upkeep, what);
        drive_to_priority(r, Phase::PreCombatMain, what);
        if r.state().active_player == player {
            assert_eq!(
                r.state().phase,
                Phase::PreCombatMain,
                "{what}: reaches {player:?}'s precombat main"
            );
            return;
        }
    }
    panic!("{what}: never reached {player:?}'s precombat main");
}

/// [`drive_to_priority`] for a turn whose upkeep raises Stasis's "pay {U} or
/// sacrifice" poll: `payer`'s unless-payment is declined explicitly.
fn drive_to_priority_declining_unless(
    r: &mut GameRunner,
    phase: Phase,
    payer: PlayerId,
    what: &str,
) {
    for _ in 0..400 {
        if r.state().phase == phase
            && r.state().stack.is_empty()
            && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        if matches!(r.state().waiting_for, WaitingFor::Priority { .. }) {
            r.pass_holding_team()
                .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            continue;
        }
        let action = match r.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::AssignCombatDamage {
                total_damage,
                ref blockers,
                ..
            } => GameAction::AssignCombatDamage {
                mode: Default::default(),
                assignments: vec![(blockers[0].blocker_id, total_damage)],
                trample_damage: 0,
                controller_damage: 0,
            },
            WaitingFor::AbilityModeChoice { ref modal, .. } if modal.min_choices == 0 => {
                GameAction::SelectModes { indices: vec![] }
            }
            WaitingFor::ChooseDrawStepOrder { ref candidates, .. } => {
                GameAction::ChooseDrawStepPlayer {
                    player: candidates[0],
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::UnlessPayment { player, .. } => {
                assert_eq!(
                    player, payer,
                    "{what}: the unless-payment poll belongs to {payer:?}"
                );
                GameAction::PayUnlessCost { pay: false }
            }
            ref other => panic!(
                "{what}: unexpected prompt {other:?} in {:?} (turn {})",
                r.state().phase,
                r.state().turn_number
            ),
        };
        r.act(action)
            .unwrap_or_else(|err| panic!("{what}: {err:?}"));
    }
    panic!("{what}: never reached {phase:?}");
}

/// [`advance_to_player_main`] that declines Stasis's upkeep `{U}` poll.
fn advance_to_player_main_declining_unless(r: &mut GameRunner, player: PlayerId, what: &str) {
    for _ in 0..8 {
        drive_to_priority_declining_unless(r, Phase::End, player, what);
        drive_to_priority_declining_unless(r, Phase::Upkeep, player, what);
        drive_to_priority_declining_unless(r, Phase::PreCombatMain, player, what);
        if r.state().active_player == player {
            assert_eq!(
                r.state().phase,
                Phase::PreCombatMain,
                "{what}: reaches {player:?}'s precombat main"
            );
            return;
        }
    }
    panic!("{what}: never reached {player:?}'s precombat main");
}

/// The attack-restriction legality probe on a state clone: can `player`'s `attacker` be
/// declared against `target`? This runs the same production validator as the declare-attackers
/// submission and leaves the runner untouched.
fn attack_legal(
    r: &GameRunner,
    player: PlayerId,
    attacker: ObjectId,
    target: AttackTarget,
) -> bool {
    let mut state = r.state().clone();
    state.active_player = player;
    let mut events = Vec::new();
    declare_attackers(&mut state, &[(attacker, target)], &mut events).is_ok()
}

fn expect_declare_prompt(r: &GameRunner, player: PlayerId, what: &str) {
    match &r.state().waiting_for {
        WaitingFor::DeclareAttackers { player: active, .. } => {
            assert_eq!(*active, player, "{what}: {player:?} declares attackers")
        }
        other => panic!("{what}: expected the declare-attackers prompt, got {other:?}"),
    }
}

/// After an attack has been declared, reach the declare-blockers decision, decline every
/// block that is on offer, and then drive combat damage. The blocker prompt is surfaced only
/// after priority passes out of the declare-attackers step, and the engine auto-submits it
/// when no blocker can legally block, so this walks priority up to that seam first.
///
/// Stops wherever the first post-damage prompt opens (a damage trigger, for Willie), so the
/// caller asserts the life delta and then answers that prompt itself.
fn combat_without_blocks(r: &mut GameRunner, what: &str) -> Outcome {
    for _ in 0..40 {
        match r.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                r.declare_blockers(&[])
                    .unwrap_or_else(|err| panic!("{what}: declare no blockers: {err:?}"));
                break;
            }
            WaitingFor::Priority { .. }
                if matches!(
                    r.state().phase,
                    Phase::DeclareBlockers
                        | Phase::CombatDamage
                        | Phase::EndCombat
                        | Phase::PostCombatMain
                ) =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                r.pass_holding_team()
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .unwrap_or_else(|err| panic!("{what}: ordering triggers: {err:?}"));
            }
            other => panic!("{what}: expected a combat window, got {other:?}"),
        }
    }
    r.combat_damage()
}

/// The seat each live `ProhibitActivity { Attack }` restriction is keyed to and its
/// expiry. The restriction is seat-specific (`SpecificPlayer`), so a shared-team turn
/// must show the restricted seat, not the side's representative.
fn prohibition_expiries(r: &GameRunner) -> Vec<(PlayerId, RestrictionExpiry)> {
    r.state()
        .restrictions
        .iter()
        .filter_map(|restriction| match restriction {
            GameRestriction::ProhibitActivity {
                activity: ProhibitedActivity::Attack { .. },
                affected_players: RestrictionPlayerScope::SpecificPlayer(player),
                expiry,
                ..
            } => Some((*player, expiry.clone())),
            _ => None,
        })
        .collect()
}

/// Number of live `ProhibitActivity { Attack }` restrictions (Willie's accepted draw).
fn attack_prohibitions(r: &GameRunner) -> usize {
    r.state()
        .restrictions
        .iter()
        .filter(|restriction| {
            matches!(
                restriction,
                GameRestriction::ProhibitActivity {
                    activity: ProhibitedActivity::Attack { .. },
                    ..
                }
            )
        })
        .count()
}

/// The Sanctum tokens a player controls.
fn sanctums_of(r: &GameRunner, player: PlayerId) -> Vec<ObjectId> {
    let mut ids: Vec<ObjectId> = r
        .state()
        .objects
        .values()
        .filter(|object| {
            object.is_token
                && object.zone == Zone::Battlefield
                && object.name == "Sanctum"
                && object.controller == player
        })
        .map(|object| object.id)
        .collect();
    ids.sort_by_key(|id| id.0);
    ids
}

/// Answer one optional-effect prompt: assert the seat and source, then accept or decline.
fn answer_optional(
    r: &mut GameRunner,
    player: PlayerId,
    source: ObjectId,
    accept: bool,
    what: &str,
) {
    match r.state().waiting_for.clone() {
        WaitingFor::OptionalEffectChoice {
            player: prompted,
            source_id,
            ..
        } => {
            assert_eq!(prompted, player, "{what}: the prompted seat");
            assert_eq!(source_id, source, "{what}: the prompt belongs to the card");
        }
        other => panic!("{what}: expected the optional-effect prompt, got {other:?}"),
    }
    r.act(GameAction::DecideOptionalEffect { accept })
        .unwrap_or_else(|err| panic!("{what}: answer the optional effect: {err:?}"));
}

/// Drive Zagorka's beginning-of-end-step trigger: every expected seat is asked once, in its
/// own name, and answers with the per-seat decision. Returns after they have answered and the
/// trigger has finished resolving. An individual-table witness passes two seats; a shared-team
/// witness passes all four (the card says "each player").
fn answer_zagorka_end_step(
    r: &mut GameRunner,
    zagorka: ObjectId,
    decisions: &[(PlayerId, bool)],
    what: &str,
) {
    let mut prompted: Vec<PlayerId> = Vec::new();
    for _ in 0..80 {
        match r.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(source_id, zagorka, "{what}: the prompt belongs to Zagorka");
                let accept = decisions
                    .iter()
                    .find_map(|(seat, accept)| (*seat == player).then_some(*accept))
                    .unwrap_or_else(|| panic!("{what}: unexpected seat {player:?}"));
                prompted.push(player);
                r.act(GameAction::DecideOptionalEffect { accept })
                    .unwrap_or_else(|err| panic!("{what}: answer {player:?}: {err:?}"));
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .unwrap_or_else(|err| panic!("{what}: ordering triggers: {err:?}"));
            }
            WaitingFor::Priority { .. }
                if r.state().stack.is_empty() && r.state().deferred_triggers.is_empty() =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                r.pass_holding_team()
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    assert_eq!(
        prompted.len(),
        decisions.len(),
        "{what}: each expected player is asked once, got {prompted:?}"
    );
    for (seat, _) in decisions {
        assert_eq!(
            prompted.iter().filter(|prompted| *prompted == seat).count(),
            1,
            "{what}: {seat:?} answers their own opt-in, got {prompted:?}"
        );
    }
}

// =============================================================================================
// "At the beginning of your end step, each player may create a tapped land token named
// Sanctum ... Each opponent who does can't attack you during their next turn." — opt-in
// =============================================================================================

/// Zagorka, Mother of Sanctum: P1 accepts the Sanctum, so P1's attack on P0 is rejected on
/// P1's next turn and legal on the turn after. Both seats' tokens are asserted (tapped lands
/// under their own controllers), so the token clause is measured too.
#[test]
fn zagorka_opted_in_sanctum_binds_only_the_next_turn_attack() {
    let mut scenario = table();
    let zagorka = card(&mut scenario, P0, ZAGORKA, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();

    drive_to_phase_boundary(&mut r, Phase::End, "Zagorka: end step");
    assert_eq!(r.state().phase, Phase::End, "reach: P0's end step began");
    answer_zagorka_end_step(
        &mut r,
        zagorka,
        &[(P0, true), (P1, true)],
        "Zagorka: accept",
    );

    let p0_sanctums = sanctums_of(&r, P0);
    let p1_sanctums = sanctums_of(&r, P1);
    assert_eq!(p0_sanctums.len(), 1, "P0's opt-in created a Sanctum");
    assert_eq!(p1_sanctums.len(), 1, "P1's opt-in created a Sanctum");
    for token in p0_sanctums.iter().chain(p1_sanctums.iter()) {
        let object = &r.state().objects[token];
        assert!(object.tapped, "the Sanctum token enters tapped");
        assert!(
            object.card_types.core_types.contains(&CoreType::Land),
            "the Sanctum token is a land"
        );
    }

    // P1's next turn: the opted-in opponent can't attack P0.
    advance_to_player_main(&mut r, P1, "Zagorka: next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Zagorka: next turn");
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the opponent who accepted can't attack the source's controller next turn"
    );
    assert!(
        r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the declare-attackers submission is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("P1 is under no must-attack requirement");

    // P1's following turn: the one-turn window has expired.
    advance_to_player_main(&mut r, P1, "Zagorka: following turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Zagorka: following turn");
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the attack is legal on the turn after the restriction"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the following turn's attack is accepted");
    combat_without_blocks(&mut r, "Zagorka: following turn");
    assert_eq!(
        life_of(&r, P0),
        p0_life - 2,
        "the following turn's attack landed"
    );
}

/// Zagorka, Mother of Sanctum — decline control: P0 opts in (a token, but no restriction,
/// because P0 is not an opponent), P1 declines, so P1's next-turn attack is legal.
#[test]
fn zagorka_declined_sanctum_leaves_the_next_turn_attack_free() {
    let mut scenario = table();
    let zagorka = card(&mut scenario, P0, ZAGORKA, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();

    drive_to_phase_boundary(&mut r, Phase::End, "Zagorka decline: end step");
    answer_zagorka_end_step(
        &mut r,
        zagorka,
        &[(P0, true), (P1, false)],
        "Zagorka: decline",
    );

    assert_eq!(
        sanctums_of(&r, P0).len(),
        1,
        "P0's accepted token is created even though the source controller is not an opponent"
    );
    assert!(
        sanctums_of(&r, P1).is_empty(),
        "P1 declined, so P1 created no token"
    );

    advance_to_player_main(&mut r, P1, "Zagorka decline: next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Zagorka decline: next turn");
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "a player who declined is not restricted"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the declined opt-in leaves P1 free to attack");
    combat_without_blocks(&mut r, "Zagorka decline: next turn");
    assert_eq!(life_of(&r, P0), p0_life - 2, "P1's next-turn attack landed");
}

// =============================================================================================
// "Whenever Willie Lumpkin deals combat damage to an opponent, you draw a card and that
// player may draw a card. If they do, that player can't attack you or permanents you control
// during their next turn."
// =============================================================================================

/// Willie Lumpkin, Postman — accept path. Combat damage to P1 draws for P0, P1 accepts their
/// optional draw, and the resulting attack prohibition covers P1's next turn (player and
/// planeswalker targets), then expires.
#[test]
fn willie_lumpkin_accepted_draw_prohibits_next_turn_attacks() {
    let mut scenario = table();
    let willie = card(&mut scenario, P0, WILLIE_LUMPKIN, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let jace = plain(&mut scenario, P0, "Jace Beleren", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();

    r.advance_to_combat();
    expect_declare_prompt(&r, P0, "Willie: attack step");
    r.declare_attackers(&[(willie, AttackTarget::Player(P1))])
        .expect("Willie attacks P1");
    let p1_life = life_of(&r, P1);
    let p0_hand = hand_len(&r, P0);
    let p1_hand = hand_len(&r, P1);
    combat_without_blocks(&mut r, "Willie: combat damage");
    assert_eq!(
        life_of(&r, P1),
        p1_life - 1,
        "Willie dealt 1 combat damage to P1"
    );

    answer_optional(&mut r, P1, willie, true, "Willie: accepted draw");
    settle(&mut r, "Willie: trigger chain");
    assert_eq!(
        hand_len(&r, P0),
        p0_hand + 1,
        "the head draw still draws for Willie's controller"
    );
    assert_eq!(
        hand_len(&r, P1),
        p1_hand + 1,
        "the damaged opponent accepted their optional draw"
    );
    assert_eq!(
        attack_prohibitions(&r),
        1,
        "accepting installs the attack prohibition"
    );

    // P1's next turn: attacks on P0 and on P0's permanent are rejected.
    advance_to_player_main(&mut r, P1, "Willie: next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Willie: next turn");
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the damaged opponent can't attack the protected player"
    );
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Planeswalker(jace)),
        "the damaged opponent can't attack the protected player's permanent"
    );
    assert!(
        r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the declare-attackers submission is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("P1 is under no must-attack requirement");

    // P1's following turn: the prohibition has expired.
    advance_to_player_main(&mut r, P1, "Willie: following turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Willie: following turn");
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "the prohibition spans exactly one turn"
    );
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Planeswalker(jace)),
        "the attack on the protected permanent is legal after expiry"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the following turn's attack is accepted");
    combat_without_blocks(&mut r, "Willie: following turn");
    assert_eq!(
        life_of(&r, P0),
        p0_life - 2,
        "the following turn's attack landed"
    );
}

/// Willie Lumpkin, Postman — decline control: P1 declines the optional draw, so no attack
/// prohibition exists and P1's next-turn attack is legal.
#[test]
fn willie_lumpkin_declined_draw_leaves_next_turn_attacks_free() {
    let mut scenario = table();
    let willie = card(&mut scenario, P0, WILLIE_LUMPKIN, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();

    r.advance_to_combat();
    expect_declare_prompt(&r, P0, "Willie decline: attack step");
    r.declare_attackers(&[(willie, AttackTarget::Player(P1))])
        .expect("Willie attacks P1");
    let p0_hand = hand_len(&r, P0);
    let p1_hand = hand_len(&r, P1);
    combat_without_blocks(&mut r, "Willie decline: combat damage");

    answer_optional(&mut r, P1, willie, false, "Willie: declined draw");
    settle(&mut r, "Willie decline: trigger chain");
    assert_eq!(
        hand_len(&r, P0),
        p0_hand + 1,
        "the head draw resolves regardless of the opponent's choice"
    );
    assert_eq!(
        hand_len(&r, P1),
        p1_hand,
        "the declining opponent draws nothing"
    );
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "declining installs no attack prohibition"
    );

    advance_to_player_main(&mut r, P1, "Willie decline: next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Willie decline: next turn");
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "a player who declined is not restricted"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the declined draw leaves P1 free to attack");
    combat_without_blocks(&mut r, "Willie decline: next turn");
    assert_eq!(life_of(&r, P0), p0_life - 2, "P1's next-turn attack landed");
}

// =============================================================================================
// CR 805.4a: a shared team takes one turn. A ban on a non-representative teammate must arm on
// that team's turn and stay SEAT-specific (the representative's own creatures are unaffected).
// =============================================================================================

/// Zagorka in Two-Headed Giant: P3 (team B's non-representative seat) accepts the Sanctum.
/// The ban arms when team B's turn begins (representative P2), and only P3's creatures are
/// blocked. A positive control on P2's identical creature rules out a team-wide ban.
#[test]
fn zagorka_two_headed_giant_non_representative_seat_binds_only_the_team_turn() {
    let mut scenario = two_headed_giant_table();
    let zagorka = card(&mut scenario, P0, ZAGORKA, Zone::Battlefield);
    let p2_bear = plain(&mut scenario, P2, "Grizzly Bears", Zone::Battlefield);
    let p3_bear = plain(&mut scenario, P3, "Grizzly Bears", Zone::Battlefield);
    let jace = plain(&mut scenario, P0, "Jace Beleren", Zone::Battlefield);
    let mut r = scenario.build();

    drive_to_phase_boundary(&mut r, Phase::End, "Zagorka 2HG: end step");
    assert_eq!(r.state().phase, Phase::End, "reach: P0's end step began");
    answer_zagorka_end_step(
        &mut r,
        zagorka,
        &[(P0, false), (P1, false), (P2, false), (P3, true)],
        "Zagorka 2HG: accept",
    );

    assert_eq!(
        attack_prohibitions(&r),
        1,
        "accepting installs one attack prohibition"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P3, RestrictionExpiry::UntilEndOfNextTurnOf { player: P3 })],
        "the ban is anchored on the non-representative seat"
    );
    assert_eq!(
        sanctums_of(&r, P3).len(),
        1,
        "the accepting seat created its Sanctum"
    );
    assert!(
        r.state().objects[&sanctums_of(&r, P3)[0]].tapped,
        "the Sanctum token enters tapped"
    );
    for seat in [P0, P1, P2] {
        assert!(
            sanctums_of(&r, seat).is_empty(),
            "{seat:?} declined, so no Sanctum"
        );
    }

    // Team B's turn begins; its representative P2 is active, but P3's ban arms with it.
    advance_to_player_main(&mut r, P2, "Zagorka 2HG: team B turn");
    assert_eq!(
        r.state().active_player,
        P2,
        "team B's representative begins the team's turn"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P3, RestrictionExpiry::EndOfTurn)],
        "the team turn start arms the non-representative seat's ban"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P2, "Zagorka 2HG: declare attackers");
    assert!(
        attack_legal(&r, P2, p2_bear, AttackTarget::Player(P0)),
        "positive control: the representative's creature is not banned"
    );
    assert!(
        !attack_legal(&r, P2, p3_bear, AttackTarget::Player(P0)),
        "the banned seat's creature cannot attack the protected player"
    );
    assert!(
        attack_legal(&r, P2, p3_bear, AttackTarget::Planeswalker(jace)),
        "Zagorka's Player-only scope leaves the protected player's planeswalker attackable"
    );
    assert!(
        r.declare_attackers(&[(p3_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the banned seat's declaration is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("team B is under no must-attack requirement");

    // Team A's turn intervenes (Zagorka's repeat is auto-declined), then team B's following
    // turn: the one-turn window has expired.
    advance_to_player_main(&mut r, P2, "Zagorka 2HG: following team turn");
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "the prohibition spans exactly one team turn"
    );
    assert!(
        prohibition_expiries(&r).is_empty(),
        "the armed prohibition was pruned at the team turn's cleanup"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P2, "Zagorka 2HG: following team turn");
    assert!(
        attack_legal(&r, P2, p3_bear, AttackTarget::Player(P0)),
        "the following team turn's attack is legal"
    );
    r.declare_attackers(&[(p3_bear, AttackTarget::Player(P0))])
        .expect("the following team turn's attack is accepted");
}

/// Willie in Two-Headed Giant: P3 (team B's non-representative seat) accepts the optional
/// draw. The ban arms on team B's turn and covers the protected player AND permanents;
/// P2's identical creature remains free (seat-specific, not team-wide).
#[test]
fn willie_lumpkin_two_headed_giant_non_representative_seat_binds_only_the_team_turn() {
    let mut scenario = two_headed_giant_table();
    let willie = card(&mut scenario, P0, WILLIE_LUMPKIN, Zone::Battlefield);
    let p2_bear = plain(&mut scenario, P2, "Grizzly Bears", Zone::Battlefield);
    let p3_bear = plain(&mut scenario, P3, "Grizzly Bears", Zone::Battlefield);
    let jace = plain(&mut scenario, P0, "Jace Beleren", Zone::Battlefield);
    let mut r = scenario.build();

    r.advance_to_combat();
    expect_declare_prompt(&r, P0, "Willie 2HG: attack step");
    r.declare_attackers(&[(willie, AttackTarget::Player(P3))])
        .expect("Willie attacks P3");
    combat_without_blocks(&mut r, "Willie 2HG: combat damage");
    answer_optional(&mut r, P3, willie, true, "Willie 2HG: accepted draw");
    settle(&mut r, "Willie 2HG: trigger chain");
    assert_eq!(
        attack_prohibitions(&r),
        1,
        "accepting installs one attack prohibition"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P3, RestrictionExpiry::UntilEndOfNextTurnOf { player: P3 })],
        "the ban is anchored on the damaged, non-representative seat"
    );

    advance_to_player_main(&mut r, P2, "Willie 2HG: team B turn");
    assert_eq!(
        r.state().active_player,
        P2,
        "team B's representative begins the team's turn"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P3, RestrictionExpiry::EndOfTurn)],
        "the team turn start arms the non-representative seat's ban"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P2, "Willie 2HG: declare attackers");
    assert!(
        !attack_legal(&r, P2, p3_bear, AttackTarget::Player(P0)),
        "the damaged seat cannot attack the protected player"
    );
    assert!(
        !attack_legal(&r, P2, p3_bear, AttackTarget::Planeswalker(jace)),
        "Willie's PlayerOrPermanents scope covers the protected planeswalker"
    );
    assert!(
        attack_legal(&r, P2, p2_bear, AttackTarget::Player(P0)),
        "positive control: the representative's creature is not banned"
    );
    assert!(
        r.declare_attackers(&[(p3_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the banned seat's declaration is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("team B is under no must-attack requirement");

    advance_to_player_main(&mut r, P2, "Willie 2HG: following team turn");
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "the prohibition spans exactly one team turn"
    );
    assert!(
        prohibition_expiries(&r).is_empty(),
        "the armed prohibition was pruned at the team turn's cleanup"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P2, "Willie 2HG: following team turn");
    assert!(
        attack_legal(&r, P2, p3_bear, AttackTarget::Player(P0)),
        "the following team turn's attack is legal"
    );
    r.declare_attackers(&[(p3_bear, AttackTarget::Player(P0))])
        .expect("the following team turn's attack is accepted");
}

// =============================================================================================
// CR 500.11 + CR 614.10a: a skipped untap step still begins the turn, so the prohibition arms
// at the turn start (not at an untap step that never ran) and expires at that turn's cleanup.
// =============================================================================================

/// Zagorka with Stasis on P1: P1's untap step is skipped, yet P1's ban arms at the turn start.
/// The tapped marker proves the untap step really was skipped; the following turn (Stasis gone)
/// proves the one-turn window expired.
#[test]
fn zagorka_skipped_untap_still_arms_and_expires_the_ban() {
    let mut scenario = table();
    let zagorka = card(&mut scenario, P0, ZAGORKA, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let p1_marker = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let stasis_card = stasis(&mut scenario, P1);
    stock(&mut scenario);
    let mut r = scenario.build();
    r.state_mut()
        .objects
        .get_mut(&p1_marker)
        .expect("the marker is on the battlefield")
        .tapped = true;

    drive_to_phase_boundary(&mut r, Phase::End, "Zagorka Stasis: end step");
    answer_zagorka_end_step(
        &mut r,
        zagorka,
        &[(P0, false), (P1, true)],
        "Zagorka Stasis: accept",
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P1, RestrictionExpiry::UntilEndOfNextTurnOf { player: P1 })],
        "the ban is pre-armed on P1"
    );

    advance_to_player_main_declining_unless(&mut r, P1, "Zagorka Stasis: skipped untap");
    assert_eq!(
        r.state().objects[&stasis_card].zone,
        Zone::Graveyard,
        "P1 declined Stasis's upkeep payment, so it was sacrificed"
    );
    assert!(
        r.state().objects[&p1_marker].tapped,
        "the untap step really was skipped"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P1, RestrictionExpiry::EndOfTurn)],
        "the skipped untap step still begins the turn and arms the ban"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Zagorka Stasis: declare attackers");
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the ban is in force on the skipped-untap turn"
    );
    assert!(
        r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the declaration is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("P1 is under no must-attack requirement");

    advance_to_player_main(&mut r, P1, "Zagorka Stasis: following turn");
    assert!(
        !r.state().objects[&p1_marker].tapped,
        "the marker untaps once an untap step runs again"
    );
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "the prohibition spans exactly one turn"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Zagorka Stasis: following turn");
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the following turn's attack is legal"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the following turn's attack is accepted");
    combat_without_blocks(&mut r, "Zagorka Stasis: following turn");
    assert_eq!(
        life_of(&r, P0),
        p0_life - 2,
        "the following turn's attack landed"
    );
}

/// Willie with Stasis on P1: the skipped-untap turn still arms the ban, which covers the
/// protected player and permanents, then expires on the following turn.
#[test]
fn willie_skipped_untap_still_arms_and_expires_the_ban() {
    let mut scenario = table();
    let willie = card(&mut scenario, P0, WILLIE_LUMPKIN, Zone::Battlefield);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let p1_marker = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let stasis_card = stasis(&mut scenario, P1);
    let jace = plain(&mut scenario, P0, "Jace Beleren", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();
    r.state_mut()
        .objects
        .get_mut(&p1_marker)
        .expect("the marker is on the battlefield")
        .tapped = true;

    r.advance_to_combat();
    expect_declare_prompt(&r, P0, "Willie Stasis: attack step");
    r.declare_attackers(&[(willie, AttackTarget::Player(P1))])
        .expect("Willie attacks P1");
    combat_without_blocks(&mut r, "Willie Stasis: combat damage");
    answer_optional(&mut r, P1, willie, true, "Willie Stasis: accepted draw");
    settle(&mut r, "Willie Stasis: trigger chain");
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P1, RestrictionExpiry::UntilEndOfNextTurnOf { player: P1 })],
        "the ban is pre-armed on P1"
    );

    advance_to_player_main_declining_unless(&mut r, P1, "Willie Stasis: skipped untap");
    assert_eq!(
        r.state().objects[&stasis_card].zone,
        Zone::Graveyard,
        "P1 declined Stasis's upkeep payment, so it was sacrificed"
    );
    assert!(
        r.state().objects[&p1_marker].tapped,
        "the untap step really was skipped"
    );
    assert_eq!(
        prohibition_expiries(&r),
        vec![(P1, RestrictionExpiry::EndOfTurn)],
        "the skipped untap step still begins the turn and arms the ban"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Willie Stasis: declare attackers");
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the ban is in force on the skipped-untap turn"
    );
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Planeswalker(jace)),
        "Willie's PlayerOrPermanents scope covers the protected planeswalker"
    );
    assert!(
        r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
            .is_err(),
        "the declaration is rejected, not merely filtered"
    );
    r.declare_attackers(&[])
        .expect("P1 is under no must-attack requirement");

    advance_to_player_main(&mut r, P1, "Willie Stasis: following turn");
    assert!(
        !r.state().objects[&p1_marker].tapped,
        "the marker untaps once an untap step runs again"
    );
    assert_eq!(
        attack_prohibitions(&r),
        0,
        "the prohibition spans exactly one turn"
    );
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Willie Stasis: following turn");
    assert!(
        attack_legal(&r, P1, p1_bear, AttackTarget::Player(P0)),
        "the following turn's attack is legal"
    );
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the following turn's attack is accepted");
}

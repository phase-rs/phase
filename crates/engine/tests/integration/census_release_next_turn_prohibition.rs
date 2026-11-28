//! Runtime witnesses for the `wrong_duration` census rows whose printed text binds an
//! effect to an opponent's "**their next turn**" when that opponent opts in or accepts: the
//! opt-in attack ban (Zagorka, Mother of Sanctum) and the damage-triggered attack ban
//! (Willie Lumpkin, Postman).
//!
//! The census read the parsed duration as the *creating controller's* next turn. At runtime
//! the window belongs to the restricted player: the restriction snapshots that player and the
//! pre-armed `UntilEndOfNextTurnOf` marker is converted to `EndOfTurn` at that player's own
//! untap step (`game/turns.rs`, `game/layers.rs`), then pruned at their cleanup. Every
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
use engine::types::ability::{GameRestriction, ProhibitedActivity};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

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
                r.act(GameAction::PassPriority)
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
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::Priority { .. } => GameAction::PassPriority,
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
            WaitingFor::Priority { .. } => GameAction::PassPriority,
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
                r.act(GameAction::PassPriority)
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

/// Drive Zagorka's beginning-of-end-step trigger: every seat is asked once, in its own name,
/// and answers with the per-seat decision. Returns after both seats have answered and the
/// trigger has finished resolving.
fn answer_zagorka_end_step(
    r: &mut GameRunner,
    zagorka: ObjectId,
    p0_accepts: bool,
    p1_accepts: bool,
    what: &str,
) {
    let mut prompted: Vec<PlayerId> = Vec::new();
    for _ in 0..60 {
        match r.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice {
                player, source_id, ..
            } => {
                assert_eq!(source_id, zagorka, "{what}: the prompt belongs to Zagorka");
                prompted.push(player);
                let accept = if player == P0 {
                    p0_accepts
                } else if player == P1 {
                    p1_accepts
                } else {
                    panic!("{what}: unexpected seat {player:?}")
                };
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
                r.act(GameAction::PassPriority)
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    assert_eq!(prompted.len(), 2, "{what}: each player is asked once");
    assert!(
        prompted.contains(&P0) && prompted.contains(&P1),
        "{what}: both seats answer their own opt-in, got {prompted:?}"
    );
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
    answer_zagorka_end_step(&mut r, zagorka, true, true, "Zagorka: accept");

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
    answer_zagorka_end_step(&mut r, zagorka, true, false, "Zagorka: decline");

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

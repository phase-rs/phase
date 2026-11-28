//! Runtime witnesses for the `wrong_duration` census rows whose printed text binds an
//! effect to "**that player's next turn**": the cast bans (Sphinx's Decree, Azor, the
//! Lawbringer), the opt-in attack ban (Zagorka, Mother of Sanctum), the damage-triggered
//! attack ban (Willie Lumpkin, Postman) and the forced attack (Taunt).
//!
//! The census read the parsed duration as the *creating controller's* next turn. At runtime
//! the window belongs to the restricted/targeted player: the restriction/resolver snapshots
//! that player and the pre-armed `UntilEndOfNextTurnOf` marker is converted to `EndOfTurn` at
//! that player's own untap step (`game/turns.rs`, `game/layers.rs`), then pruned at their
//! cleanup. Taunt's forced attack is installed the same way (`game/effects/force_attack.rs`
//! lowers `PlayerScope::Target` to `SpecificPlayer`). Every witness below therefore measures
//! three windows of the same effect:
//!
//! 1. the creating turn — the effect is not yet in force (or, for Taunt, cannot be observed
//!    because the target player is not the active player);
//! 2. the target's next turn — the effect is in force;
//! 3. the target's following turn — the effect has expired.
//!
//! Every released face is the printed card loaded through `add_real_card`, and its full
//! printed Oracle text is asserted against the database face before any behavior is measured
//! ([`card`]), so a paraphrased or drifted face fails first. Support cards are printed too;
//! only the library fillers are synthetic no-rules cards.
//!
//! The "each opponent" bans and Taunt also run a three-player variant. A per-opponent fan-out
//! that kept only the first opponent passes every two-player witness, so both opponents are
//! measured on their OWN turn with the other opponent's cast as the positive control; Taunt's
//! cast-time target offer is pinned to the exact player set rather than a membership check.
//! The sequence of the two opponents' turns is read from the engine's projected turn order,
//! never assumed from seat numbering.
//!
//! Every prompt is asserted and answered explicitly: target slots are compared against the
//! exact offered set (`offered_targets`), optional effects are matched on their seat and
//! source, and every negative assertion is paired with a positive control (the creating turn,
//! the unrestricted controller, the declined opt-in, or the following turn).

use engine::game::casting::can_cast_object_now;
use engine::game::combat::{creature_must_attack, declare_attackers, AttackTarget};
use engine::game::layers::evaluate_layers;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{GameRestriction, ProhibitedActivity, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Third seat. Only `P0`/`P1` are exported by `game::scenario`; three-player witnesses name
/// the third seat directly, as other integration suites do.
const P2: PlayerId = PlayerId(2);

fn db() -> &'static engine::database::card_db::CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

/// A printed card and the Oracle text the test relies on.
#[derive(Clone, Copy)]
struct Printed {
    name: &'static str,
    oracle: &'static str,
}

const SPHINXS_DECREE: Printed = Printed {
    name: "Sphinx's Decree",
    oracle: "Each opponent can't cast instant or sorcery spells during that player's next turn.",
};
const AZOR: Printed = Printed {
    name: "Azor, the Lawbringer",
    oracle: "Flying\nWhen Azor enters, each opponent can't cast instant or sorcery spells during that player's next turn.\nWhenever Azor attacks, you may pay {X}{W}{U}{U}. If you do, you gain X life and draw X cards.",
};
const ZAGORKA: Printed = Printed {
    name: "Zagorka, Mother of Sanctum",
    oracle: "Vigilance, trample\nAt the beginning of your end step, each player may create a tapped land token named Sanctum with \"{T}: Add one mana of any color.\" Each opponent who does can't attack you during their next turn.",
};
const WILLIE_LUMPKIN: Printed = Printed {
    name: "Willie Lumpkin, Postman",
    oracle: "Willie Lumpkin can't be blocked.\nWhenever Willie Lumpkin deals combat damage to an opponent, you draw a card and that player may draw a card. If they do, that player can't attack you or permanents you control during their next turn.",
};
const TAUNT: Printed = Printed {
    name: "Taunt",
    oracle: "During target player's next turn, creatures that player controls attack you if able.",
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

/// Places a printed support card whose text the test does not quote (a vanilla creature, a
/// basic planeswalker, or a burn spell).
fn plain(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, db())
}

/// Pool mana for every printed cost used below, so a cast pays exactly its printed cost and a
/// rejected cast can never be rejected for affordability.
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

/// Top up `player`'s pool mid-game. A pool empties at every step and phase boundary, so a
/// cast announced after [`advance_to_player_main`] has no mana unless it is funded again.
/// Every unit goes through the same `add_mana_to_pool` authority as
/// [`GameScenario::with_mana_pool`], so each receives a fresh payment pip.
fn fund(r: &mut GameRunner, player: PlayerId) {
    for unit in pool() {
        r.state_mut()
            .add_mana_to_pool(player, unit)
            .expect("the funded player is in the game");
    }
}

/// Two players, P0 acting in the precombat main phase with `pool()`; P1 can be funded with
/// [`pool`] when its own casts are measured.
fn table() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool());
    scenario
}

/// Three players, P0 acting in the precombat main phase with `pool()`. Same constructor and
/// seed as [`two_opponent_turns`], so the order that helper derives is the order this game
/// actually takes.
fn table3() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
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

/// Textless library fillers for the third seat. [`stock`] covers P0 and P1 only, and the
/// three-player walks cross several more draw steps; a player who draws from an empty
/// library loses, which would end the game under the witness.
fn stock_three(s: &mut GameScenario) {
    stock(s);
    s.with_library_top(
        P2,
        &[
            "P2 filler 1",
            "P2 filler 2",
            "P2 filler 3",
            "P2 filler 4",
            "P2 filler 5",
            "P2 filler 6",
            "P2 filler 7",
            "P2 filler 8",
        ],
    );
}

fn zone_of(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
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

/// The legal targets of the slot the engine is asking about (cast-time or trigger-time
/// prompt), sorted so the assertion is order-independent.
fn offered_targets(r: &GameRunner) -> Vec<TargetRef> {
    let selection = match &r.state().waiting_for {
        WaitingFor::TargetSelection { selection, .. }
        | WaitingFor::TriggerTargetSelection { selection, .. } => selection,
        other => panic!("expected a target prompt, got {other:?}"),
    };
    let mut refs = selection.current_legal_targets.clone();
    refs.sort();
    refs
}

fn choose_player(r: &mut GameRunner, player: PlayerId) {
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(player)),
    })
    .expect("choose player target");
}

fn assert_priority(r: &GameRunner, player: PlayerId, what: &str) {
    match &r.state().waiting_for {
        WaitingFor::Priority { player: holder } => {
            assert_eq!(*holder, player, "{what}: {player:?} holds priority")
        }
        other => panic!("{what}: expected priority for {player:?}, got {other:?}"),
    }
}

/// Pass priority (and only priority) until `player` holds it.
fn pass_priority_to(r: &mut GameRunner, player: PlayerId, what: &str) {
    for _ in 0..40 {
        match r.state().waiting_for.clone() {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority)
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            other => panic!("{what}: expected a priority window, got {other:?}"),
        }
    }
    panic!("{what}: never reached {player:?}'s priority");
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

/// The two turns that follow the creating turn, in the order they will be taken, derived
/// from the engine's own projection rather than assumed from seat numbering.
///
/// `projected_turn_order` slot 0 is the turn in progress (the creating turn), so slots 1 and
/// 2 are the two opponents' "next turns". The probe state uses the same constructor and seed
/// as [`table3`], so the order reported here is the order the witnesses actually drive; a
/// seat reordering therefore cannot silently point both measured turns at one opponent.
fn two_opponent_turns() -> (PlayerId, PlayerId) {
    let state = GameState::new(FormatConfig::standard(), 3, 42);
    let order = engine::game::turns::projected_turn_order(&state, 3);
    assert_eq!(
        order.len(),
        3,
        "three live seats project three turns: {order:?}"
    );
    assert_eq!(
        order[0], P0,
        "the scenario builder leaves P0 on the creating turn"
    );
    let (first, second) = (order[1], order[2]);
    assert_ne!(first, P0, "the first turn after creation is an opponent's");
    assert_ne!(
        second, P0,
        "the second turn after creation is an opponent's"
    );
    assert_ne!(
        first, second,
        "two distinct opponents take the two measured turns"
    );
    (first, second)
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

/// The must-attack authority reads current layers, so refresh them before asking.
fn must_attack(r: &mut GameRunner, id: ObjectId) -> bool {
    r.state_mut().layers_dirty.mark_full();
    evaluate_layers(r.state_mut());
    creature_must_attack(r.state(), id)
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

/// Announce a cast that needs exactly one player target. The target prompt is asserted
/// against the offered set and answered explicitly; the spell is then resolved.
fn cast_at_player(
    r: &mut GameRunner,
    spell: ObjectId,
    caster: PlayerId,
    target: PlayerId,
    what: &str,
) {
    cast_at_player_inner(r, spell, caster, target, None, what);
}

/// [`cast_at_player`] for a cast whose ONLY target slot is the printed "target player":
/// additionally pins the exact offered player set, so a slot builder that dropped the caster
/// or one opponent cannot pass on a membership check.
fn cast_at_player_offering(
    r: &mut GameRunner,
    spell: ObjectId,
    caster: PlayerId,
    offered_players: &[PlayerId],
    target: PlayerId,
    what: &str,
) {
    cast_at_player_inner(r, spell, caster, target, Some(offered_players), what);
}

fn cast_at_player_inner(
    r: &mut GameRunner,
    spell: ObjectId,
    caster: PlayerId,
    target: PlayerId,
    offered_players: Option<&[PlayerId]>,
    what: &str,
) {
    fund(r, caster);
    assert_priority(r, caster, what);
    assert_eq!(
        zone_of(r, spell),
        Zone::Hand,
        "{what}: the spell starts in hand"
    );
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .unwrap_or_else(|err| panic!("{what}: the cast is legal: {err:?}"));

    let mut prompted = false;
    for _ in 0..40 {
        match r.state().waiting_for.clone() {
            WaitingFor::TargetSelection { player, .. } => {
                assert_eq!(player, caster, "{what}: the caster names the targets");
                if let Some(offered_players) = offered_players {
                    let mut expected: Vec<TargetRef> = offered_players
                        .iter()
                        .copied()
                        .map(TargetRef::Player)
                        .collect();
                    expected.sort();
                    assert_eq!(
                        offered_targets(r),
                        expected,
                        "{what}: the exact offered player set"
                    );
                }
                assert!(
                    offered_targets(r).contains(&TargetRef::Player(target)),
                    "{what}: {target:?} is offered: {:?}",
                    offered_targets(r)
                );
                choose_player(r, target);
                prompted = true;
            }
            WaitingFor::OrderTriggers { ref triggers, .. } => {
                r.act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .unwrap_or_else(|err| panic!("{what}: ordering triggers: {err:?}"));
            }
            WaitingFor::Priority { .. } if r.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                r.act(GameAction::PassPriority)
                    .unwrap_or_else(|err| panic!("{what}: pass priority: {err:?}"));
            }
            other => panic!("{what}: unexpected prompt {other:?}"),
        }
    }
    assert!(prompted, "{what}: the cast asked for its player target");
    assert_eq!(
        zone_of(r, spell),
        Zone::Graveyard,
        "{what}: the spell resolved to the graveyard"
    );
}

/// Announce and resolve a cast with no targets, returning the resolution's behavior delta.
fn cast_and_settle(r: &mut GameRunner, spell: ObjectId, what: &str) -> Outcome {
    let caster = r.state().objects[&spell].controller;
    fund(r, caster);
    assert_eq!(
        zone_of(r, spell),
        Zone::Hand,
        "{what}: the spell starts in hand"
    );
    let outcome = r.cast(spell).resolve();
    settle(r, what);
    outcome
}

/// Assert the real game action rejects the cast (not only the legality probe), and that the
/// rejection changed nothing: the card is still in hand and the stack is empty.
fn cast_rejected(r: &mut GameRunner, spell: ObjectId, caster: PlayerId, what: &str) {
    assert_priority(r, caster, what);
    assert_eq!(
        zone_of(r, spell),
        Zone::Hand,
        "{what}: the spell is still in hand"
    );
    assert!(
        !can_cast_object_now(r.state(), caster, spell),
        "{what}: the cast-legality authority rejects the spell"
    );
    let card_id = r.state().objects[&spell].card_id;
    let result = r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        result.is_err(),
        "{what}: the engine must reject the prohibited cast"
    );
    assert_eq!(
        zone_of(r, spell),
        Zone::Hand,
        "{what}: a rejected cast leaves the card in hand"
    );
    assert!(
        r.state().stack.is_empty(),
        "{what}: a rejected cast puts nothing on the stack"
    );
    assert_priority(r, caster, what);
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
// "Each opponent can't cast instant or sorcery spells during that player's next turn."
// =============================================================================================

/// Sphinx's Decree ({1}{W}, sorcery): the ban is pre-armed by the spell's resolution, is not
/// in force on the creating turn, arms on P1's next turn, and is gone on the turn after.
#[test]
fn sphinxs_decree_bans_each_opponents_next_turn_only() {
    let mut scenario = table();
    let decree = card(&mut scenario, P0, SPHINXS_DECREE, Zone::Hand);
    let p1_bolt_now = plain(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let p1_bolt_next = plain(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let p1_divination_next = plain(&mut scenario, P1, "Divination", Zone::Hand);
    let p0_shock = plain(&mut scenario, P0, "Shock", Zone::Hand);
    scenario.with_mana_pool(P1, pool());
    stock(&mut scenario);
    let mut r = scenario.build();

    assert_priority(&r, P0, "Sphinx's Decree: opening priority");
    cast_and_settle(&mut r, decree, "Sphinx's Decree");
    assert_eq!(
        zone_of(&r, decree),
        Zone::Graveyard,
        "reach: the sorcery resolved"
    );

    // 1. Creating turn: the ban is pre-armed, not in force, so P1 may cast an instant now.
    pass_priority_to(&mut r, P1, "Sphinx's Decree: creating turn");
    let p0_life_now = life_of(&r, P0);
    cast_at_player(
        &mut r,
        p1_bolt_now,
        P1,
        P0,
        "Sphinx's Decree: instant before the next turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life_now - 3,
        "P1's instant resolved on the creating turn"
    );

    // 2. P1's next turn: instant and sorcery are both rejected, while P0 stays free.
    advance_to_player_main(&mut r, P1, "Sphinx's Decree: next turn");
    // Fund now, outside `cast_rejected`, so the rejection is attributable to the
    // prohibition and not to an empty post-boundary pool.
    fund(&mut r, P1);
    cast_rejected(
        &mut r,
        p1_bolt_next,
        P1,
        "Sphinx's Decree: instant on the restricted turn",
    );
    cast_rejected(
        &mut r,
        p1_divination_next,
        P1,
        "Sphinx's Decree: sorcery on the restricted turn",
    );
    pass_priority_to(&mut r, P0, "Sphinx's Decree: controller control");
    let p1_life_control = life_of(&r, P1);
    cast_at_player(
        &mut r,
        p0_shock,
        P0,
        P1,
        "Sphinx's Decree: the controller is not an opponent",
    );
    assert_eq!(
        life_of(&r, P1),
        p1_life_control - 2,
        "P0's instant resolved during the restricted turn"
    );

    // 3. P1's following turn: both spell types are legal again.
    advance_to_player_main(&mut r, P1, "Sphinx's Decree: following turn");
    let p0_life_after = life_of(&r, P0);
    cast_at_player(
        &mut r,
        p1_bolt_next,
        P1,
        P0,
        "Sphinx's Decree: instant after expiry",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life_after - 3,
        "the instant is legal on the following turn"
    );
    let outcome = cast_and_settle(
        &mut r,
        p1_divination_next,
        "Sphinx's Decree: sorcery after expiry",
    );
    outcome.assert_hand_drawn(P1, 2);
    assert_eq!(
        zone_of(&r, p1_divination_next),
        Zone::Graveyard,
        "the sorcery resolved on the following turn"
    );
}

/// Azor, the Lawbringer (ETB): the same ban through the real enters trigger, so the pre-armed
/// window is created by a triggered ability rather than by a spell's own resolution.
#[test]
fn azor_etb_bans_each_opponents_next_turn_only() {
    let mut scenario = table();
    let azor = card(&mut scenario, P0, AZOR, Zone::Hand);
    let p1_bolt_now = plain(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let p1_bolt_next = plain(&mut scenario, P1, "Lightning Bolt", Zone::Hand);
    let p1_divination_next = plain(&mut scenario, P1, "Divination", Zone::Hand);
    let p0_shock = plain(&mut scenario, P0, "Shock", Zone::Hand);
    scenario.with_mana_pool(P1, pool());
    stock(&mut scenario);
    let mut r = scenario.build();

    assert_priority(&r, P0, "Azor: opening priority");
    cast_and_settle(&mut r, azor, "Azor");
    assert_eq!(
        zone_of(&r, azor),
        Zone::Battlefield,
        "reach: Azor resolved and its enters trigger settled"
    );

    // 1. Creating turn: the ban is pre-armed, not in force.
    pass_priority_to(&mut r, P1, "Azor: creating turn");
    let p0_life_now = life_of(&r, P0);
    cast_at_player(
        &mut r,
        p1_bolt_now,
        P1,
        P0,
        "Azor: instant before the next turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life_now - 3,
        "P1's instant resolved on the creating turn"
    );

    // 2. P1's next turn: instant and sorcery are both rejected, while P0 stays free.
    advance_to_player_main(&mut r, P1, "Azor: next turn");
    // Fund now, outside `cast_rejected`, so the rejection is attributable to the
    // prohibition and not to an empty post-boundary pool.
    fund(&mut r, P1);
    cast_rejected(
        &mut r,
        p1_bolt_next,
        P1,
        "Azor: instant on the restricted turn",
    );
    cast_rejected(
        &mut r,
        p1_divination_next,
        P1,
        "Azor: sorcery on the restricted turn",
    );
    pass_priority_to(&mut r, P0, "Azor: controller control");
    let p1_life_control = life_of(&r, P1);
    cast_at_player(
        &mut r,
        p0_shock,
        P0,
        P1,
        "Azor: the controller is not an opponent",
    );
    assert_eq!(
        life_of(&r, P1),
        p1_life_control - 2,
        "P0's instant resolved during the restricted turn"
    );

    // 3. P1's following turn: both spell types are legal again.
    advance_to_player_main(&mut r, P1, "Azor: following turn");
    let p0_life_after = life_of(&r, P0);
    cast_at_player(&mut r, p1_bolt_next, P1, P0, "Azor: instant after expiry");
    assert_eq!(
        life_of(&r, P0),
        p0_life_after - 3,
        "the instant is legal on the following turn"
    );
    let outcome = cast_and_settle(&mut r, p1_divination_next, "Azor: sorcery after expiry");
    outcome.assert_hand_drawn(P1, 2);
    assert_eq!(
        zone_of(&r, p1_divination_next),
        Zone::Graveyard,
        "the sorcery resolved on the following turn"
    );
}

/// Sphinx's Decree with two opponents: the ban is fanned out ONE restriction per opponent,
/// each anchored on its own next turn. A resolver that kept only the first opponent passes the
/// single-opponent witness, so each opponent is measured on its own turn while the other
/// opponent casts during that same turn as the positive control.
#[test]
fn sphinxs_decree_bans_each_of_two_opponents_on_their_own_turn() {
    let (first, second) = two_opponent_turns();
    let mut scenario = table3();
    let decree = card(&mut scenario, P0, SPHINXS_DECREE, Zone::Hand);
    let first_blocked = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let first_control = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let first_free = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let second_control = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    let second_blocked = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    let second_free = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    stock_three(&mut scenario);
    let mut r = scenario.build();

    assert_priority(&r, P0, "Sphinx's Decree 3p: opening priority");
    cast_and_settle(&mut r, decree, "Sphinx's Decree 3p: creating turn");
    assert_eq!(
        zone_of(&r, decree),
        Zone::Graveyard,
        "reach: the sorcery resolved"
    );

    // 1. The first opponent's next turn: that opponent is banned, the other one is not.
    advance_to_player_main(&mut r, first, "Sphinx's Decree 3p: first opponent's turn");
    // Funded outside `cast_rejected`, so the rejection is attributable to the ban.
    fund(&mut r, first);
    cast_rejected(
        &mut r,
        first_blocked,
        first,
        "Sphinx's Decree 3p: first opponent on the restricted turn",
    );
    pass_priority_to(
        &mut r,
        second,
        "Sphinx's Decree 3p: second opponent's priority",
    );
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        second_control,
        second,
        P0,
        "Sphinx's Decree 3p: second opponent on the first opponent's turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the second opponent was not restricted during the first opponent's turn"
    );

    // 2. The second opponent's next turn: that opponent is banned, the first one is free
    // again (its own one-turn window has already expired).
    advance_to_player_main(&mut r, second, "Sphinx's Decree 3p: second opponent's turn");
    fund(&mut r, second);
    cast_rejected(
        &mut r,
        second_blocked,
        second,
        "Sphinx's Decree 3p: second opponent on the restricted turn",
    );
    pass_priority_to(
        &mut r,
        first,
        "Sphinx's Decree 3p: first opponent's priority",
    );
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        first_control,
        first,
        P0,
        "Sphinx's Decree 3p: first opponent on the second opponent's turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the first opponent's one-turn window ended at its own cleanup"
    );

    // 3. Each opponent's following turn: both are free again on their own turn.
    advance_to_player_main(
        &mut r,
        first,
        "Sphinx's Decree 3p: first opponent's following turn",
    );
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        first_free,
        first,
        P0,
        "Sphinx's Decree 3p: first opponent after expiry",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the first opponent is legal again on its following turn"
    );

    advance_to_player_main(
        &mut r,
        second,
        "Sphinx's Decree 3p: second opponent's following turn",
    );
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        second_free,
        second,
        P0,
        "Sphinx's Decree 3p: second opponent after expiry",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the second opponent is legal again on its following turn"
    );
}

/// Azor, the Lawbringer — the same per-opponent fan-out through the real enters trigger. Both
/// opponents are measured on their own next turn; the other opponent's cast on that turn is
/// the positive control that the ban was not applied table-wide.
#[test]
fn azor_etb_bans_each_of_two_opponents_on_their_own_turn() {
    let (first, second) = two_opponent_turns();
    let mut scenario = table3();
    let azor = card(&mut scenario, P0, AZOR, Zone::Hand);
    let first_blocked = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let first_control = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let first_free = plain(&mut scenario, first, "Lightning Bolt", Zone::Hand);
    let second_control = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    let second_blocked = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    let second_free = plain(&mut scenario, second, "Lightning Bolt", Zone::Hand);
    stock_three(&mut scenario);
    let mut r = scenario.build();

    assert_priority(&r, P0, "Azor 3p: opening priority");
    cast_and_settle(&mut r, azor, "Azor 3p");
    assert_eq!(
        zone_of(&r, azor),
        Zone::Battlefield,
        "reach: Azor resolved and its enters trigger settled"
    );

    // 1. The first opponent's next turn: that opponent is banned, the other one is not.
    advance_to_player_main(&mut r, first, "Azor 3p: first opponent's turn");
    fund(&mut r, first);
    cast_rejected(
        &mut r,
        first_blocked,
        first,
        "Azor 3p: first opponent on the restricted turn",
    );
    pass_priority_to(&mut r, second, "Azor 3p: second opponent's priority");
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        second_control,
        second,
        P0,
        "Azor 3p: second opponent on the first opponent's turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the second opponent was not restricted during the first opponent's turn"
    );

    // 2. The second opponent's next turn: that opponent is banned, the first one is free.
    advance_to_player_main(&mut r, second, "Azor 3p: second opponent's turn");
    fund(&mut r, second);
    cast_rejected(
        &mut r,
        second_blocked,
        second,
        "Azor 3p: second opponent on the restricted turn",
    );
    pass_priority_to(&mut r, first, "Azor 3p: first opponent's priority");
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        first_control,
        first,
        P0,
        "Azor 3p: first opponent on the second opponent's turn",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the first opponent's one-turn window ended at its own cleanup"
    );

    // 3. Each opponent's following turn: both are free again on their own turn.
    advance_to_player_main(&mut r, first, "Azor 3p: first opponent's following turn");
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        first_free,
        first,
        P0,
        "Azor 3p: first opponent after expiry",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the first opponent is legal again on its following turn"
    );

    advance_to_player_main(&mut r, second, "Azor 3p: second opponent's following turn");
    let p0_life = life_of(&r, P0);
    cast_at_player(
        &mut r,
        second_free,
        second,
        P0,
        "Azor 3p: second opponent after expiry",
    );
    assert_eq!(
        life_of(&r, P0),
        p0_life - 3,
        "the second opponent is legal again on its following turn"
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

// =============================================================================================
// "During target player's next turn, creatures that player controls attack you if able."
// =============================================================================================

/// Taunt (sorcery, target player): the target's creature is forced to attack P0 on the
/// target's next turn — an empty declaration is rejected and the required attack is accepted —
/// and is free again on the following turn.
#[test]
fn taunt_forces_the_targets_creatures_to_attack_the_caster_next_turn() {
    let mut scenario = table();
    let taunt = card(&mut scenario, P0, TAUNT, Zone::Hand);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    stock(&mut scenario);
    let mut r = scenario.build();

    cast_at_player(&mut r, taunt, P0, P1, "Taunt");
    assert_eq!(zone_of(&r, taunt), Zone::Graveyard, "reach: Taunt resolved");

    // Current turn: P1 is not the active player, so the requirement is not observable here.
    // (The active-player guard in creature_must_attack makes this false either way; the
    // discriminating pair is next-turn true / following-turn false.)
    assert!(
        !must_attack(&mut r, p1_bear),
        "Taunt is scheduled for the target player's next turn"
    );

    // P1's next turn: the creature is required to attack P0.
    advance_to_player_main(&mut r, P1, "Taunt: next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Taunt: next turn");
    assert!(
        must_attack(&mut r, p1_bear),
        "Taunt forces the target player's creatures to attack"
    );
    assert!(
        r.declare_attackers(&[]).is_err(),
        "an empty declaration is rejected while a creature must attack P0"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the required attack is accepted");
    combat_without_blocks(&mut r, "Taunt: forced attack");
    assert_eq!(
        life_of(&r, P0),
        p0_life - 2,
        "the forced attack landed on the caster"
    );

    // P1's following turn: the requirement has expired.
    advance_to_player_main(&mut r, P1, "Taunt: following turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Taunt: following turn");
    assert!(
        !must_attack(&mut r, p1_bear),
        "Taunt spans exactly the target player's next turn"
    );
    r.declare_attackers(&[])
        .expect("P1 may decline to attack after Taunt expires");
}

/// Taunt with three players. The printed "target player" names every player, the caster
/// included (the engine enumerates `TargetFilter::Player` without a controller exclusion in
/// `game/targeting.rs::add_players`), so the cast-time offer is pinned to the exact set rather
/// than checked for membership. With a second, unrestrained defender available, the forced
/// attack must still be directed only at Taunt's controller: on the target's next turn an
/// empty declaration is rejected, the attack on the other defender is rejected, and the attack
/// on the caster is accepted.
#[test]
fn taunt_forces_the_targets_creature_to_attack_the_caster_among_three_players() {
    let mut scenario = table3();
    let taunt = card(&mut scenario, P0, TAUNT, Zone::Hand);
    let p1_bear = plain(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    stock_three(&mut scenario);
    let mut r = scenario.build();

    cast_at_player_offering(&mut r, taunt, P0, &[P0, P1, P2], P1, "Taunt 3p");
    assert_eq!(zone_of(&r, taunt), Zone::Graveyard, "reach: Taunt resolved");

    // P1's next turn: P2 is a legal defender in this game, so a must-attack that ignored
    // "you" would accept the attack on P2 where the two-player witness had no alternative.
    advance_to_player_main(&mut r, P1, "Taunt 3p: target's next turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Taunt 3p: target's next turn");
    assert!(
        must_attack(&mut r, p1_bear),
        "Taunt forces the target player's creatures to attack"
    );
    assert!(
        r.declare_attackers(&[]).is_err(),
        "an empty declaration is rejected while a creature must attack P0"
    );
    assert!(
        !attack_legal(&r, P1, p1_bear, AttackTarget::Player(P2)),
        "the forced attack is directed at the caster, not at any other defender"
    );
    assert!(
        r.declare_attackers(&[(p1_bear, AttackTarget::Player(P2))])
            .is_err(),
        "the declare-attackers submission on the alternate defender is rejected"
    );
    let p0_life = life_of(&r, P0);
    r.declare_attackers(&[(p1_bear, AttackTarget::Player(P0))])
        .expect("the required attack on the caster is accepted");
    combat_without_blocks(&mut r, "Taunt 3p: forced attack");
    assert_eq!(
        life_of(&r, P0),
        p0_life - 2,
        "the forced attack landed on the caster"
    );

    // P1's following turn: the requirement has expired.
    advance_to_player_main(&mut r, P1, "Taunt 3p: following turn");
    r.advance_to_phase(Phase::DeclareAttackers);
    expect_declare_prompt(&r, P1, "Taunt 3p: following turn");
    assert!(
        !must_attack(&mut r, p1_bear),
        "Taunt spans exactly the target player's next turn"
    );
    r.declare_attackers(&[])
        .expect("P1 may decline to attack after Taunt expires");
}

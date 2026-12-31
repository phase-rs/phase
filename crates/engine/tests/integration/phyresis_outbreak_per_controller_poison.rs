//! Phyresis Outbreak — {2}{B} Sorcery: "Each opponent gets a poison counter.
//! Then each creature your opponents control gets -1/-1 until end of turn for
//! each poison counter its controller has."
//!
//! "Its controller" is each affected creature's own controller, so the amount
//! is computed per creature (`QuantityRef::SinglePlayerCounter { player:
//! RecipientController }` read by a per-recipient `PumpAll`).
//!
//! Ruling (2023-02-04): "The amount a creature's power and toughness are
//! reduced is determined only once, at the time Phyresis Outbreak resolves. It
//! won't change if that creature's controller later gets more poison counters
//! or if another player takes control of it later in the same turn."
//!
//! Known limit, not covered here: CR 101.4 + CR 616.1 make "each opponent gets
//! a poison counter" one simultaneous event, but the engine's existing
//! per-opponent `GivePlayerCounter` fan-out settles each opponent's counter,
//! including its replacement choice (e.g. Vorinclex, Monstrous Raider), before
//! the next opponent is asked. These tests use boards without counter
//! replacement effects.

use std::ops::ControlFlow;

use crate::support::shared_card_db;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::parser::oracle_ir::diagnostic::OracleDiagnostic;
use engine::types::ability::{
    ControllerRef, Duration, Effect, PlayerFilter, PlayerScope, PtValue, QuantityExpr, QuantityRef,
    TargetFilter, TypedFilter,
};
use engine::types::ability_visit::visit_ability_def;
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaColor;
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

const PHYRESIS_OUTBREAK: &str = "Each opponent gets a poison counter. Then each creature your opponents control gets -1/-1 until end of turn for each poison counter its controller has.";

const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";

// ---------------------------------------------------------------- Harness

fn poison(runner: &GameRunner, player: PlayerId) -> u32 {
    runner.state().players[player.0 as usize].poison_counters
}

fn set_poison(runner: &mut GameRunner, player: PlayerId, count: u32) {
    runner.state_mut().players[player.0 as usize].poison_counters = count;
}

/// Effective power and toughness after the layer system ran during `apply`.
fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let obj = &runner.state().objects[&id];
    (obj.power(Reader::Outside), obj.toughness(Reader::Outside))
}

fn controller(runner: &GameRunner, id: ObjectId) -> PlayerId {
    runner.state().objects[&id].controller
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Cast Phyresis Outbreak through the real cast pipeline and assert the
/// resolution completed (empty stack, back at priority).
fn cast_outbreak(runner: &mut GameRunner, spell: ObjectId) {
    let outcome = runner.cast(spell).resolve();
    assert!(outcome.state().stack.is_empty(), "stack must drain");
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must complete at priority, got {:?}",
        outcome.final_waiting_for()
    );
}

/// Pass priority with an empty stack until `player` holds it, without leaving
/// the current step.
fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    let phase = runner.state().phase;
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        assert!(runner.state().stack.is_empty(), "the stack must be empty");
        runner.pass_holding_team().expect("the holding team passes");
        assert_eq!(
            runner.state().phase,
            phase,
            "passing must not leave {phase:?}"
        );
    }
    panic!(
        "{player:?} never received priority; waiting for {:?}",
        runner.state().waiting_for
    );
}

/// Put the printed Prologue to Phyresis ({1}{U} instant: "Each opponent gets a
/// poison counter. Draw a card.") in `caster`'s hand, with two Islands to pay
/// for it and a card to draw.
fn prologue_in_hand(scenario: &mut GameScenario, caster: PlayerId) -> ObjectId {
    let db = shared_card_db().expect("integration cards");
    let spell = scenario.add_real_card(caster, "Prologue to Phyresis", Zone::Hand, db);
    scenario.add_basic_land(caster, ManaColor::Blue);
    scenario.add_basic_land(caster, ManaColor::Blue);
    scenario.add_card_to_library_top(caster, "Island");
    spell
}

/// `caster` casts Prologue to Phyresis in P0's main phase through the real
/// cast pipeline. Once it resolves, P0 holds priority with an empty stack.
/// CR 117.3b: without shared team turns, the active player receives priority.
/// CR 805.5 + CR 805.5b: in Two-Headed Giant teams have priority, not players,
/// and the active team receives it; the engine records that as P0, a member of
/// the active team, holding it.
fn cast_prologue(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) {
    give_priority(runner, caster);
    runner.cast(spell).resolve();
    assert_eq!(zone(runner, spell), Zone::Graveyard, "Prologue resolved");
    assert!(runner.state().stack.is_empty(), "stack must drain");
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 },
        "the active player, or P0 for the active team, gets priority after resolution"
    );
}

fn recipient_poison_pt() -> PtValue {
    PtValue::Quantity(QuantityExpr::Multiply {
        factor: -1,
        inner: Box::new(QuantityExpr::Ref {
            qty: QuantityRef::SinglePlayerCounter {
                kind: PlayerCounterKind::Poison,
                player: PlayerScope::RecipientController,
            },
        }),
    })
}

// ---------------------------------------------------------------- Tests

/// The verbatim card lowers to a poison fan-out followed by a per-recipient
/// pump whose amount reads each creature's controller's poison counters.
#[test]
fn phyresis_outbreak_parses_per_recipient_controller_poison_count() {
    let parsed = parse_oracle_text(
        PHYRESIS_OUTBREAK,
        "Phyresis Outbreak",
        &[],
        &["Sorcery".to_string()],
        &[],
    );
    let root = parsed
        .abilities
        .first()
        .expect("Phyresis Outbreak must parse a spell ability");

    assert!(
        matches!(
            root.effect.as_ref(),
            Effect::GivePlayerCounter {
                counter_kind: PlayerCounterKind::Poison,
                count: QuantityExpr::Fixed { value: 1 },
                ..
            }
        ),
        "root: {:?}",
        root.effect
    );
    assert_eq!(root.player_scope, Some(PlayerFilter::Opponent));

    let sub = root
        .sub_ability
        .as_deref()
        .expect("the 'Then' sentence must chain as a sub-ability");
    match sub.effect.as_ref() {
        Effect::PumpAll {
            power,
            toughness,
            target,
        } => {
            assert_eq!(*power, recipient_poison_pt());
            assert_eq!(*toughness, recipient_poison_pt());
            assert_eq!(
                *target,
                TargetFilter::Typed(TypedFilter::creature().controller(ControllerRef::Opponent))
            );
        }
        other => panic!("expected PumpAll, got {other:?}"),
    }
    assert_eq!(sub.duration, Some(Duration::UntilEndOfTurn));

    assert!(
        parsed.triggers.is_empty() && parsed.statics.is_empty() && parsed.replacements.is_empty(),
        "a sorcery parses to its spell ability only"
    );
    for def in &parsed.abilities {
        let walk = visit_ability_def(def, &mut |effect| {
            if matches!(effect, Effect::Unimplemented { .. }) {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        assert!(walk.is_continue(), "no Effect::Unimplemented in {def:?}");
    }
    let swallowed: Vec<&OracleDiagnostic> = parsed
        .parse_warnings
        .iter()
        .filter(|w| matches!(w, OracleDiagnostic::SwallowedClause { .. }))
        .collect();
    assert!(
        swallowed.is_empty(),
        "no clause may be swallowed (the 'for each' operand was a DynamicQty swallow): {swallowed:?}"
    );
}

/// CR 608.2c: the poison counters are given before the pump reads them.
/// CR 109.4: "its controller" is each creature's controller — not its owner —
/// so each opponent's creature shrinks by that opponent's own count. CR 806.1:
/// in this free-for-all game each other player is an opponent, but the caster
/// is not their own, so the caster's creature is not affected even though the caster has a poison counter (from P1's Prologue to
/// Phyresis) that a leaking shrink would read. The pump runs once after the
/// opponent fan-out, not once per opponent.
#[test]
fn phyresis_outbreak_scales_by_each_creatures_controllers_poison() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let prologue = prologue_in_hand(&mut scenario, P1);
    let p0_bronto = scenario.add_creature(P0, "Ancient Brontodon", 9, 9).id();
    let p1_bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let p2_bronto = scenario.add_creature(P2, "Ancient Brontodon", 9, 9).id();
    // Owned by P2, controlled by P1: the read follows the controller.
    let borrowed_bronto = scenario
        .add_creature(P2, "Ancient Brontodon", 9, 9)
        .controlled_by(P1)
        .id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P1, 2);
    set_poison(&mut runner, P2, 3);

    // P1's Prologue gives each of P1's opponents, P0 and P2, a counter.
    cast_prologue(&mut runner, P1, prologue);
    assert_eq!(poison(&runner, P0), 1, "the caster now has poison");
    assert_eq!(poison(&runner, P2), 4);
    assert_eq!(poison(&runner, P1), 2);

    cast_outbreak(&mut runner, spell);

    assert_eq!(poison(&runner, P1), 3, "P1 gets a poison counter");
    assert_eq!(poison(&runner, P2), 5, "P2 gets a poison counter");
    assert_eq!(poison(&runner, P0), 1, "the caster gets none");

    assert_eq!(
        pt(&runner, p1_bronto),
        (Some(6), Some(6)),
        "P1 has 3 poison"
    );
    assert_eq!(
        pt(&runner, p2_bronto),
        (Some(4), Some(4)),
        "P2 has 5 poison"
    );
    assert_eq!(
        pt(&runner, borrowed_bronto),
        (Some(6), Some(6)),
        "controller P1's 3 poison, not owner P2's 5"
    );
    assert_eq!(
        pt(&runner, p0_bronto),
        (Some(9), Some(9)),
        "the caster's creature is not affected; a leak would read P0's 1 poison and give 8/8"
    );
}

/// CR 608.2c: "Each opponent gets a poison counter" happens first, so an
/// opponent with no poison counters before the spell still has one when the
/// "Then" sentence counts. CR 613.4c + CR 704.5f: the -X/-X applies in layer
/// 7c, and a creature it leaves at 0 toughness is put into its owner's
/// graveyard.
#[test]
fn phyresis_outbreak_counts_the_new_counter_and_kills_at_zero_toughness() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let clean_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let poisoned_bears = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P2, 1);

    cast_outbreak(&mut runner, spell);

    assert_eq!(poison(&runner, P1), 1, "P1 goes from 0 to 1 poison counter");
    assert_eq!(
        poison(&runner, P2),
        2,
        "P2 goes from 1 to 2 poison counters"
    );
    assert_eq!(zone(&runner, clean_bears), Zone::Battlefield);
    assert_eq!(
        pt(&runner, clean_bears),
        (Some(1), Some(1)),
        "the counter P1 just got is counted; a read before it would leave 2/2"
    );
    assert_eq!(
        zone(&runner, poisoned_bears),
        Zone::Graveyard,
        "CR 704.5f: -2/-2 leaves the Bears at 0 toughness"
    );
}

/// CR 514.2: "until end of turn" effects end in the cleanup step, at the
/// same time damage is removed, so the shrink is still there in the end step
/// and gone by the first priority window of that turn's cleanup step. The
/// poison counters stay: they are counters on the player (CR 122.1), not part
/// of the effect. CR 514.3a: Glint-Horn Buccaneer's printed discard trigger,
/// from the CR 514.1 discard to hand size, opens that cleanup priority window.
#[test]
fn phyresis_outbreak_shrink_ends_at_cleanup_and_poison_stays() {
    let db = shared_card_db().expect("integration cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PostCombatMain);
    // After casting Outbreak P0 holds eight cards, one over the hand size.
    scenario.with_cards_in_hand(
        P0,
        &[
            "Filler 1", "Filler 2", "Filler 3", "Filler 4", "Filler 5", "Filler 6", "Filler 7",
            "Filler 8",
        ],
    );
    let buccaneer = scenario.add_real_card(P0, "Glint-Horn Buccaneer", Zone::Battlefield, db);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P1, 2);
    let turn = runner.state().turn_number;

    cast_outbreak(&mut runner, spell);
    assert_eq!(pt(&runner, bronto), (Some(6), Some(6)), "-3/-3");

    // The end step: the effect has not ended yet.
    runner.advance_to_end_step();
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::End, turn)
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(
        pt(&runner, bronto),
        (Some(6), Some(6)),
        "the -3/-3 lasts through the end step"
    );

    // Cleanup: discard to hand size (CR 514.1), which fires the Buccaneer.
    runner.advance_to_phase(Phase::Cleanup);
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn)
    );
    let discarded = match runner.state().waiting_for.clone() {
        WaitingFor::DiscardToHandSize { player, cards, .. } => {
            assert_eq!(player, P0, "P0 discards to hand size");
            *cards.first().expect("the prompt offers P0's hand")
        }
        other => panic!("expected the cleanup discard prompt, got {other:?}"),
    };
    runner
        .act(GameAction::SelectCards {
            cards: vec![discarded],
        })
        .expect("discard down to hand size");

    // The cleanup step's priority window, opened by the Buccaneer trigger.
    assert_eq!(
        (runner.state().phase, runner.state().turn_number),
        (Phase::Cleanup, turn),
        "still the same turn's cleanup step"
    );
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    );
    assert_eq!(runner.state().stack.len(), 1, "only the Buccaneer trigger");
    assert!(
        matches!(
            &runner.state().stack[0].kind,
            StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == buccaneer
        ),
        "the window belongs to Glint-Horn Buccaneer's trigger, got {:?}",
        runner.state().stack[0].kind
    );
    assert_eq!(
        pt(&runner, bronto),
        (Some(9), Some(9)),
        "CR 514.2: the -3/-3 ended in this cleanup step"
    );
    assert_eq!(poison(&runner, P1), 3, "the poison counter stays");
}

/// CR 810.10 + CR 810.10a: in Two-Headed Giant each player is given poison
/// counters individually, but a player's poison count is the team's total.
/// CR 102.3: the caster's teammate is not an opponent, so the caster's team's
/// creatures are not affected even though that team has two poison counters
/// (from P2's Prologue to Phyresis) that a leaking shrink would read.
#[test]
fn phyresis_outbreak_reads_team_poison_in_two_headed_giant() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let prologue = prologue_in_hand(&mut scenario, P2);
    let p0_bronto = scenario.add_creature(P0, "Ancient Brontodon", 9, 9).id();
    let p1_bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let p2_bronto = scenario.add_creature(P2, "Ancient Brontodon", 9, 9).id();
    let p3_bronto = scenario.add_creature(P3, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P2, 1);

    // P2's Prologue gives each of P2's opponents, P0 and P1, a counter.
    cast_prologue(&mut runner, P2, prologue);
    assert_eq!(poison(&runner, P0), 1, "the caster now has poison");
    assert_eq!(
        poison(&runner, P1),
        1,
        "the caster's teammate now has poison"
    );

    cast_outbreak(&mut runner, spell);

    assert_eq!(poison(&runner, P2), 2, "P2 is given a counter individually");
    assert_eq!(poison(&runner, P3), 1, "P3 is given a counter individually");
    assert_eq!(poison(&runner, P0), 1, "the caster gets none");
    assert_eq!(poison(&runner, P1), 1, "the caster's teammate gets none");

    assert_eq!(
        pt(&runner, p2_bronto),
        (Some(6), Some(6)),
        "P2's poison count is the team total 3"
    );
    assert_eq!(
        pt(&runner, p3_bronto),
        (Some(6), Some(6)),
        "P3's poison count is the team total 3"
    );
    assert_eq!(
        pt(&runner, p0_bronto),
        (Some(9), Some(9)),
        "the caster's creature is not affected; a leak would read the team total 2"
    );
    assert_eq!(
        pt(&runner, p1_bronto),
        (Some(9), Some(9)),
        "the caster's teammate's creature is not affected; a leak would read the team total 2"
    );
}

/// CR 608.2h: the amount is determined once, when the effect is applied, so a
/// later poison counter does not grow the first effect.
#[test]
fn phyresis_outbreak_amount_is_locked_at_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let second = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P1, 1);

    cast_outbreak(&mut runner, first);
    assert_eq!(poison(&runner, P1), 2);
    assert_eq!(pt(&runner, bronto), (Some(7), Some(7)), "first: -2/-2");

    cast_outbreak(&mut runner, second);
    assert_eq!(poison(&runner, P1), 3);
    assert_eq!(
        pt(&runner, bronto),
        (Some(4), Some(4)),
        "first stays -2/-2, second adds -3/-3; a live read would give 3/3"
    );
}

/// CR 608.2h + CR 611.2c: the amount and the affected creature are fixed at
/// resolution, so a later change of control does not change the amount.
#[test]
fn phyresis_outbreak_amount_survives_control_change() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let outbreak = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    let bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P1, 1);

    cast_outbreak(&mut runner, outbreak);
    assert_eq!(poison(&runner, P1), 2);
    assert_eq!(pt(&runner, bronto), (Some(7), Some(7)));

    let outcome = runner.cast(treason).target_object(bronto).resolve();
    assert!(outcome.state().stack.is_empty(), "stack must drain");
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));

    assert_eq!(controller(&runner, bronto), P0, "control changed to P0");
    assert_eq!(
        pt(&runner, bronto),
        (Some(7), Some(7)),
        "still -2/-2; a live read of P0's 0 poison would give 9/9"
    );
}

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

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Duration, Effect, PlayerFilter, PlayerScope, PtValue,
    QuantityExpr, QuantityRef, TargetFilter, TypedFilter,
};
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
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

fn contains_unimplemented(def: &AbilityDefinition) -> bool {
    matches!(*def.effect, Effect::Unimplemented { .. })
        || def
            .sub_ability
            .as_deref()
            .is_some_and(contains_unimplemented)
        || def
            .else_ability
            .as_deref()
            .is_some_and(contains_unimplemented)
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
        !parsed.abilities.iter().any(contains_unimplemented),
        "no Effect::Unimplemented anywhere"
    );
    let dynamic_qty_swallows: Vec<_> = parsed
        .parse_warnings
        .iter()
        .filter(|w| format!("{w:?}").contains("DynamicQty"))
        .collect();
    assert!(
        dynamic_qty_swallows.is_empty(),
        "the 'for each' operand must not be swallowed: {dynamic_qty_swallows:?}"
    );
}

/// CR 608.2c: the poison counters are given before the pump reads them.
/// CR 109.4: "its controller" is each creature's controller — not its owner —
/// so each opponent's creature shrinks by that opponent's own count, and the
/// caster's creature is not affected. The pump runs once after the opponent
/// fan-out, not once per opponent.
#[test]
fn phyresis_outbreak_scales_by_each_creatures_controllers_poison() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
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
    set_poison(&mut runner, P2, 4);

    cast_outbreak(&mut runner, spell);

    assert_eq!(poison(&runner, P1), 3, "P1 gets a poison counter");
    assert_eq!(poison(&runner, P2), 5, "P2 gets a poison counter");
    assert_eq!(poison(&runner, P0), 0, "the caster gets none");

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
        "the caster's creature is not affected"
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

/// CR 514.2: "until end of turn" effects end in the cleanup step, so the
/// creature is back to its printed size next turn. The poison counters stay:
/// they are counters on the player (CR 122.1), not part of the effect.
#[test]
fn phyresis_outbreak_shrink_ends_at_cleanup_and_poison_stays() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P1, 2);

    cast_outbreak(&mut runner, spell);
    assert_eq!(
        pt(&runner, bronto),
        (Some(6), Some(6)),
        "reach guard: -3/-3"
    );

    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1, "the next turn began");

    assert_eq!(
        pt(&runner, bronto),
        (Some(9), Some(9)),
        "the -3/-3 ended in P0's cleanup step"
    );
    assert_eq!(poison(&runner, P1), 3, "the poison counter stays");
}

/// CR 810.10 + CR 810.10a: in Two-Headed Giant each player is given poison
/// counters individually, but a player's poison count is the team's total.
#[test]
fn phyresis_outbreak_reads_team_poison_in_two_headed_giant() {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Phyresis Outbreak", false, PHYRESIS_OUTBREAK)
        .id();
    let p1_bronto = scenario.add_creature(P1, "Ancient Brontodon", 9, 9).id();
    let p2_bronto = scenario.add_creature(P2, "Ancient Brontodon", 9, 9).id();
    let p3_bronto = scenario.add_creature(P3, "Ancient Brontodon", 9, 9).id();
    let mut runner = scenario.build();
    set_poison(&mut runner, P2, 1);

    cast_outbreak(&mut runner, spell);

    assert_eq!(poison(&runner, P2), 2, "P2 is given a counter individually");
    assert_eq!(poison(&runner, P3), 1, "P3 is given a counter individually");
    assert_eq!(poison(&runner, P0), 0, "the caster gets none");
    assert_eq!(poison(&runner, P1), 0, "the caster's teammate gets none");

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
        pt(&runner, p1_bronto),
        (Some(9), Some(9)),
        "the caster's teammate's creature is not affected"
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

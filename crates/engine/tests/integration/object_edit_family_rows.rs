//! CR 120.3e + CR 120.6 + CR 701.26a: marked damage, the deathtouch flag and the tapped state of
//! an extant permanent are journaled as exact object edits, so a repetition's journal slice
//! re-applies them; so are the prepared designation (CR 723.3a), who exiled a card (CR 608.2c), the
//! permissions to cast it (CR 611.2a) and the loyalty abilities activated this turn (CR 606.3).

use engine::analysis::repetition_delta::{
    condition_two_residual_for_tests, repetition_state_diff, slice_between,
};
use engine::game::combat::AttackTarget;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::period_batch::{
    apply_command, apply_slice, BatchRefusal, CommandRefusal, PerformEveryRepetition,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, GameState, LoopDetectionMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::{
    ObjectProvenanceEdit, ResolvedLedgerEdit, ResolvedObjectEdit,
    ResolvedObjectEditReplayInvariantError, ResolvedObjectProvenanceReplayInvariantError,
    ResolvedObjectStatus, ResolvedRulesCommand, ResolvedTurnTally,
};
use engine::types::zones::Zone;

use crate::loop_period_remade_token_source::{make_treasures, settle, take_recorded, Answers};
use crate::play_trace::{activate, cast, names, settle as settle_scored};
use crate::support::shared_card_db;

fn reapplied(from: &GameState, to: &GameState) -> GameState {
    let slice = slice_between(from, to).expect("one turn's journal extends the other");
    let mut state = from.clone();
    assert_eq!(apply_slice(&mut state, &slice), Ok(()));
    state
}

/// The object edits the journal recorded on `object` between the two frames, in order.
fn object_edits(from: &GameState, to: &GameState, object: ObjectId) -> Vec<ResolvedObjectEdit> {
    slice_between(from, to)
        .expect("one turn's journal extends the other")
        .entries
        .iter()
        .filter_map(|entry| match &entry.command {
            Some(ResolvedRulesCommand::ObjectEdit(command))
                if command.object.object_id == object =>
            {
                Some(command.edit.clone())
            }
            _ => None,
        })
        .collect()
}

fn marked(expected_old: u32, new: u32) -> ResolvedObjectEdit {
    ResolvedObjectEdit::MarkedDamage { expected_old, new }
}

fn status(status: ResolvedObjectStatus, expected_old: bool, new: bool) -> ResolvedObjectEdit {
    ResolvedObjectEdit::Status {
        status,
        expected_old,
        new,
    }
}

fn is_deathtouch_edit(edit: &ResolvedObjectEdit) -> bool {
    matches!(
        edit,
        ResolvedObjectEdit::Status {
            status: ResolvedObjectStatus::DealtDeathtouchDamage,
            ..
        }
    )
}

/// Marks `creatures` as under their controller's control since the previous turn (CR 302.6).
fn settle_creatures(runner: &mut GameRunner, creatures: &[ObjectId]) {
    let state = runner.state_mut();
    let previous_turn = state.turn_number.saturating_sub(1);
    for id in creatures {
        let object = state.objects.get_mut(id).expect("placed");
        object.entered_battlefield_turn = Some(previous_turn);
        object.summoning_sick = false;
    }
}

/// Drives P0's attack with `attackers` at P1 through combat damage, with `blocks` declared;
/// returns the frame right after blockers are declared.
fn run_combat(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
) -> GameState {
    let mut before_damage = None;
    for _ in 0..400 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            return before_damage.expect("blockers were declared");
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::DeclareAttackers { .. } => {
                let attacks: Vec<_> = attackers
                    .iter()
                    .map(|&id| (id, AttackTarget::Player(P1)))
                    .collect();
                runner
                    .declare_attackers(&attacks)
                    .expect("declare attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(blocks).expect("declare blockers");
                before_damage = Some(runner.state().clone());
            }
            other => panic!("unexpected prompt during combat: {other:?}"),
        }
    }
    panic!("combat did not finish");
}

/// Four players at 40 life with Smaug the Impenetrable ("Whenever Smaug is dealt noncombat
/// damage, create that many Treasure tokens."), Mayhem Devil ("Whenever a player sacrifices a
/// permanent, this creature deals 1 damage to any target.") and one Treasure under P0; returns
/// the board after one cycle, at its offer, with Smaug.
fn smaug_offer() -> (GameState, ObjectId, Answers) {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new_n_player(4, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for seat in 0..4 {
        scenario.with_life(PlayerId(seat), 40);
    }
    let smaug = scenario.add_real_card(P0, "Smaug the Impenetrable", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Mayhem Devil", Zone::Battlefield, db);
    let mut state = scenario.build().state().clone();
    make_treasures(&mut state, P0, 1);
    state.loop_detection = LoopDetectionMode::Interactive;
    let answers = Answers {
        color: ManaType::Red,
        aim: Some(TargetRef::Object(smaug)),
        cost: None,
        accept: true,
    };
    treasure_cycle(&mut state, &answers);
    assert!(
        matches!(state.waiting_for, WaitingFor::LoopShortcut { .. }),
        "reach: the Smaug loop is offered"
    );
    (state, smaug, answers)
}

/// P0's oldest untapped Treasure sacrificed for mana (CR 111.10a), then the stack.
fn treasure_cycle(state: &mut GameState, answers: &Answers) {
    let treasure = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.name == "Treasure" && object.controller == P0
        })
        .min()
        .expect("a Treasure");
    let ability_index = state.objects[&treasure]
        .abilities
        .iter()
        .position(is_mana_ability)
        .expect("a mana ability");
    engine::game::engine::apply(
        state,
        P0,
        GameAction::ActivateAbility {
            source_id: treasure,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
    )
    .expect("the Treasure's mana ability");
    settle(state, answers);
}

/// CR 120.3e: Mayhem Devil's 1 damage marked on Smaug each repetition re-applies from the
/// journal, so condition 2's residual holds only the unrouted fields.
#[test]
fn the_smaug_residual_holds_no_marked_damage() {
    let (offer, smaug, _) = smaug_offer();
    let mut state = offer;
    engine::game::perf_counters::take_repetition_captures();
    engine::game::perf_counters::arm_repetition_capture();
    {
        let _every = PerformEveryRepetition::enter();
        take_recorded(&mut state, 3);
    }
    let captures = engine::game::perf_counters::take_repetition_captures();
    assert_eq!(captures.len(), 3, "reach: every repetition captured");
    for capture in &captures {
        assert_eq!(
            capture.end.objects[&smaug].damage_marked(Reader::Outside),
            capture.start.objects[&smaug].damage_marked(Reader::Outside) + 1,
            "reach: the Devil marks 1 on Smaug each repetition"
        );
    }
    let residual: Vec<String> = condition_two_residual_for_tests(
        [&captures[0].start, &captures[1].start, &captures[2].start],
        GameState::clone,
        P0,
    )
    .expect("the repetitions measure and re-apply")
    .iter()
    .map(ToString::to_string)
    .collect();
    assert!(residual.is_empty(), "{residual:?}");
}

/// CR 603.10a: Mayhem Devil's trigger looks back at each sacrifice through routed last known
/// information, so the Smaug take applies its middle repetitions and reaches the cards' reading:
/// one red mana and one damage on Smaug a cycle (CR 120.3e), one Treasure remade, no life lost.
#[test]
fn the_smaug_take_applies_its_middle_repetitions() {
    let (offer, smaug, _) = smaug_offer();
    let mut state = offer;
    let from = engine::game::perf_counters::take_cost_records().len();
    take_recorded(&mut state, 5);
    let record = engine::game::perf_counters::take_cost_records()
        .into_iter()
        .nth(from)
        .expect("the take recorded its cost");
    assert_eq!(record.applied, 2);
    assert!(state.players.iter().all(|player| player.life == 40));
    assert_eq!(state.players[0].mana_pool.count_color(ManaType::Red), 6);
    let treasures = state
        .battlefield
        .iter()
        .filter(|id| state.objects[*id].is_token && state.objects[*id].controller == P0)
        .count();
    assert_eq!(treasures, 1);
    assert_eq!(state.objects[&smaug].damage_marked(Reader::Outside), 6);
}

/// P0's `attacker` attacks and P1's Smaug the Impenetrable ("Flying, indestructible, haste")
/// blocks it; returns the frame after blockers, the end of combat and Smaug.
fn blocked_by_smaug(attacker_name: &str) -> (GameState, GameState, ObjectId) {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, attacker_name, Zone::Battlefield, db);
    let smaug = scenario.add_real_card(P1, "Smaug the Impenetrable", Zone::Battlefield, db);
    let mut runner = scenario.build();
    settle_creatures(&mut runner, &[attacker, smaug]);
    let before = run_combat(&mut runner, &[attacker], &[(smaug, attacker)]);
    (before, runner.state().clone(), smaug)
}

/// CR 120.3e + CR 702.2b: Acidic Slime ("Deathtouch …") deals 2 to the blocking Smaug,
/// which stays (CR 702.12b); the mark and the flag re-apply from the frame before damage.
#[test]
fn deathtouch_combat_damage_marks_and_flags_through_the_journal() {
    let (before, after, smaug) = blocked_by_smaug("Acidic Slime");
    let live = &after.objects[&smaug];
    assert_eq!(live.zone, Zone::Battlefield);
    assert_eq!(live.damage_marked(Reader::Outside), 2);
    let edits = object_edits(&before, &after, smaug);
    assert!(edits.contains(&marked(0, 2)), "{edits:?}");
    assert!(
        edits.contains(&status(
            ResolvedObjectStatus::DealtDeathtouchDamage,
            false,
            true
        )),
        "{edits:?}"
    );
    let replayed = &reapplied(&before, &after).objects[&smaug];
    assert_eq!(
        replayed.damage_marked(Reader::Outside),
        live.damage_marked(Reader::Outside)
    );
    assert_eq!(
        replayed.dealt_deathtouch_damage,
        live.dealt_deathtouch_damage
    );
}

/// Grizzly Bears (no rules text) deals 2 to the blocking Smaug: marked, and no
/// deathtouch flag is edited.
#[test]
fn combat_damage_without_deathtouch_edits_no_flag() {
    let (before, after, smaug) = blocked_by_smaug("Grizzly Bears");
    let edits = object_edits(&before, &after, smaug);
    assert!(edits.contains(&marked(0, 2)), "reach: {edits:?}");
    assert!(!edits.iter().any(is_deathtouch_edit), "{edits:?}");
}

/// P0 casts Flame Spill ("Flame Spill deals 4 damage to target creature. Excess damage is dealt
/// to that creature's controller instead.") at P1's Darksteel Myr ("Indestructible …"); returns
/// the frame before the cast, the frame with it on the stack, the frame after it resolves, and
/// Myr.
fn flame_spill_at_myr() -> (GameState, GameState, GameState, ObjectId) {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spill = scenario.add_real_card(P0, "Flame Spill", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let myr = scenario.add_real_card(P1, "Darksteel Myr", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let cast = runner.cast(spill).target_objects(&[myr]).commit();
    let on_stack = cast.state().clone();
    let after = cast.resolve().state().clone();
    (before, on_stack, after, myr)
}

/// CR 120.4a: lethal damage for Darksteel Myr's toughness 1 is 1, so Myr keeps 1 of Flame Spill's
/// 4 and its controller is dealt 3.
#[test]
fn an_excess_redirect_marks_only_the_lethal_portion_through_the_journal() {
    let (before, _, after, myr) = flame_spill_at_myr();
    assert_eq!(after.objects[&myr].zone, Zone::Battlefield);
    assert_eq!(
        after.objects[&myr].damage_marked(Reader::Outside),
        1,
        "reach"
    );
    assert_eq!(after.players[1].life, before.players[1].life - 3, "reach");
    assert_eq!(object_edits(&before, &after, myr), [marked(0, 1)]);
    assert_eq!(
        reapplied(&before, &after).objects[&myr].damage_marked(Reader::Outside),
        1
    );
}

/// CR 120.3e + CR 120.6: Flame Spill's resolution slice re-applied onto its own frame with Myr
/// already holding the 1 damage the resolution leaves finds 1 where its first mark expects 0, so
/// the replay is refused instead of marking from a grown amount.
#[test]
fn a_replayed_mark_refuses_a_grown_amount() {
    let (_, on_stack, after, myr) = flame_spill_at_myr();
    assert_eq!(
        after.objects[&myr].damage_marked(Reader::Outside),
        1,
        "reach"
    );
    let slice = slice_between(&on_stack, &after).expect("one turn's journal extends the other");
    assert_eq!(
        apply_slice(&mut on_stack.clone(), &slice),
        Ok(()),
        "reach: the slice applies from its own frame"
    );
    let mut grown = on_stack.clone();
    grown
        .objects
        .get_mut(&myr)
        .expect("Myr")
        .set_damage_marked(after.objects[&myr].damage_marked(Reader::Outside));
    let refused = apply_slice(&mut grown, &slice);
    assert!(
        matches!(
            refused,
            Err(BatchRefusal::Command {
                refusal: CommandRefusal::ObjectEdit(
                    ResolvedObjectEditReplayInvariantError::MarkedDamagePreconditionMismatch {
                        expected: 0,
                        found: 1,
                    }
                ),
                ..
            })
        ),
        "{refused:?}"
    );
}

/// CR 120.3d + CR 702.2b: Acidic Slime equipped with Grafted Exoskeleton ("Equipped creature
/// gets +2/+2 and has infect. …") deals its damage to the blocking Smaug as -1/-1 counters
/// (CR 702.90c), which still sets the deathtouch flag.
#[test]
fn infect_deathtouch_damage_flags_through_the_journal() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let slime = scenario.add_real_card(P0, "Acidic Slime", Zone::Battlefield, db);
    let exoskeleton = scenario.add_real_card(P0, "Grafted Exoskeleton", Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    }
    let smaug = scenario.add_real_card(P1, "Smaug the Impenetrable", Zone::Battlefield, db);
    let mut runner = scenario.build();
    settle_creatures(&mut runner, &[slime, smaug]);
    runner
        .act(GameAction::ActivateAbility {
            source_id: exoskeleton,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Equip {2}");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(slime)),
            })
            .expect("equip Acidic Slime");
    }
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&exoskeleton].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(slime)),
        "reach: the Exoskeleton is on the Slime"
    );
    let before = run_combat(&mut runner, &[slime], &[(smaug, slime)]);
    let after = runner.state().clone();
    let live = &after.objects[&smaug];
    assert_eq!(live.zone, Zone::Battlefield);
    assert_eq!(
        live.counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied(),
        Some(4),
        "reach: infect damage took the counter arm"
    );
    assert_eq!(live.damage_marked(Reader::Outside), 0);
    let edits = object_edits(&before, &after, smaug);
    assert!(
        edits.contains(&status(
            ResolvedObjectStatus::DealtDeathtouchDamage,
            false,
            true
        )),
        "{edits:?}"
    );
    assert_eq!(
        reapplied(&before, &after).objects[&smaug].dealt_deathtouch_damage,
        live.dealt_deathtouch_damage
    );
}

/// CR 701.19a: Regenerate ("Regenerate target creature. …") on Grizzly Bears, then Shock
/// ("Shock deals 2 damage to any target."): the shield taps it and heals all damage on it.
#[test]
fn regeneration_heals_and_taps_through_the_journal() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let regenerate = scenario.add_real_card(P0, "Regenerate", Zone::Hand, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    for land in ["Forest", "Forest", "Mountain", "Mountain"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.cast(regenerate).target_objects(&[bears]).resolve();
    let before = runner.state().clone();
    let outcome = runner.cast(shock).target_objects(&[bears]).resolve();
    assert!(
        outcome.events().iter().any(
            |event| matches!(event, GameEvent::Regenerated { object_id } if *object_id == bears)
        ),
        "reach: the regeneration shield was used"
    );
    let after = outcome.state().clone();
    let live = &after.objects[&bears];
    assert_eq!(live.zone, Zone::Battlefield);
    assert!(live.tapped);
    assert_eq!(live.damage_marked(Reader::Outside), 0);
    let replayed = &reapplied(&before, &after).objects[&bears];
    assert!(replayed.tapped);
    assert_eq!(replayed.damage_marked(Reader::Outside), 0);
    assert!(!replayed.dealt_deathtouch_damage);
}

/// CR 702.89a: Grizzly Bears enchanted by Hyena Umbra ("Enchanted creature gets +1/+1 … Umbra
/// armor …") is dealt 3 by Lightning Bolt ("Lightning Bolt deals 3 damage to any target."); the
/// Umbra is destroyed instead and all damage is removed from the Bears.
#[test]
fn umbra_armor_heals_through_the_journal() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let umbra = scenario.add_real_card(P0, "Hyena Umbra", Zone::Hand, db);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    for land in ["Plains", "Mountain"] {
        scenario.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mut runner = scenario.build();
    runner.cast(umbra).target_objects(&[bears]).resolve();
    let before = runner.state().clone();
    let after = runner
        .cast(bolt)
        .target_objects(&[bears])
        .resolve()
        .state()
        .clone();
    assert_eq!(after.objects[&bears].zone, Zone::Battlefield);
    assert_eq!(after.objects[&umbra].zone, Zone::Graveyard, "reach");
    assert_eq!(after.objects[&bears].damage_marked(Reader::Outside), 0);
    assert_eq!(
        reapplied(&before, &after).objects[&bears].damage_marked(Reader::Outside),
        0
    );
}

/// CR 508.1f + CR 702.20a: Grizzly Bears becomes tapped as it attacks; Serra Angel ("Flying /
/// Vigilance …") attacks untapped and journals no tap.
#[test]
fn the_attack_tap_is_journaled_and_vigilance_skips_it() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P0, "Serra Angel", Zone::Battlefield, db);
    let mut runner = scenario.build();
    settle_creatures(&mut runner, &[bears, angel]);
    runner.advance_to_combat();
    for _ in 0..8 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    let before = runner.state().clone();
    runner
        .declare_attackers(&[
            (bears, AttackTarget::Player(P1)),
            (angel, AttackTarget::Player(P1)),
        ])
        .expect("declare attackers");
    let after = runner.state().clone();
    assert!(
        after
            .combat
            .as_ref()
            .is_some_and(|combat| combat.attackers.iter().any(|a| a.object_id == angel)),
        "reach: Serra Angel attacks"
    );
    assert!(!after.objects[&angel].tapped);
    assert_eq!(
        object_edits(&before, &after, bears),
        [status(ResolvedObjectStatus::Tapped, false, true)]
    );
    assert!(object_edits(&before, &after, angel).is_empty());
    assert!(reapplied(&before, &after).objects[&bears].tapped);
}

/// CR 614.1c + CR 614.1d + CR 614.12: Clone ("You may have this creature enter as a copy of
/// any creature on the battlefield.") copying Diregraf Ghoul ("This creature enters tapped.")
/// enters tapped.
#[test]
fn a_copy_entering_tapped_is_journaled() {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let ghoul = scenario.add_real_card(P1, "Diregraf Ghoul", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let before = runner.state().clone();
    let after = runner
        .cast(clone)
        .replacement_choice(0)
        .copy_target(ghoul)
        .resolve()
        .state()
        .clone();
    let entered = after
        .battlefield
        .iter()
        .copied()
        .find(|id| *id != ghoul && after.objects[id].name == "Diregraf Ghoul")
        .expect("reach: the Clone entered as a copy of Diregraf Ghoul");
    assert!(after.objects[&entered].tapped);
    assert!(object_edits(&before, &after, entered).contains(&status(
        ResolvedObjectStatus::Tapped,
        false,
        true
    )));
    assert!(reapplied(&before, &after).objects[&entered].tapped);
}

/// The five commands the rows below look for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Family {
    PermanentLoyalty,
    PlayerLoyalty,
    Prepared,
    ExiledBy,
    CastingPermissions,
}

fn family(command: &ResolvedRulesCommand) -> Option<Family> {
    match command {
        ResolvedRulesCommand::LedgerEdit(command) => match &command.edit {
            ResolvedLedgerEdit::TurnTally { tally, .. } => match tally {
                ResolvedTurnTally::PermanentLoyalty { .. } => Some(Family::PermanentLoyalty),
                ResolvedTurnTally::PlayerLoyalty { .. } => Some(Family::PlayerLoyalty),
                _ => None,
            },
            _ => None,
        },
        ResolvedRulesCommand::ObjectEdit(command) => match command.edit {
            ResolvedObjectEdit::Status {
                status: ResolvedObjectStatus::Prepared,
                ..
            } => Some(Family::Prepared),
            _ => None,
        },
        ResolvedRulesCommand::ObjectProvenance(command) => match command.edit {
            ObjectProvenanceEdit::ExiledBy { .. } => Some(Family::ExiledBy),
            ObjectProvenanceEdit::CastingPermissions { .. } => Some(Family::CastingPermissions),
            _ => None,
        },
        _ => None,
    }
}

/// The families of the commands the journal recorded between the two frames, in order.
fn recorded(from: &GameState, to: &GameState) -> Vec<Family> {
    slice_between(from, to)
        .expect("one turn's journal extends the other")
        .entries
        .iter()
        .filter_map(|entry| family(entry.command.as_ref()?))
        .collect()
}

/// Asserts that the slice between the two frames holds the commands of `expected`, in order, and
/// that re-applying it to the first leaves each object and the players' loyalty counts as in the
/// second.
fn assert_reapplies(from: &GameState, to: &GameState, expected: &[Family]) {
    let mut found = recorded(from, to);
    found.retain(|family| expected.contains(family));
    assert_eq!(found, expected, "reach: the slice's commands");
    let mut residue = repetition_state_diff(&reapplied(from, to), to);
    residue
        .retain(|left| ["objects", "loyalty_abilities_activated_this_turn"].contains(&left.field));
    assert_eq!(residue, vec![]);
}

/// P0's cards on the battlefield and in hand, with `lands`, at the first main phase.
fn board_of(battlefield: &[&str], hand: &[&str], lands: &[(&str, usize)]) -> GameRunner {
    let db = shared_card_db().expect("the card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for name in battlefield {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    for name in hand {
        scenario.add_real_card(P0, name, Zone::Hand, db);
    }
    for &(land, count) in lands {
        for _ in 0..count {
            scenario.add_real_card(P0, land, Zone::Battlefield, db);
        }
    }
    scenario.build()
}

/// The object named `name` that is no token.
fn printed(state: &GameState, name: &str) -> ObjectId {
    state
        .objects
        .values()
        .find(|object| object.name == name && !object.is_token)
        .map(|object| object.id)
        .unwrap_or_else(|| panic!("{name} is in the game"))
}

/// Casts `name` and resolves the stack, preferring the answers that name `chosen`.
fn cast_and_settle(runner: &mut GameRunner, name: &str, chosen: &[ObjectId]) {
    let card = printed(runner.state(), name);
    cast(runner, card, Vec::new(), CastPaymentMode::Auto);
    settle_scored(runner, &names(chosen));
}

/// Saheeli Rai's "[−2]: Create a token that's a copy of target artifact or creature you control"
/// activated at Felidar Guardian; the token's "you may exile another target permanent you control,
/// then return that card" is accepted at Saheeli when `blinks` and declined otherwise.
fn saheeli_copies(runner: &mut GameRunner, blinks: bool) {
    let saheeli = printed(runner.state(), "Saheeli Rai");
    let guardian = printed(runner.state(), "Felidar Guardian");
    let copy = runner.state().objects[&saheeli]
        .abilities
        .iter()
        .position(|ability| {
            (ability.description.as_deref()).is_some_and(|text| text.contains("Create a token"))
        })
        .expect("Saheeli's second ability");
    activate(runner, saheeli, copy);
    settle_scored(runner, &|action| match action {
        GameAction::DecideOptionalEffect { accept } => i32::from(*accept == blinks),
        action => names(&[saheeli])(action) * 2 + names(&[guardian])(action),
    });
}

/// The board before Saheeli's first activation, after its token blinked her, and after her second
/// one.
fn saheeli_twice() -> [GameState; 3] {
    let mut runner = board_of(
        &["Felidar Guardian"],
        &["Saheeli Rai"],
        &[("Island", 1), ("Mountain", 2)],
    );
    cast_and_settle(&mut runner, "Saheeli Rai", &[]);
    let start = runner.state().clone();
    saheeli_copies(&mut runner, true);
    let blinked = runner.state().clone();
    saheeli_copies(&mut runner, false);
    [start, blinked, runner.state().clone()]
}

/// CR 606.3 + CR 400.7: each of Saheeli Rai's activations counts for her and for P0 through the
/// journal, and a returned Saheeli has activated none while P0 has.
#[test]
fn a_loyalty_activation_counts_through_the_journal() {
    let [start, blinked, end] = saheeli_twice();
    let saheeli = printed(&start, "Saheeli Rai");
    let counts = |state: &GameState| {
        (
            state.objects[&saheeli].loyalty_activations_this_turn,
            state
                .loyalty_abilities_activated_this_turn
                .get(&P0)
                .copied(),
        )
    };
    assert_eq!(counts(&start), (0, None));
    assert_eq!(counts(&blinked), (0, Some(1)));
    assert_eq!(counts(&end), (1, Some(2)));
    for (from, to, activations) in [
        (&start, &blinked, 1),
        (&blinked, &end, 1),
        (&start, &end, 2),
    ] {
        assert_reapplies(
            from,
            to,
            &[Family::PermanentLoyalty, Family::PlayerLoyalty].repeat(activations),
        );
    }
}

/// Blazing Firesinger in hand, resolved, after its Seething Song copy is cast, and after Cloudshift
/// returned it.
fn firesinger_prepared_and_cast() -> [GameState; 4] {
    let mut runner = board_of(
        &[],
        &["Blazing Firesinger", "Cloudshift"],
        &[("Mountain", 6), ("Plains", 1)],
    );
    let firesinger = printed(runner.state(), "Blazing Firesinger");
    let hand = runner.state().clone();
    cast_and_settle(&mut runner, "Blazing Firesinger", &[]);
    let prepared = runner.state().clone();
    runner
        .act(GameAction::CastPreparedCopy { source: firesinger })
        .expect("the prepared spell's copy is cast");
    settle_scored(&mut runner, &|_| 0);
    let song = runner.state().clone();
    cast_and_settle(&mut runner, "Cloudshift", &[firesinger]);
    [hand, prepared, song, runner.state().clone()]
}

/// CR 723.3a + CR 723.3c: Blazing Firesinger's designation is given as it enters and taken as the
/// copy of its spell is cast, both through the journal.
#[test]
fn the_prepared_designation_is_given_and_taken_through_the_journal() {
    let [hand, prepared, song, returned] = firesinger_prepared_and_cast();
    let firesinger = printed(&hand, "Blazing Firesinger");
    let is_prepared = |state: &GameState| state.objects[&firesinger].prepared.is_some();
    assert_eq!(
        [&hand, &prepared, &song, &returned].map(is_prepared),
        [false, true, false, true]
    );
    for (from, to) in [(&hand, &prepared), (&prepared, &song), (&song, &returned)] {
        assert_reapplies(from, to, &[Family::Prepared]);
    }
}

/// Appa, Steadfast Guardian in hand beside Grizzly Bears and Ornithopter, after its trigger
/// airbent both, and after the Bears are cast from exile for {2}.
fn appa_airbends_and_recasts() -> [GameState; 3] {
    let mut runner = board_of(
        &["Grizzly Bears", "Ornithopter"],
        &["Appa, Steadfast Guardian"],
        &[("Plains", 6)],
    );
    let airbent = ["Grizzly Bears", "Ornithopter"].map(|name| printed(runner.state(), name));
    let hand = runner.state().clone();
    cast_and_settle(&mut runner, "Appa, Steadfast Guardian", &airbent);
    let exiled = runner.state().clone();
    cast_and_settle(&mut runner, "Grizzly Bears", &[]);
    [hand, exiled, runner.state().clone()]
}

/// CR 608.2c + CR 611.2a + CR 118.9: Appa's "Exile them. While each one is exiled, its owner may
/// cast it for {2} rather than its mana cost." stamps who exiled each card and the permission to
/// cast it through the journal.
#[test]
fn an_airbent_cards_exiler_and_permission_are_journaled() {
    let [hand, exiled, recast] = appa_airbends_and_recasts();
    for name in ["Grizzly Bears", "Ornithopter"] {
        let card = &exiled.objects[&printed(&exiled, name)];
        assert_eq!(card.zone, Zone::Exile, "reach: {name} is airbent");
        assert_eq!(card.exiled_by, Some(P0), "{name}");
        assert_eq!(card.casting_permissions.len(), 1, "{name}");
    }
    let bears = &recast.objects[&printed(&recast, "Grizzly Bears")];
    assert_eq!(
        bears.zone,
        Zone::Battlefield,
        "reach: the Bears are cast again"
    );
    let stamped = recorded(&hand, &exiled);
    for family in [Family::ExiledBy, Family::CastingPermissions] {
        let stamps = stamped.iter().filter(|stamp| **stamp == family).count();
        assert_eq!(stamps, 2, "reach: {family:?} in {stamped:?}");
    }
    assert_reapplies(&hand, &exiled, &stamped);
    assert_reapplies(&exiled, &recast, &[]);
}

/// CR 400.7: each of these commands is refused where the value it replaces is no longer there, and
/// where the object it names has become another, and leaves the state as it was.
#[test]
fn a_replayed_stamp_refuses_another_value_and_an_old_occurrence() {
    let [start, blinked, _] = saheeli_twice();
    let [_, prepared, song, returned] = firesinger_prepared_and_cast();
    let [hand, exiled, recast] = appa_airbends_and_recasts();
    let bears = printed(&hand, "Grizzly Bears");
    let mut seen = std::collections::BTreeSet::new();
    for (from, to, later) in [
        (&start, &blinked, &blinked),
        (&prepared, &song, &returned),
        (&hand, &exiled, &recast),
    ] {
        let mut state = from.clone();
        for entry in &slice_between(from, to).expect("one turn").entries {
            let Some(command) = &entry.command else {
                continue;
            };
            assert_eq!(apply_command(&mut state, command), Ok(()), "{command:?}");
            let Some(family) = family(command) else {
                continue;
            };
            seen.insert(family);
            let mut twice = state.clone();
            assert!(apply_command(&mut twice, command).is_err(), "{command:?}");
            assert_eq!(repetition_state_diff(&twice, &state), vec![], "{family:?}");

            let mut old = later.clone();
            let refused = apply_command(&mut old, command);
            assert_eq!(repetition_state_diff(&old, later), vec![], "{family:?}");
            match (family, command) {
                (Family::PlayerLoyalty, _) => {}
                (Family::PermanentLoyalty, ResolvedRulesCommand::LedgerEdit(_)) => assert!(
                    refused.is_err(),
                    "the returned Saheeli's own count is 0 too: {refused:?}"
                ),
                (Family::Prepared, _) => assert!(
                    matches!(
                        refused,
                        Err(CommandRefusal::ObjectEdit(
                            ResolvedObjectEditReplayInvariantError::StaleObject { .. }
                        ))
                    ),
                    "{refused:?}"
                ),
                (_, ResolvedRulesCommand::ObjectProvenance(stamp)) => assert!(
                    stamp.object.object_id != bears
                        || matches!(
                            refused,
                            Err(CommandRefusal::ObjectProvenance(
                                ResolvedObjectProvenanceReplayInvariantError::StaleObject { .. }
                            ))
                        ),
                    "{refused:?}"
                ),
                (family, command) => panic!("{family:?}: {command:?}"),
            }
        }
    }
    assert_eq!(
        seen.into_iter().collect::<Vec<_>>(),
        [
            Family::PermanentLoyalty,
            Family::PlayerLoyalty,
            Family::Prepared,
            Family::ExiledBy,
            Family::CastingPermissions,
        ],
        "reach: each command was applied"
    );
}

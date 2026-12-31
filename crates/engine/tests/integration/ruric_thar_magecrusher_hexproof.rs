//! Ruric Thar, Magecrusher: "Ruric Thar has hexproof as long as they haven't
//! dealt combat damage yet."
//!
//! CR 702.11b: hexproof stops only spells and abilities the permanent's
//! opponents control. CR 613.1f: the grant is a layer-6 ability-adding effect
//! gated on `Not(SourceHasDealtDamage { kind: CombatOnly })`. CR 120.2a: combat
//! damage (to a player or a creature) ends the gate; CR 120.2b: damage dealt as
//! the effect of a spell or ability is noncombat damage and does not. CR 120.8:
//! 0 damage is not dealt. CR 400.7: a permanent that leaves and returns is a new
//! object with no damage history.
//!
//! Every row drives the production pipeline: targeting through a real cast
//! (`TargetSelection` legal targets, then `CancelCast`), combat through
//! declare-attackers / declare-blockers / the combat-damage step. R10 drives a
//! Horde combat whose damage leg pauses on a CR 616.1 replacement ordering and
//! resumes through the combat Phase C remnant. R11-R19 drive infect / toxic
//! damage whose poison-counter RESULT (CR 120.4c) pauses on a Vorinclex
//! ordering choice: the damage is already dealt (CR 120.4b), so its fact is
//! recorded once at the pause and the combat batch parks on the prompt.

use engine::database::card_db::CardDatabase;
use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::has_hexproof;
use engine::game::layers::flush_layers;
use engine::game::object_reads::Reader;
use engine::game::printed_cards::{
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{apply_resolved_zone_change, move_to_zone};
use engine::types::ability::{ContinuousModification, StaticCondition, StaticDefinition};
use engine::types::ability::{DamageKindFilter, TargetRef};
use engine::types::ability::{
    QuantityModification, ReplacementDefinition, ReplacementMode, ReplacementPlayerScope,
};
use engine::types::actions::GameAction;
use engine::types::card::PrintedCardRef;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::{ChallengeDeck, FormatConfig};
use engine::types::game_state::{CastPaymentMode, DamagePostLossStage, GameState, WaitingFor};
use engine::types::game_state::{
    DamageRecord, PersistedGameState, PersistedRestoreError, PersistedRestoreFinalization,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::Phase;
use engine::types::player::{PlayerCounterKind, PlayerId};
use engine::types::proposed_event::{CounterPlacement, ProposedEvent};
use engine::types::replacements::ReplacementEvent;
use engine::types::resolved_commands::{
    ResolvedRulesCommand, ResolvedZoneChangeCommand, ResolvedZoneChangeReplayInvariantError,
};
use engine::types::zones::Zone;
use serde_json::{json, Map, Value};

use crate::support::shared_card_db;

/// Verbatim Oracle text of Ruric Thar, Magecrusher (Reality Fracture).
const RURIC_ORACLE_TEXT: &str = "This spell can't be countered.\nReach, vigilance, trample\nRuric Thar has hexproof as long as they haven't dealt combat damage yet. (They can't be the target of spells or abilities your opponents control.)";
const RURIC_NAME: &str = "Ruric Thar, Magecrusher";
const RURIC_KEYWORDS: &[&str] = &["Reach", "Vigilance", "Trample"];

/// Verbatim Oracle text of Rabid Bite: the Ruric creature itself is the source
/// of this noncombat damage (CR 120.2b).
const RABID_BITE: &str =
    "Target creature you control deals damage equal to its power to target creature you don't control.";

/// Verbatim current Oracle text of Prodigal Pyromancer (an opponent's activated
/// ability).
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";

fn add_ruric(scenario: &mut GameScenario, controller: PlayerId, power: i32) -> ObjectId {
    scenario
        .add_creature(controller, RURIC_NAME, power, 7)
        .from_oracle_text_with_keywords(RURIC_KEYWORDS, RURIC_ORACLE_TEXT)
        .id()
}

/// A scenario in precombat main with seeded libraries (CR 704.5b) and one
/// Lightning Bolt in each player's hand.
fn base_scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    scenario.with_library_top(P1, &["Library A", "Library B", "Library C"]);
    scenario
}

/// Give `caster` priority through the public pass (stack empty), cast its
/// Lightning Bolt, read the legal targets of the single target slot, and cancel
/// the cast so the bolt returns to hand.
fn bolt_legal_targets(runner: &mut GameRunner, caster: PlayerId, bolt: ObjectId) -> Vec<TargetRef> {
    if runner.state().priority_player != caster {
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority to the probing caster");
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == caster),
        "{caster:?} must hold priority to probe, got {:?}",
        runner.state().waiting_for
    );
    let card_id = runner.state().objects[&bolt].card_id;
    let result = runner
        .act(GameAction::CastSpell {
            object_id: bolt,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the probing bolt (players are always legal targets)");
    let WaitingFor::TargetSelection { target_slots, .. } = &result.waiting_for else {
        panic!("expected TargetSelection, got {:?}", result.waiting_for);
    };
    let legal = target_slots[0].legal_targets.clone();
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the probe");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Hand,
        "the cancelled probe bolt returns to hand"
    );
    legal
}

/// Asserts the probe reached real targeting (a player is legal) and returns
/// whether `object` was a legal target.
fn can_target(legal: &[TargetRef], object: ObjectId, reach_player: PlayerId) -> bool {
    assert!(
        legal.contains(&TargetRef::Player(reach_player)),
        "reach-guard: {reach_player:?} must be a legal bolt target, got {legal:?}"
    );
    legal.contains(&TargetRef::Object(object))
}

/// Attack with `attackers` (all at P1), declare `blocks`, and run combat damage.
fn run_combat(runner: &mut GameRunner, attackers: &[ObjectId], blocks: &[(ObjectId, ObjectId)]) {
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&a| (a, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("attack declaration must succeed");
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .declare_blockers(blocks)
            .expect("block declaration must succeed");
    } else {
        assert!(
            blocks.is_empty(),
            "blocks requested but no DeclareBlockers prompt: {:?}",
            runner.state().waiting_for
        );
    }
    for (blocker, attacker) in blocks {
        let combat = runner.state().combat.as_ref().expect("combat state");
        assert!(
            combat
                .blocker_assignments
                .get(attacker)
                .is_some_and(|bs| bs.contains(blocker)),
            "the block {blocker:?} -> {attacker:?} must be registered"
        );
    }
    runner.combat_damage();
}

fn dealt(runner: &GameRunner, id: ObjectId, kind: DamageKindFilter) -> bool {
    runner.state().objects[&id].dealt_damage_kinds.has(kind)
}

/// W5 invariant: the `Any` id set and the object's kind latch agree.
fn assert_stores_agree(runner: &GameRunner, id: ObjectId) {
    assert_eq!(
        runner.state().objects_that_dealt_damage.contains(&id),
        !runner.state().objects[&id].dealt_damage_kinds.is_empty(),
        "Any id set and object kind latch must agree"
    );
}

/// R1 - CR 702.11b: before Ruric has dealt damage, an opponent's spell cannot
/// target it, while its controller's can.
#[test]
fn r1_opponent_cannot_target_before_damage_controller_can() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let own_bolt = scenario.add_bolt_to_hand(P0);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    flush_layers(runner.state_mut());
    assert!(has_hexproof(&runner.state().objects[&ruric]));

    let own = bolt_legal_targets(&mut runner, P0, own_bolt);
    assert!(
        can_target(&own, ruric, P1),
        "hexproof does not stop its controller's spells"
    );
    let opp = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        !can_target(&opp, ruric, P0),
        "an opponent's bolt must not target Ruric before it dealt combat damage"
    );
}

/// R2 - CR 120.2a + CR 510.2: combat damage to a player ends the hexproof gate.
/// This is the row that fails on the base engine (the condition parsed as
/// `Unrecognized`, so hexproof was permanent).
#[test]
fn r2_combat_damage_to_player_removes_hexproof() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let before = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(!can_target(&before, ruric, P0), "hexproof before combat");

    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[ruric], &[]);
    assert_eq!(
        runner.state().players[1].life,
        life_before - 7,
        "reach-guard: Ruric dealt 7 combat damage to P1"
    );
    assert!(dealt(&runner, ruric, DamageKindFilter::CombatOnly));
    assert!(runner.state().objects_that_dealt_damage.contains(&ruric));
    assert_stores_agree(&runner, ruric);

    let after = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        can_target(&after, ruric, P0),
        "hexproof must be gone after Ruric dealt combat damage"
    );
    assert!(!has_hexproof(&runner.state().objects[&ruric]));
}

/// R3 - CR 120.2a: combat damage to a blocking creature also ends the gate.
/// The blocker is a 0/8, so trample assigns nothing to the player.
#[test]
fn r3_combat_damage_to_creature_removes_hexproof() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let wall = scenario.add_creature(P1, "Wall", 0, 8).id();
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[ruric], &[(wall, ruric)]);
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        7
    );
    assert_eq!(
        runner.state().players[1].life,
        life_before,
        "no trample overflow onto P1"
    );
    assert!(dealt(&runner, ruric, DamageKindFilter::CombatOnly));
    assert_stores_agree(&runner, ruric);

    let after = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        can_target(&after, ruric, P0),
        "combat damage to a creature ends the hexproof gate"
    );
}

/// R4 - CR 120.2b: damage Ruric deals as the effect of a spell is NOT combat
/// damage, so hexproof stays. The only row that distinguishes `CombatOnly` from
/// `Any`.
/// R5 - continuing the same game: a later combat hit does end the gate.
#[test]
fn r4_noncombat_damage_keeps_hexproof_r5_then_combat_removes_it() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let victim = scenario.add_creature(P1, "Victim", 0, 8).id();
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .id();
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let outcome = runner.cast(bite).target_objects(&[ruric, victim]).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "Rabid Bite must resolve fully, got {:?}",
        outcome.final_waiting_for()
    );
    // Reach-guard: Ruric really was the damage source (the Any store saw it)
    // and the damage was noncombat.
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        7
    );
    assert!(runner.state().objects_that_dealt_damage.contains(&ruric));
    assert!(dealt(&runner, ruric, DamageKindFilter::NoncombatOnly));
    assert!(!dealt(&runner, ruric, DamageKindFilter::CombatOnly));
    assert_stores_agree(&runner, ruric);

    let after_bite = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        !can_target(&after_bite, ruric, P0),
        "noncombat damage must not end the combat-damage hexproof gate"
    );
    assert!(has_hexproof(&runner.state().objects[&ruric]));

    // R5: now Ruric deals combat damage.
    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[ruric], &[]);
    assert_eq!(runner.state().players[1].life, life_before - 7);
    assert!(dealt(&runner, ruric, DamageKindFilter::CombatOnly));
    let after_combat = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        can_target(&after_combat, ruric, P0),
        "the first combat damage after noncombat damage ends the gate"
    );
}

/// R6 - CR 400.7: after the gate ended, leaving and returning to the
/// battlefield makes a new object with no damage history, so hexproof returns.
#[test]
fn r6_flicker_restores_hexproof() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    run_combat(&mut runner, &[ruric], &[]);
    let gone = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        can_target(&gone, ruric, P0),
        "reach-guard: hexproof was gone first"
    );

    {
        let state = runner.state_mut();
        let mut events = Vec::new();
        move_to_zone(state, ruric, Zone::Exile, &mut events);
        move_to_zone(state, ruric, Zone::Battlefield, &mut events);
        flush_layers(state);
    }
    assert_eq!(runner.state().objects[&ruric].zone, Zone::Battlefield);
    assert!(!runner.state().objects_that_dealt_damage.contains(&ruric));
    assert!(runner.state().objects[&ruric].dealt_damage_kinds.is_empty());

    let back = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        !can_target(&back, ruric, P0),
        "the returned Ruric is a new object and has hexproof again"
    );
}

/// The damage-history facts of `id` as one comparable row: (combat latch,
/// noncombat latch, Any-set membership, hexproof, zone, incarnation).
fn damage_history_row(state: &GameState, id: ObjectId) -> (bool, bool, bool, bool, Zone, u64) {
    let obj = &state.objects[&id];
    (
        obj.dealt_damage_kinds.has(DamageKindFilter::CombatOnly),
        obj.dealt_damage_kinds.has(DamageKindFilter::NoncombatOnly),
        state.objects_that_dealt_damage.contains(&id),
        has_hexproof(obj),
        obj.zone,
        obj.incarnation,
    )
}

/// P1 - CR 400.7: the recorded Exile and Battlefield zone commands, replayed
/// through `apply_resolved_zone_change` on the pre-move state, retire Ruric's
/// damage history exactly as the live blink does: the latch and the Any-set
/// entry are gone already in Exile (a stale latch there is observable, since
/// the layer condition reads the object in any zone), and the returned Ruric
/// is a new object with hexproof. A second Ruric that also dealt combat damage
/// and does not move keeps its history in both (retirement is per object).
#[test]
fn p1_replayed_exile_and_battlefield_commands_retire_damage_history_like_live() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let ruric_b = add_ruric(&mut scenario, P0, 7);
    let mut runner = scenario.build();

    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[ruric, ruric_b], &[]);
    assert_eq!(
        runner.state().players[1].life,
        life_before - 14,
        "reach-guard: both Rurics dealt combat damage to P1"
    );
    flush_layers(runner.state_mut());
    for id in [ruric, ruric_b] {
        assert!(dealt(&runner, id, DamageKindFilter::CombatOnly));
        assert!(runner.state().objects_that_dealt_damage.contains(&id));
        assert!(
            !has_hexproof(&runner.state().objects[&id]),
            "reach-guard: hexproof is gone before the move, so a later TRUE is a restore"
        );
    }

    let pre = runner.state().clone();
    let journal_start = pre.resolved_rules_journal.entries().len();

    // Live: the production zone pipeline.
    let mut live = pre.clone();
    let mut events = Vec::new();
    move_to_zone(&mut live, ruric, Zone::Exile, &mut events);
    let live_mid = damage_history_row(&live, ruric);
    move_to_zone(&mut live, ruric, Zone::Battlefield, &mut events);
    flush_layers(&mut live);

    let commands: Vec<ResolvedZoneChangeCommand> = live
        .resolved_rules_journal
        .entries_since(journal_start)
        .iter()
        .filter_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::ZoneChange(command))
                if command.object.object_id == ruric =>
            {
                Some(command.as_ref().clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        commands
            .iter()
            .map(|command| (command.from, command.to))
            .collect::<Vec<_>>(),
        vec![
            (Zone::Battlefield, Zone::Exile),
            (Zone::Exile, Zone::Battlefield)
        ],
        "replay-taken guard: the live blink journaled exactly the two commands"
    );

    // Replay: the recorded commands, one by one, on the pre-move state.
    let mut replay = pre.clone();
    apply_resolved_zone_change(&mut replay, &commands[0]).expect("Exile command replays");
    assert_eq!(
        replay.objects[&ruric].incarnation,
        commands[0].resulting_incarnation
    );
    let replay_mid = damage_history_row(&replay, ruric);
    // Mid-point: the old incarnation's history is retired on EXIT, not on a
    // later entry.
    for (label, mid) in [("live", live_mid), ("replay", replay_mid)] {
        assert_eq!(mid.4, Zone::Exile, "{label}: Ruric is in exile");
        assert!(
            !mid.0 && !mid.1,
            "{label}: the exiled Ruric carries no damage-kind latch"
        );
        assert!(!mid.2, "{label}: the exiled Ruric is out of the Any set");
    }
    apply_resolved_zone_change(&mut replay, &commands[1]).expect("Battlefield command replays");
    assert_eq!(
        replay.objects[&ruric].incarnation,
        commands[1].resulting_incarnation
    );
    assert_eq!(
        replay.zone_changes_this_turn.len(),
        pre.zone_changes_this_turn.len() + 2,
        "replay-taken guard: both commands recorded their zone changes"
    );
    assert!(
        matches!(
            apply_resolved_zone_change(&mut replay, &commands[0]),
            Err(ResolvedZoneChangeReplayInvariantError::OccurrenceMismatch { .. })
        ),
        "replay-taken guard: the Exile command was consumed"
    );
    flush_layers(&mut replay);

    let live_end = damage_history_row(&live, ruric);
    let replay_end = damage_history_row(&replay, ruric);
    // Derived from the card and CR 400.7, not copied from live.
    assert_eq!(
        replay_end,
        (
            false,
            false,
            false,
            true,
            Zone::Battlefield,
            commands[1].resulting_incarnation
        ),
        "the replayed Ruric is a new object with no damage history and hexproof"
    );
    assert_eq!(live_end, replay_end, "live and replay agree");

    for (label, state) in [("live", &live), ("replay", &replay)] {
        assert!(
            state.objects[&ruric_b]
                .dealt_damage_kinds
                .has(DamageKindFilter::CombatOnly),
            "{label}: the unmoved Ruric keeps its combat latch"
        );
        assert!(
            state.objects_that_dealt_damage.contains(&ruric_b),
            "{label}: the unmoved Ruric keeps its Any-set entry"
        );
        assert!(
            !has_hexproof(&state.objects[&ruric_b]),
            "{label}: the unmoved Ruric stays without hexproof"
        );
    }
}

/// R7 - CR 120.8: an attacking Ruric with 0 power deals no combat damage, so it
/// keeps hexproof; the 7-power copy attacking beside it loses it.
#[test]
fn r7_zero_power_attacker_keeps_hexproof() {
    let mut scenario = base_scenario();
    let zero = add_ruric(&mut scenario, P0, 0);
    let seven = add_ruric(&mut scenario, P0, 7);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[zero, seven], &[]);
    assert_eq!(runner.state().players[1].life, life_before - 7);
    assert!(runner.state().objects[&zero].dealt_damage_kinds.is_empty());
    assert!(!runner.state().objects_that_dealt_damage.contains(&zero));
    assert!(dealt(&runner, seven, DamageKindFilter::CombatOnly));

    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(
        !can_target(&legal, zero, P0),
        "0 damage is not dealt: hexproof stays"
    );
    assert!(
        can_target(&legal, seven, P0),
        "the sibling that dealt combat damage lost hexproof"
    );
}

/// R8 - per-object binding: two Ruric permanents, only the one that connects
/// loses hexproof.
#[test]
fn r8_two_rurics_only_the_connecting_one_loses_hexproof() {
    let mut scenario = base_scenario();
    let attacker = add_ruric(&mut scenario, P0, 7);
    let stay_home = add_ruric(&mut scenario, P0, 7);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    run_combat(&mut runner, &[attacker], &[]);
    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(can_target(&legal, attacker, P0));
    assert!(
        !can_target(&legal, stay_home, P0),
        "the Ruric that dealt no damage keeps hexproof"
    );
}

/// R9 - CR 702.11b: hexproof also stops an opponent's activated abilities.
#[test]
fn r9_opponent_ability_cannot_target_before_damage() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let pyromancer = scenario
        .add_creature(P1, "Prodigal Pyromancer", 1, 1)
        .from_oracle_text(PRODIGAL_PYROMANCER)
        .id();
    let mut runner = scenario.build();

    runner
        .act(GameAction::PassPriority)
        .expect("pass priority to P1");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    let result = runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the pinger");
    let WaitingFor::TargetSelection { target_slots, .. } = &result.waiting_for else {
        panic!("expected TargetSelection, got {:?}", result.waiting_for);
    };
    let legal = &target_slots[0].legal_targets;
    assert!(
        legal.contains(&TargetRef::Player(P0)),
        "reach-guard: the ability can target a player, got {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(ruric)),
        "an opponent's ability must not target Ruric before it dealt combat damage"
    );
}

/// W4 - CR 120.2a + CR 702.16e (protection prevents damage): a green Ruric
/// blocked by a protection-from-green creature deals no combat damage (all of
/// it is prevented), so the gate does not end. Sibling: the same block without
/// protection does end it.
#[test]
fn w4_prevented_combat_damage_keeps_hexproof() {
    for protected in [true, false] {
        let mut scenario = base_scenario();
        let ruric = scenario
            .add_creature(P0, RURIC_NAME, 7, 7)
            .from_oracle_text_with_keywords(RURIC_KEYWORDS, RURIC_ORACLE_TEXT)
            .with_color(vec![ManaColor::Green])
            .id();
        let mut wall_builder = scenario.add_creature(P1, "Wall", 0, 8);
        if protected {
            wall_builder.with_keyword(Keyword::Protection(ProtectionTarget::Color(
                ManaColor::Green,
            )));
        }
        let wall = wall_builder.id();
        let opp_bolt = scenario.add_bolt_to_hand(P1);
        let mut runner = scenario.build();

        let life_before = runner.state().players[1].life;
        run_combat(&mut runner, &[ruric], &[(wall, ruric)]);
        assert_eq!(
            runner.state().players[1].life,
            life_before,
            "protected={protected}: P1 life unchanged"
        );
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        if protected {
            assert_eq!(
                runner.state().objects[&wall].damage_marked(Reader::Outside),
                0
            );
            assert!(runner.state().objects[&ruric].dealt_damage_kinds.is_empty());
            assert!(
                !can_target(&legal, ruric, P0),
                "fully prevented combat damage is not dealt: hexproof stays"
            );
        } else {
            assert_eq!(
                runner.state().objects[&wall].damage_marked(Reader::Outside),
                7
            );
            assert!(dealt(&runner, ruric, DamageKindFilter::CombatOnly));
            assert!(can_target(&legal, ruric, P0));
        }
        assert_stores_agree(&runner, ruric);
    }
}

/// In a Horde game the Horde is P0 and the survivor is P1.
const HORDE: PlayerId = PlayerId(0);
const SURVIVOR: PlayerId = PlayerId(1);

/// A 2-player Horde game parked at its pre-combat main (local copy of the
/// `horde_advanced_deployment.rs` scenario, default legendary rule).
fn horde_scenario() -> GameScenario {
    let ruleset = ChallengeDeck::CybermanHorde.default_ruleset();
    let mut scenario = GameScenario::new_with_format(FormatConfig::horde(ruleset), 2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Park the game at SURVIVOR's priority on SURVIVOR's pre-combat main (local
/// copy of the `horde_advanced_deployment.rs` helper): a survivor's main fires
/// no Horde wave.
fn park_survivor_priority(runner: &mut GameRunner) {
    let state = runner.state_mut();
    state.turn_number = 4;
    state.active_player = SURVIVOR;
    state.phase = Phase::PreCombatMain;
    state.priority_player = SURVIVOR;
    state.waiting_for = WaitingFor::Priority { player: SURVIVOR };
}

/// R10 - CR 120.2a + CR 616.1: Ruric's combat damage to the Horde is turned
/// into a mill whose graveyard move collides Rest in Peace with Leyline of the
/// Void, so the combat damage leg pauses on the ordering prompt and completes
/// through the combat Phase C remnant after the answer. That resumed leg never
/// re-enters `apply_damage_after_replacement`, so it must still latch `combat`
/// through the shared damage-history authority and end the hexproof gate.
#[test]
fn r10_combat_damage_resumed_after_replacement_pause_removes_hexproof() {
    let db = shared_card_db().expect("integration card fixture must be available");

    let mut scenario = horde_scenario();
    scenario.add_real_card(SURVIVOR, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(SURVIVOR, "Leyline of the Void", Zone::Battlefield, db);
    let ruric = add_ruric(&mut scenario, SURVIVOR, 1);
    for _ in 0..10 {
        scenario.add_real_card(HORDE, "Lightning Bolt", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    park_survivor_priority(&mut runner);

    flush_layers(runner.state_mut());
    assert!(
        has_hexproof(&runner.state().objects[&ruric]),
        "premise: Ruric has hexproof before any combat damage"
    );

    runner.pass_both_players();
    runner
        .declare_attackers(&[(ruric, AttackTarget::Player(HORDE))])
        .expect("Ruric must be able to attack the Horde");
    let mut mill_prompts = 0;
    for _ in 0..40 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::DeclareBlockers { .. } => {
                runner
                    .declare_blockers(&[])
                    .expect("declaring no blockers should succeed");
            }
            WaitingFor::ReplacementChoice { .. } => {
                mill_prompts += 1;
                // Reach-guard: the combat leg really paused with its post-loss
                // work stashed for the remnant resume.
                let stash = runner
                    .state()
                    .pending_damage_post_loss
                    .as_ref()
                    .expect("the paused combat leg must stash its post-loss work");
                assert!(stash.is_combat, "the stashed leg must be the combat leg");
                assert_eq!(stash.source_id, ruric);
                // Engine-artifact pin: nothing is recorded until the resume.
                assert!(runner.state().objects[&ruric].dealt_damage_kinds.is_empty());
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("answer the CR 616.1 ordering prompt");
            }
            other => panic!("unexpected window during combat: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat must complete, stuck at {:?} with {:?}",
        runner.state().phase,
        runner.state().waiting_for
    );
    assert_eq!(
        mill_prompts, 1,
        "the redirected mill-1 must pause on its ordering - zero means the \
         board stopped pausing and the test is vacuous"
    );

    assert!(dealt(&runner, ruric, DamageKindFilter::CombatOnly));
    assert!(!dealt(&runner, ruric, DamageKindFilter::NoncombatOnly));
    assert!(runner.state().objects_that_dealt_damage.contains(&ruric));
    assert_stores_agree(&runner, ruric);
    flush_layers(runner.state_mut());
    assert!(
        !has_hexproof(&runner.state().objects[&ruric]),
        "the resumed combat damage must end the hexproof gate"
    );
}

// ---------------------------------------------------------------------------
// R11-R19: poison-counter result replacement choices (CR 120.4b / CR 120.4c).
// ---------------------------------------------------------------------------

/// Verbatim Oracle text of Phyresis (Aura).
const PHYRESIS_ORACLE_TEXT: &str = "Enchant creature\nEnchanted creature has infect. (It deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";
const VORINCLEX: &str = "Vorinclex, Monstrous Raider";

/// Ruric (verbatim Oracle) plus extra keywords pushed after the parse.
fn add_ruric_with(
    scenario: &mut GameScenario,
    controller: PlayerId,
    power: i32,
    extra: &[Keyword],
) -> ObjectId {
    let mut builder = scenario.add_creature(controller, RURIC_NAME, power, 7);
    builder.from_oracle_text_with_keywords(RURIC_KEYWORDS, RURIC_ORACLE_TEXT);
    for kw in extra {
        builder.with_keyword(kw.clone());
    }
    builder.id()
}

/// One Vorinclex per player from the shared card database (real parse):
/// P0's doubles the counters P0 puts (CR 614.1a), P1's halves the counters
/// P1's opponent (P0) puts. Returns `(doubler, halver)`.
fn add_two_vorinclex(scenario: &mut GameScenario) -> (ObjectId, ObjectId) {
    let db = shared_card_db().expect("integration card fixture must be available");
    let doubler = scenario.add_real_card(P0, VORINCLEX, Zone::Battlefield, db);
    let halver = scenario.add_real_card(P1, VORINCLEX, Zone::Battlefield, db);
    (doubler, halver)
}

/// A printed Phyresis Aura for P0 (re-parsed with the Aura subtype and the
/// MTGJSON `Enchant` keyword hint, as the card-data pipeline does).
fn add_phyresis(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Phyresis", PHYRESIS_ORACLE_TEXT)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PHYRESIS_ORACLE_TEXT)
        .id()
}

/// Attach the printed Aura through the production attach authority and prove
/// the host really gained infect (CR 613.1f) before any damage is dealt.
fn attach_phyresis(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    attach_to(runner.state_mut(), aura, host);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host)),
        "the production attach authority must wire Phyresis to its host"
    );
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&host]
            .keywords
            .contains(&Keyword::Infect),
        "reach-guard: Phyresis grants infect to the enchanted creature"
    );
}

/// Events and CR 616.1 prompts collected while driving one combat.
struct CombatDrive {
    events: Vec<GameEvent>,
    prompts: usize,
}

/// Attack P1 with `attackers`, declare `blocks`, and drive the combat through
/// `act` (keeping every action's events) to the post-combat main phase. At each
/// `ReplacementChoice` the callback receives the runner and the 1-based prompt
/// number and returns the candidate index to choose.
fn drive_combat(
    runner: &mut GameRunner,
    attackers: &[ObjectId],
    blocks: &[(ObjectId, ObjectId)],
    on_prompt: impl FnMut(&mut GameRunner, usize) -> usize,
) -> CombatDrive {
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&a| (a, AttackTarget::Player(P1)))
        .collect();
    drive_combat_at(runner, &attacks, blocks, on_prompt)
}

/// `drive_combat` with explicit attack targets (multiplayer rows): the active
/// player declares `attacks` in the given order.
fn drive_combat_at(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    blocks: &[(ObjectId, ObjectId)],
    mut on_prompt: impl FnMut(&mut GameRunner, usize) -> usize,
) -> CombatDrive {
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(attacks)
        .expect("attack declaration must succeed")
        .events;
    let mut prompts = 0;
    for _ in 0..80 {
        if runner.state().phase == Phase::PostCombatMain
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        let result = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(blocks),
            WaitingFor::ReplacementChoice { .. } => {
                prompts += 1;
                let index = on_prompt(runner, prompts);
                runner.act(GameAction::ChooseReplacement { index })
            }
            other => panic!("unexpected window during combat: {other:?}"),
        }
        .expect("combat action must be accepted");
        events.extend(result.events);
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat must complete, stuck with {:?}",
        runner.state().waiting_for
    );
    assert!(
        runner.state().pending_replacement.is_none(),
        "no replacement choice may be left orphaned after combat"
    );
    assert!(runner.state().pending_combat_lifelink.is_none());
    CombatDrive { events, prompts }
}

/// The index of the pending replacement candidate whose source is `source`.
fn candidate_from(runner: &GameRunner, source: ObjectId) -> usize {
    runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("a replacement choice is pending")
        .candidates
        .iter()
        .position(|candidate| candidate.source == source)
        .unwrap_or_else(|| panic!("no pending candidate from {source:?}"))
}

/// `DamageDealt` events from `source`, filtered by kind.
fn damage_events(events: &[GameEvent], source: ObjectId, combat: bool) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::DamageDealt { source_id, is_combat, .. }
                if *source_id == source && *is_combat == combat)
        })
        .count()
}

/// Damage records written for `source`.
fn records_from(state: &GameState, source: ObjectId) -> usize {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == source)
        .count()
}

/// Hexproof as the layer system would report it now, read on a clone so the
/// probe does not flush the live state mid-choice.
fn hexproof_now(state: &GameState, id: ObjectId) -> bool {
    let mut probe = state.clone();
    flush_layers(&mut probe);
    has_hexproof(&probe.objects[&id])
}

/// The damage-history facts compared between the paused and unpaused runs:
/// (combat DamageDealt events, records, Any, combat latch, noncombat latch,
/// hexproof).
fn fact_snapshot(
    runner: &GameRunner,
    drive: &CombatDrive,
    id: ObjectId,
) -> (usize, usize, bool, bool, bool, bool) {
    let state = runner.state();
    (
        damage_events(&drive.events, id, true),
        records_from(state, id),
        state.objects_that_dealt_damage.contains(&id),
        state.objects[&id]
            .dealt_damage_kinds
            .has(DamageKindFilter::CombatOnly),
        state.objects[&id]
            .dealt_damage_kinds
            .has(DamageKindFilter::NoncombatOnly),
        hexproof_now(state, id),
    )
}

/// Asserts the pending choice is the poison-counter ordering for P1, with the
/// two Vorinclex replacements as its candidates.
fn assert_poison_ordering_prompt(runner: &GameRunner, doubler: ObjectId, halver: ObjectId) {
    let state = runner.state();
    assert!(
        matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { player, candidate_count: 2, .. } if player == P1
        ),
        "expected P1's 2-candidate ReplacementChoice, got {:?}",
        state.waiting_for
    );
    let pending = state
        .pending_replacement
        .as_ref()
        .expect("the ordering choice is pending");
    assert!(
        matches!(
                    pending.proposed,
                    ProposedEvent::AddCounter {
                        placement: CounterPlacement::Player {
                            actor,
                            player_id,
                            counter_kind: PlayerCounterKind::Poison,
        ..
                        },
                        ..
                    } if actor == P0 && player_id == P1
                ),
        "the paused event must be P0 giving P1 poison counters, got {:?}",
        pending.proposed
    );
    let mut sources: Vec<_> = pending.candidates.iter().map(|c| c.source).collect();
    sources.sort_by_key(|id| id.0);
    let mut expected = vec![doubler, halver];
    expected.sort_by_key(|id| id.0);
    assert_eq!(sources, expected, "the candidates are the two Vorinclex");
}

/// R11 - the maintainer's test. Phyresis-infect Ruric (power 3) attacks P1 with
/// one Vorinclex per player: the poison result needs a CR 616.1 order. The
/// combat batch parks on that prompt; the damage was already dealt (CR 120.4b),
/// so the combat fact is recorded exactly once at the pause and Ruric loses
/// hexproof; after the answer the counters follow the chosen order
/// (double-then-half 3, half-then-double floor(3/2)*2 = 2) and an opponent can
/// target Ruric.
#[test]
fn r11_infect_poison_replacement_choice_records_combat_damage_once() {
    for double_first in [true, false] {
        let mut scenario = base_scenario();
        let ruric = add_ruric(&mut scenario, P0, 3);
        let phyresis = add_phyresis(&mut scenario);
        let (doubler, halver) = add_two_vorinclex(&mut scenario);
        let opp_bolt = scenario.add_bolt_to_hand(P1);
        let mut runner = scenario.build();
        attach_phyresis(&mut runner, phyresis, ruric);

        let before = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert!(
            !can_target(&before, ruric, P0),
            "control: hexproof before combat"
        );

        let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
            // Reach-guard: the combat batch parked on the poison ordering.
            assert_poison_ordering_prompt(runner, doubler, halver);
            let state = runner.state();
            assert!(
                state.pending_combat_lifelink.is_some(),
                "the combat batch must be parked on the prompt"
            );
            assert!(
                state.pending_damage_post_loss.is_none(),
                "a counter pause stashes no post-loss work"
            );
            assert_eq!(state.players[1].poison_counters, 0);
            assert_eq!(state.players[1].life, 20, "infect causes no life loss");
            // CR 120.4b + CR 120.4c: dealt before its result is processed.
            assert!(state.objects[&ruric]
                .dealt_damage_kinds
                .has(DamageKindFilter::CombatOnly));
            assert!(!state.objects[&ruric]
                .dealt_damage_kinds
                .has(DamageKindFilter::NoncombatOnly));
            assert!(state.objects_that_dealt_damage.contains(&ruric));
            assert_stores_agree(runner, ruric);
            assert_eq!(state.damage_dealt_this_turn.len(), 1);
            let record = &state.damage_dealt_this_turn[0];
            assert_eq!(record.source_id, ruric);
            assert_eq!(record.target, TargetRef::Player(P1));
            assert_eq!(record.amount, 3);
            assert!(record.is_combat);
            assert!(
                !hexproof_now(state, ruric),
                "the damage is dealt at the pause, so the gate is already closed"
            );
            candidate_from(runner, if double_first { doubler } else { halver })
        });

        assert_eq!(drive.prompts, 1, "exactly one poison ordering prompt");
        assert_eq!(
            runner.state().players[1].poison_counters,
            if double_first { 3 } else { 2 },
            "double_first={double_first}: the chosen order applies (CR 616.1)"
        );
        assert_eq!(runner.state().players[1].life, 20);
        assert_eq!(runner.state().damage_dealt_this_turn.len(), 1);
        assert_eq!(
            damage_events(&drive.events, ruric, true),
            1,
            "exactly one combat DamageDealt across the pause and the answer"
        );
        assert_stores_agree(&runner, ruric);
        assert_eq!(
            fact_snapshot(&runner, &drive, ruric),
            (1, 1, true, true, false, false)
        );

        let after = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert!(
            can_target(&after, ruric, P0),
            "double_first={double_first}: an opponent can target Ruric after the answer"
        );
    }
}

/// R12 - parity baseline: the same board without Vorinclex never pauses and
/// yields the same damage-history facts as R11's settled run.
#[test]
fn r12_unpaused_infect_matches_paused_facts() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 3);
    let phyresis = add_phyresis(&mut scenario);
    let mut runner = scenario.build();
    attach_phyresis(&mut runner, phyresis, ruric);

    let drive = drive_combat(&mut runner, &[ruric], &[], |_, _| {
        panic!("no replacement choice without Vorinclex")
    });
    assert_eq!(drive.prompts, 0);
    assert_eq!(runner.state().players[1].poison_counters, 3);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        fact_snapshot(&runner, &drive, ruric),
        (1, 1, true, true, false, false),
        "the unpaused leg records exactly what the paused leg records"
    );
}

/// R13 - CR 120.3a + CR 120.3g: toxic adds poison IN ADDITION to the life loss.
/// The loss runs before the toxic counters pause, so it is applied once and the
/// damage fact is recorded once at the pause. Toxic 3 is order-discriminating:
/// double-then-half 3, half-then-double 2.
#[test]
fn r13_toxic_poison_replacement_choice_records_once() {
    for double_first in [true, false] {
        let mut scenario = base_scenario();
        let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Toxic(3)]);
        let (doubler, halver) = add_two_vorinclex(&mut scenario);
        let mut runner = scenario.build();

        let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
            assert_poison_ordering_prompt(runner, doubler, halver);
            let state = runner.state();
            assert_eq!(state.players[1].life, 17, "the loss already applied");
            assert_eq!(state.players[1].poison_counters, 0);
            assert!(state.pending_damage_post_loss.is_none());
            assert_eq!(records_from(state, ruric), 1);
            assert!(state.objects[&ruric]
                .dealt_damage_kinds
                .has(DamageKindFilter::CombatOnly));
            assert!(state.objects_that_dealt_damage.contains(&ruric));
            candidate_from(runner, if double_first { doubler } else { halver })
        });
        assert_eq!(drive.prompts, 1);
        assert_eq!(
            runner.state().players[1].poison_counters,
            if double_first { 3 } else { 2 },
            "double_first={double_first}"
        );
        assert_eq!(runner.state().players[1].life, 17, "life loss applied once");
        assert_eq!(
            fact_snapshot(&runner, &drive, ruric),
            (1, 1, true, true, false, false)
        );
    }
}

/// R14 - CR 120.2b: a NONcombat infect ping whose poison result pauses records
/// the noncombat fact once at the pause; the combat gate stays open.
#[test]
fn r14_noncombat_infect_pause_records_noncombat_fact_once() {
    let mut scenario = base_scenario();
    let pinger = {
        let mut builder = scenario.add_creature(P0, "Infect Pinger", 1, 1);
        builder.from_oracle_text(PRODIGAL_PYROMANCER);
        builder.with_keyword(Keyword::Infect);
        builder.id()
    };
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let outcome = runner.activate(pinger, 0).target_player(P1).resolve();
    let mut events = outcome.events().to_vec();
    assert_poison_ordering_prompt(&runner, doubler, halver);
    {
        let state = runner.state();
        assert_eq!(state.players[1].poison_counters, 0);
        assert_eq!(records_from(state, pinger), 1);
        let kinds = &state.objects[&pinger].dealt_damage_kinds;
        assert!(kinds.has(DamageKindFilter::NoncombatOnly));
        assert!(!kinds.has(DamageKindFilter::CombatOnly));
        assert!(state.objects_that_dealt_damage.contains(&pinger));
    }
    let index = candidate_from(&runner, doubler);
    let result = runner
        .act(GameAction::ChooseReplacement { index })
        .expect("answer the poison ordering");
    events.extend(result.events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().pending_replacement.is_none());
    assert_eq!(
        runner.state().players[1].poison_counters,
        1,
        "1 doubled to 2, then halved to 1"
    );
    assert_eq!(records_from(runner.state(), pinger), 1);
    assert_eq!(damage_events(&events, pinger, false), 1);
    assert_eq!(damage_events(&events, pinger, true), 0);
    assert!(!runner.state().objects[&pinger]
        .dealt_damage_kinds
        .has(DamageKindFilter::CombatOnly));
}

/// R15 - negative: the same Vorinclex board without infect deals life loss, so
/// no counter is put and no prompt appears (the R11 prompt comes from the
/// poison result).
#[test]
fn r15_no_infect_no_prompt() {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 3);
    add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric], &[], |_, _| {
        panic!("life loss is not a counter: no ordering prompt")
    });
    assert_eq!(drive.prompts, 0);
    assert_eq!(runner.state().players[1].life, 17);
    assert_eq!(runner.state().players[1].poison_counters, 0);
    assert_eq!(
        fact_snapshot(&runner, &drive, ruric),
        (1, 1, true, true, false, false)
    );
}

/// R16a - multi-leg park/resume: an infect+lifelink Ruric (pauses) and a plain
/// lifelink attacker in one batch. The paused leg's amount still folds into
/// its lifelink (CR 702.15b), the other leg applies exactly once, and a second
/// Ruric that stayed home keeps hexproof (per-object binding).
#[test]
fn r16a_infect_and_lifelink_attackers_one_prompt() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 2, &[Keyword::Infect, Keyword::Lifelink]);
    let home = add_ruric(&mut scenario, P0, 2);
    let linker = {
        let mut builder = scenario.add_creature(P0, "Lifelinker", 2, 2);
        builder.with_keyword(Keyword::Lifelink);
        builder.id()
    };
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric, linker], &[], |runner, _| {
        assert_poison_ordering_prompt(runner, doubler, halver);
        0
    });
    assert_eq!(drive.prompts, 1);
    let state = runner.state();
    assert_eq!(state.damage_dealt_this_turn.len(), 2);
    assert_eq!(records_from(state, ruric), 1);
    assert_eq!(records_from(state, linker), 1);
    assert_eq!(
        state.players[1].poison_counters, 2,
        "2 -> 4 -> 2 or 2 -> 1 -> 2"
    );
    assert_eq!(
        state.players[1].life, 18,
        "only the plain attacker causes loss"
    );
    assert_eq!(
        state.players[0].life, 24,
        "each lifelink attacker gains its power once (the paused leg too)"
    );
    assert_eq!(damage_events(&drive.events, ruric, true), 1);
    assert_eq!(damage_events(&drive.events, linker, true), 1);

    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(can_target(&legal, ruric, P0));
    assert!(
        !can_target(&legal, home, P0),
        "the Ruric that stayed home keeps hexproof"
    );
}

/// R16b - two infect attackers each pause: the batch re-parks after the first
/// answer (remnant `Repaused`) and each leg is recorded once.
#[test]
fn r16b_two_infect_attackers_two_prompts() {
    let mut scenario = base_scenario();
    let a = add_ruric_with(&mut scenario, P0, 2, &[Keyword::Infect]);
    let b = add_ruric_with(&mut scenario, P0, 2, &[Keyword::Infect]);
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[a, b], &[], |runner, _| {
        assert_poison_ordering_prompt(runner, doubler, halver);
        0
    });
    assert_eq!(drive.prompts, 2);
    let state = runner.state();
    assert_eq!(state.damage_dealt_this_turn.len(), 2);
    assert_eq!(records_from(state, a), 1);
    assert_eq!(records_from(state, b), 1);
    assert_eq!(state.players[1].poison_counters, 4);
    assert_eq!(damage_events(&drive.events, a, true), 1);
    assert_eq!(damage_events(&drive.events, b, true), 1);
}

/// R16c - CR 702.4b: a double-strike infect attacker pauses in both combat
/// damage steps; each step's damage is recorded once.
#[test]
fn r16c_double_strike_infect_two_prompts() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(
        &mut scenario,
        P0,
        2,
        &[Keyword::Infect, Keyword::DoubleStrike],
    );
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
        assert_poison_ordering_prompt(runner, doubler, halver);
        0
    });
    assert_eq!(drive.prompts, 2);
    assert_eq!(records_from(runner.state(), ruric), 2);
    assert_eq!(runner.state().players[1].poison_counters, 4);
    assert_eq!(damage_events(&drive.events, ruric, true), 2);
}

/// R16d - CR 702.7b: a first-strike infect attacker pauses in the first-strike
/// step only; the regular step deals nothing more.
#[test]
fn r16d_first_strike_infect_one_prompt() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(
        &mut scenario,
        P0,
        3,
        &[Keyword::Infect, Keyword::FirstStrike],
    );
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
        assert_poison_ordering_prompt(runner, doubler, halver);
        candidate_from(runner, doubler)
    });
    assert_eq!(drive.prompts, 1);
    assert_eq!(records_from(runner.state(), ruric), 1);
    assert_eq!(runner.state().players[1].poison_counters, 3);
    assert_eq!(damage_events(&drive.events, ruric, true), 1);
}

/// R17 - Solemnity's "Players can't get counters." prevents the poison result
/// synchronously (no choice), but the damage is still dealt (Solemnity ruling
/// 2017-07-14), so the fact is recorded once and the gate closes.
#[test]
fn r17_prevented_poison_still_records_the_damage() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    scenario.add_real_card(P1, "Solemnity", Zone::Battlefield, db);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric], &[], |_, _| {
        panic!("a mandatory prevention needs no ordering choice")
    });
    assert_eq!(drive.prompts, 0);
    assert_eq!(runner.state().players[1].poison_counters, 0);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        fact_snapshot(&runner, &drive, ruric),
        (1, 1, true, true, false, false)
    );
    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    assert!(can_target(&legal, ruric, P0));
}

/// R18 - CR 120.3d + CR 702.90b: infect combat damage to a blocking creature is
/// -1/-1 counters; it is recorded once and closes the gate.
#[test]
fn r18_infect_damage_to_blocker_records_once() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    let wall = scenario.add_creature(P1, "Wall", 0, 8).id();
    let mut runner = scenario.build();

    let drive = drive_combat(&mut runner, &[ruric], &[(wall, ruric)], |_, _| {
        panic!("creature -1/-1 counters do not pause here")
    });
    assert_eq!(drive.prompts, 0);
    assert_eq!(
        runner.state().objects[&wall]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1)
            .copied(),
        Some(3)
    );
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.state().players[1].poison_counters, 0);
    assert_eq!(
        fact_snapshot(&runner, &drive, ruric),
        (1, 1, true, true, false, false)
    );
}

/// R19 - CR 120.4b + CR 603.2: "deals combat damage to a player" triggers fire
/// once across the poison pause (the DamageDealt event is emitted at the pause,
/// never again on the answer). Paired positive: the same board without
/// Vorinclex.
#[test]
fn r19_combat_damage_trigger_fires_once_across_the_pause() {
    const TRIGGER: &str =
        "Whenever this creature deals combat damage to a player, you gain 1 life.";
    for with_vorinclex in [true, false] {
        let mut scenario = base_scenario();
        let raider = {
            let mut builder = scenario.add_creature(P0, "Infect Raider", 2, 2);
            builder.from_oracle_text(TRIGGER);
            builder.with_keyword(Keyword::Infect);
            builder.id()
        };
        let vorinclex = with_vorinclex.then(|| add_two_vorinclex(&mut scenario));
        let mut runner = scenario.build();

        let drive = drive_combat(&mut runner, &[raider], &[], |runner, _| {
            let (doubler, halver) = vorinclex.expect("prompts only with Vorinclex");
            assert_poison_ordering_prompt(runner, doubler, halver);
            0
        });
        assert_eq!(drive.prompts, usize::from(with_vorinclex));
        assert_eq!(damage_events(&drive.events, raider, true), 1);
        assert_eq!(
            runner.state().players[0].life,
            21,
            "with_vorinclex={with_vorinclex}: the trigger resolves exactly once"
        );
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[1].poison_counters, 2);
    }
}

// ---------------------------------------------------------------------------
// S1-S10 + S-guard: restoring saves written before `dealt_damage_kinds`
// existed (CR 400.7 + CR 120.2a / CR 120.2b). Every row restores through the
// real chokepoint: `PersistedGameState` JSON -> `prepare_for_restore` ->
// `finalize_after_rehydration` with the card-DB rehydration (printed-face
// reapply) inside it. An old save is the current capture with the latch key
// stripped from every object (the field serializes only when non-empty and
// deserializes with `#[serde(default)]`).
// ---------------------------------------------------------------------------

/// Oracle id of the one-face Ruric database built from the real card-data
/// pipeline (`build_oracle_face`).
const RURIC_ORACLE_ID: &str = "ruric-thar-test-oracle";
/// The condition the pre-PR parser wrote for Ruric's hexproof static
/// (`layers.rs` evaluates `Unrecognized` as true: permanent hexproof).
const OLD_RURIC_CONDITION_TEXT: &str = "they haven't dealt combat damage yet";

fn current_ruric_condition() -> StaticCondition {
    StaticCondition::Not {
        condition: Box::new(StaticCondition::SourceHasDealtDamage {
            kind: DamageKindFilter::CombatOnly,
        }),
    }
}

/// The conditions of every static that grants hexproof.
fn hexproof_conditions<'a>(
    defs: impl IntoIterator<Item = &'a StaticDefinition>,
) -> Vec<Option<StaticCondition>> {
    defs.into_iter()
        .filter(|def| {
            def.modifications.iter().any(|m| {
                matches!(
                    m,
                    ContinuousModification::AddKeyword {
                        keyword: Keyword::Hexproof
                    }
                )
            })
        })
        .map(|def| def.condition.clone())
        .collect()
}

/// F1: a one-face database whose Ruric face comes from the real card-data
/// pipeline (MTGJSON-shaped `AtomicCard` -> `build_oracle_face`), so its
/// statics are the CURRENT parse. Face guard: exactly one hexproof static,
/// gated on `Not(SourceHasDealtDamage { CombatOnly })`, and no `Unrecognized`.
fn ruric_face_db() -> CardDatabase {
    let atomic: AtomicCard = serde_json::from_value(json!({
        "name": RURIC_NAME,
        "manaCost": "{5}{G}{G}",
        "colors": ["G"],
        "colorIdentity": ["G"],
        "power": "7",
        "toughness": "7",
        "text": RURIC_ORACLE_TEXT,
        "layout": "normal",
        "type": "Legendary Creature — Ogre Warrior",
        "types": ["Creature"],
        "subtypes": ["Ogre", "Warrior"],
        "supertypes": ["Legendary"],
        "keywords": ["Reach", "Trample", "Vigilance"],
        "manaValue": 7.0,
        "identifiers": {
            "scryfallOracleId": RURIC_ORACLE_ID,
            "scryfallId": "ruric-thar-test-face"
        }
    }))
    .expect("MTGJSON-shaped Ruric deserializes");
    let face = build_oracle_face(&atomic, Some(RURIC_ORACLE_ID.to_string()));
    assert_eq!(
        hexproof_conditions(&face.static_abilities),
        vec![Some(current_ruric_condition())],
        "face guard: the parser emits the current Ruric static"
    );
    let face_json = serde_json::to_value(&face).expect("CardFace serializes");
    assert!(
        !face_json.to_string().contains("\"Unrecognized\""),
        "face guard: no Unrecognized condition in the current face"
    );
    let mut export = Map::new();
    export.insert(face.name.to_lowercase(), face_json);
    CardDatabase::from_json_str(&Value::Object(export).to_string()).expect("one-face export parses")
}

/// Removes every `key` from every JSON object in `value`; returns the count.
fn strip_key(value: &mut Value, key: &str) -> usize {
    match value {
        Value::Object(map) => {
            let mut removed = usize::from(map.remove(key).is_some());
            for child in map.values_mut() {
                removed += strip_key(child, key);
            }
            removed
        }
        Value::Array(items) => items.iter_mut().map(|item| strip_key(item, key)).sum(),
        _ => 0,
    }
}

/// Every serialized object map whose `id` is `id` and that carries statics.
fn object_jsons<'a>(value: &'a Value, id: ObjectId, out: &mut Vec<&'a Map<String, Value>>) {
    match value {
        Value::Object(map) => {
            if map.get("id") == Some(&json!(id)) && map.contains_key("static_definitions") {
                out.push(map);
            }
            for child in map.values() {
                object_jsons(child, id, out);
            }
        }
        Value::Array(items) => items.iter().for_each(|item| object_jsons(item, id, out)),
        _ => {}
    }
}

/// F3: rewrites the object's hexproof static (both `static_definitions` and
/// `base_static_definitions`) to the OLD `Unrecognized` condition. Returns the
/// number of patched definitions.
fn patch_old_static(value: &mut Value, id: ObjectId) -> usize {
    match value {
        Value::Object(map) => {
            let mut patched = 0;
            if map.get("id") == Some(&json!(id)) && map.contains_key("static_definitions") {
                for key in ["static_definitions", "base_static_definitions"] {
                    if let Some(Value::Array(defs)) = map.get_mut(key) {
                        for def in defs.iter_mut() {
                            let gated = def
                                .get("condition")
                                .is_some_and(|c| c.to_string().contains("SourceHasDealtDamage"));
                            if gated {
                                def["condition"] = json!({"type": "Unrecognized", "text": OLD_RURIC_CONDITION_TEXT});
                                patched += 1;
                            }
                        }
                    }
                }
            }
            for child in map.values_mut() {
                patched += patch_old_static(child, id);
            }
            patched
        }
        Value::Array(items) => items
            .iter_mut()
            .map(|item| patch_old_static(item, id))
            .sum(),
        _ => 0,
    }
}

/// Removes `source_incarnation` from every damage record of `source` (a save
/// written before the field existed: it serializes only when `Some`).
fn strip_record_incarnation(value: &mut Value, source: ObjectId) -> usize {
    match value {
        Value::Object(map) => {
            let mut removed = 0;
            if let Some(Value::Array(records)) = map.get_mut("damage_dealt_this_turn") {
                for record in records.iter_mut() {
                    if record.get("source_id") == Some(&json!(source)) {
                        if let Some(record) = record.as_object_mut() {
                            removed += usize::from(record.remove("source_incarnation").is_some());
                        }
                    }
                }
            }
            for child in map.values_mut() {
                removed += strip_record_incarnation(child, source);
            }
            removed
        }
        Value::Array(items) => items
            .iter_mut()
            .map(|item| strip_record_incarnation(item, source))
            .sum(),
        _ => 0,
    }
}

/// The current persisted capture of `state` as JSON.
fn current_save(state: &GameState) -> Value {
    serde_json::to_value(PersistedGameState::capture(state.clone()))
        .expect("persisted state serializes")
}

/// An old-format save of `state`: the current capture with `dealt_damage_kinds`
/// stripped from every object. Returns the JSON and the strip count.
fn old_format_save(state: &GameState) -> (Value, usize) {
    let mut json = current_save(state);
    let stripped = strip_key(&mut json, "dealt_damage_kinds");
    assert!(
        !json.to_string().contains("dealt_damage_kinds"),
        "old-format guard: no latch key remains"
    );
    (json, stripped)
}

/// The real restore chokepoint shared by server-core and engine-wasm.
fn restore(json: Value, db: &CardDatabase) -> GameState {
    let decoded: PersistedGameState = serde_json::from_value(json).expect("persisted JSON decodes");
    decoded
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("prepare restore")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
        .expect("rehydrate and finalize restore")
}

/// The same chokepoint as [`restore`], returning the refusal instead of
/// panicking.
fn try_restore(json: Value, db: &CardDatabase) -> Result<GameState, PersistedRestoreError> {
    let decoded: PersistedGameState = serde_json::from_value(json).expect("persisted JSON decodes");
    decoded
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)?
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            Ok(())
        })
}

/// The ambiguity refusal names the object whose history cannot be proven.
fn assert_ambiguous_refusal(result: Result<GameState, PersistedRestoreError>, id: ObjectId) {
    match result {
        Err(PersistedRestoreError::AmbiguousLegacyDamageHistory { object_id }) => {
            assert_eq!(object_id, id, "the refusal names the ambiguous object");
        }
        Err(other) => panic!("expected the ambiguity refusal, got {other:?}"),
        Ok(_) => panic!("an ambiguous legacy save must be refused, not loaded"),
    }
}

/// Reach-guard: the restore really ran on the saved history (Any-set entry
/// and records carried over) and finalized with layers flushed (no manual
/// `flush_layers` in these rows).
fn assert_restore_ran(pre: &GameState, restored: &GameState, id: ObjectId) {
    assert_eq!(
        restored.objects_that_dealt_damage.contains(&id),
        pre.objects_that_dealt_damage.contains(&id),
        "the Any-set entry survives restore"
    );
    assert_eq!(
        restored.damage_dealt_this_turn.len(),
        pre.damage_dealt_this_turn.len(),
        "the this-turn damage records survive restore"
    );
    assert!(
        !restored.layers_dirty.is_dirty(),
        "the restore finalized with layers flushed"
    );
}

/// (combat latch, noncombat latch).
fn kinds(state: &GameState, id: ObjectId) -> (bool, bool) {
    let latch = &state.objects[&id].dealt_damage_kinds;
    (
        latch.has(DamageKindFilter::CombatOnly),
        latch.has(DamageKindFilter::NoncombatOnly),
    )
}

/// Records written for `source`.
fn records_of(state: &GameState, source: ObjectId) -> Vec<DamageRecord> {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == source)
        .cloned()
        .collect()
}

/// Whether an opponent's bolt can target `id` on the restored state.
fn opponent_can_target(restored: GameState, id: ObjectId, opp_bolt: ObjectId) -> bool {
    let mut runner = GameRunner::from_state(restored);
    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    can_target(&legal, id, P0)
}

/// Pass priority until the phase is `phase` (same turn).
fn pass_to_phase(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..40 {
        if runner.state().phase == phase {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected window: {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("never reached {phase:?}");
}

/// Pass priority until the next turn begins (`start_next_turn` clears
/// `damage_dealt_this_turn`).
fn pass_to_next_turn(runner: &mut GameRunner) {
    let start = runner.state().turn_number;
    for _ in 0..200 {
        if runner.state().turn_number != start {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected window while passing to the next turn: {:?}",
            runner.state().waiting_for
        );
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!("the next turn never began");
}

/// Ruric (verbatim Oracle) attacks P1 for 7 combat damage this turn; it entered
/// a previous turn. Returns the pre-save state (layers flushed), Ruric, and the
/// opponent's bolt.
fn same_turn_combat_fixture() -> (GameState, ObjectId, ObjectId) {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    let life_before = runner.state().players[1].life;
    run_combat(&mut runner, &[ruric], &[]);
    assert_eq!(runner.state().players[1].life, life_before - 7);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_ne!(
        pre.objects[&ruric].entered_battlefield_turn,
        Some(pre.turn_number),
        "fixture: Ruric entered a previous turn"
    );
    assert_eq!(kinds(&pre, ruric), (true, false));
    assert!(
        !has_hexproof(&pre.objects[&ruric]),
        "pre-save control: hexproof is gone"
    );
    (pre, ruric, opp_bolt)
}

/// Ruric entered THIS turn (typed mutation of `entered_battlefield_turn`, the
/// field is `pub`) and dealt only noncombat damage (Rabid Bite, verbatim).
fn same_turn_noncombat_entrant_fixture() -> (GameState, ObjectId, ObjectId) {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let victim = scenario.add_creature(P1, "Victim", 0, 8).id();
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .id();
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let turn = state.turn_number;
        state
            .objects
            .get_mut(&ruric)
            .unwrap()
            .entered_battlefield_turn = Some(turn);
    }
    runner.cast(bite).target_objects(&[ruric, victim]).resolve();
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        7
    );
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    let obj = &pre.objects[&ruric];
    assert_eq!(obj.entered_battlefield_turn, Some(pre.turn_number));
    let records = records_of(&pre, ruric);
    assert_eq!(records.len(), 1);
    assert!(!records[0].is_combat);
    assert_eq!(records[0].source_incarnation, Some(obj.incarnation));
    assert_eq!(kinds(&pre, ruric), (false, true));
    assert!(has_hexproof(obj), "pre-save control: hexproof stays");
    (pre, ruric, opp_bolt)
}

/// S-guard: the record the adapter rows install by typed mutation (decoded
/// from old-format JSON) matches, on its six damage-history fields, the record
/// real combat writes, so the adapter-built history cannot drift from the
/// writer.
#[test]
fn s_guard_adapter_record_shape_matches_real_combat_record() {
    let (pre, ruric, _) = same_turn_combat_fixture();
    let written = records_of(&pre, ruric);
    assert_eq!(written.len(), 1);
    let written = &written[0];
    let incarnation = pre.objects[&ruric].incarnation;
    let typed: DamageRecord = serde_json::from_value(json!({
        "source_id": ruric,
        "source_controller": P0,
        "target": TargetRef::Player(P1),
        "amount": 7,
        "is_combat": true,
        "source_incarnation": incarnation,
    }))
    .expect("old-format damage record decodes");
    assert_eq!(typed.source_id, written.source_id);
    assert_eq!(typed.source_controller, written.source_controller);
    assert_eq!(typed.target, written.target);
    assert_eq!(typed.amount, written.amount);
    assert_eq!(typed.is_combat, written.is_combat);
    assert_eq!(typed.source_incarnation, written.source_incarnation);
}

/// S1 - CR 120.2a + CR 400.7: an old save of a Ruric that dealt combat damage
/// this turn restores WITHOUT hexproof: the this-turn combat record of this
/// incarnation rebuilds the latch. Revert (no recovery): hexproof TRUE.
#[test]
fn s1_old_save_same_turn_combat_restores_without_hexproof() {
    let db = ruric_face_db();
    let (pre, ruric, opp_bolt) = same_turn_combat_fixture();
    let records = records_of(&pre, ruric);
    assert_eq!(records.len(), 1);
    assert!(records[0].is_combat);

    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1, "the old format lacks exactly Ruric's latch");
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    assert!(restored.objects_that_dealt_damage.contains(&ruric));
    assert_eq!(kinds(&restored, ruric), (true, false));
    assert!(
        !has_hexproof(&restored.objects[&ruric]),
        "a Ruric that dealt combat damage before the save must not regain hexproof"
    );
    assert!(opponent_can_target(restored, ruric, opp_bolt));

    // New-format control: the current save restores identically.
    let current = restore(current_save(&pre), &db);
    assert_eq!(
        current.objects[&ruric].dealt_damage_kinds,
        pre.objects[&ruric].dealt_damage_kinds
    );
    assert!(!has_hexproof(&current.objects[&ruric]));
}

/// S2 - CR 120.2b: Ruric entered this turn and dealt only noncombat damage;
/// its trusted this-turn records are its complete history, so the latch is
/// exactly {noncombat} and hexproof stays.
#[test]
fn s2_old_save_same_turn_noncombat_entrant_keeps_hexproof() {
    let db = ruric_face_db();
    let (pre, ruric, opp_bolt) = same_turn_noncombat_entrant_fixture();
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    assert_eq!(
        restored.objects[&ruric].entered_battlefield_turn,
        Some(restored.turn_number)
    );
    assert_eq!(kinds(&restored, ruric), (false, true));
    assert!(has_hexproof(&restored.objects[&ruric]));
    assert!(
        !opponent_can_target(restored, ruric, opp_bolt),
        "complete noncombat-only history keeps hexproof"
    );
}

/// S3 - CR 120.2a + CR 120.2b: an Any-set entry whose kind the save cannot
/// prove (Ruric entered before this turn; the records of earlier turns are
/// gone) is never attributed to a kind. Ruric's own static reads the combat
/// history, so the restore is refused instead of loading an invented one.
#[test]
fn s3_old_save_unprovable_history_is_refused() {
    let db = ruric_face_db();

    // (a) Combat in an earlier turn: the records were cleared at the start of
    // this turn.
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let mut runner = scenario.build();
    run_combat(&mut runner, &[ruric], &[]);
    let combat_turn = runner.state().turn_number;
    pass_to_next_turn(&mut runner);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_eq!(pre.turn_number, combat_turn + 1);
    assert!(records_of(&pre, ruric).is_empty(), "no this-turn record");
    assert!(pre.objects_that_dealt_damage.contains(&ruric));
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    assert_ambiguous_refusal(try_restore(json, &db), ruric);

    // (b) The maintainer's witness: Ruric entered before this turn and its
    // only this-turn record is noncombat (Rabid Bite). The live Ruric keeps
    // hexproof; an earlier turn's history cannot be proven from the save, so
    // the restore is refused rather than fabricating combat damage and
    // dropping hexproof.
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let victim = scenario.add_creature(P1, "Victim", 0, 8).id();
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .id();
    let mut runner = scenario.build();
    runner.cast(bite).target_objects(&[ruric, victim]).resolve();
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_ne!(
        pre.objects[&ruric].entered_battlefield_turn,
        Some(pre.turn_number)
    );
    assert_eq!(records_of(&pre, ruric).len(), 1);
    assert_eq!(kinds(&pre, ruric), (false, true));
    assert!(has_hexproof(&pre.objects[&ruric]), "live: noncombat only");
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    assert_ambiguous_refusal(try_restore(json, &db), ruric);
}

/// S3-control - the refusal is scoped to games that can read the damage kind.
/// A creature with unprovable earlier-turn history, in a game where nothing
/// reads the kind, restores exactly as it did before the per-kind latch: its
/// latch is left empty (nothing invented) and the Any-set entry survives.
#[test]
fn s3_control_ambiguous_history_without_a_kind_reader_in_the_game_restores() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let bear = scenario.add_creature(P0, "Old Bear", 2, 2).id();
    let mut runner = scenario.build();
    run_combat(&mut runner, &[bear], &[]);
    pass_to_next_turn(&mut runner);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert!(pre.objects_that_dealt_damage.contains(&bear));
    assert!(records_of(&pre, bear).is_empty());
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, bear);
    assert_eq!(kinds(&restored, bear), (false, false), "nothing invented");
}

/// S3-mirror - the Mirage Mirror shape. The object with unprovable history has
/// no kind-reading static of its own, but Ruric Thar is in the game (here in
/// hand), and CR 707.2a + CR 611.3a let a copy effect hand the object Ruric's
/// static later. An empty latch would then read "has not dealt combat damage",
/// so the save is refused whatever zone the reader sits in.
#[test]
fn s3_mirror_kind_reader_elsewhere_in_the_game_refuses_the_restore() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let bear = scenario.add_creature(P0, "Old Bear", 2, 2).id();
    scenario
        .add_creature_to_hand_from_oracle(P0, RURIC_NAME, 7, 7, RURIC_ORACLE_TEXT)
        .with_keyword(Keyword::Trample);
    let mut runner = scenario.build();
    run_combat(&mut runner, &[bear], &[]);
    pass_to_next_turn(&mut runner);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert!(pre.objects_that_dealt_damage.contains(&bear));
    assert!(records_of(&pre, bear).is_empty());
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    assert_ambiguous_refusal(try_restore(json, &db), bear);
}

/// S3-wish - the kind reader is outside the game. Ruric Thar sits in a
/// player's sideboard (CR 400.11a), where a Wish effect can fetch it
/// (CR 400.11b); it is a `DeckEntry` in `deck_pools`, not a `GameObject`. The
/// creature with unprovable history is still refused: the fetched Ruric could
/// be copied onto it (CR 707.2a + CR 611.3a).
#[test]
fn s3_wish_kind_reader_in_the_sideboard_refuses_the_restore() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let bear = scenario.add_creature(P0, "Old Bear", 2, 2).id();
    let mut runner = scenario.build();
    run_combat(&mut runner, &[bear], &[]);
    pass_to_next_turn(&mut runner);
    flush_layers(runner.state_mut());
    let mut pre = runner.state().clone();
    let ruric_face = db.get_face_by_name(RURIC_NAME).expect("Ruric face");
    let mut pool = engine::types::game_state::PlayerDeckPool {
        player: P0,
        ..Default::default()
    };
    pool.current_sideboard = std::sync::Arc::new(vec![
        engine::game::deck_loading::DeckEntry::from_resolved_face(&db, ruric_face, 1),
    ]);
    pre.deck_pools.push(pool);
    assert!(pre.objects_that_dealt_damage.contains(&bear));
    assert!(
        pre.objects.values().all(|obj| obj.name != RURIC_NAME),
        "the reader is outside the game"
    );
    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    assert_ambiguous_refusal(try_restore(json, &db), bear);
}

/// S4 - a current-format save restores unchanged (the recovery's trigger is an
/// EMPTY latch on an Any-set member), and restoring a migrated old save a
/// second time is a no-op. A Ruric with no damage history is untouched.
#[test]
fn s4_current_format_save_round_trips_unchanged_and_migration_is_idempotent() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let home = add_ruric(&mut scenario, P0, 7);
    let mut runner = scenario.build();
    run_combat(&mut runner, &[ruric], &[]);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();

    let json = current_save(&pre);
    assert!(
        json.to_string().contains("dealt_damage_kinds"),
        "current format"
    );
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    for id in [ruric, home] {
        assert_eq!(
            serde_json::to_value(restored.objects[&id].dealt_damage_kinds).unwrap(),
            serde_json::to_value(pre.objects[&id].dealt_damage_kinds).unwrap()
        );
    }
    assert!(!restored.objects_that_dealt_damage.contains(&home));
    assert!(restored.objects[&home].dealt_damage_kinds.is_empty());
    assert!(has_hexproof(&restored.objects[&home]));
    let again = restore(current_save(&restored), &db);
    assert_eq!(
        again.objects[&ruric].dealt_damage_kinds,
        restored.objects[&ruric].dealt_damage_kinds
    );

    // Idempotence of the migration itself.
    let (old, _) = old_format_save(&pre);
    let migrated = restore(old, &db);
    assert_eq!(kinds(&migrated, ruric), (true, false));
    let second = restore(current_save(&migrated), &db);
    assert_eq!(
        second.objects[&ruric].dealt_damage_kinds,
        migrated.objects[&ruric].dealt_damage_kinds
    );
    assert_eq!(
        second.objects_that_dealt_damage,
        migrated.objects_that_dealt_damage
    );
}

/// Verbatim Oracle texts of the four "hasn't dealt damage yet" (Any-kind)
/// siblings: (name, keywords, Oracle text, power, toughness).
const ANY_SIBLINGS: &[(&str, &[&str], &str, i32, i32)] = &[
    (
        "Karakyk Guardian",
        &["Flying", "Vigilance", "Trample"],
        "Flying, vigilance, trample\nThis creature has hexproof as long as it hasn't dealt damage yet. (It can't be the target of spells or abilities your opponents control.)",
        6,
        5,
    ),
    (
        "Palladia-Mors, the Ruiner",
        &["Flying", "Vigilance", "Trample"],
        "Flying, vigilance, trample\nPalladia-Mors has hexproof as long as it hasn't dealt damage yet.",
        6,
        6,
    ),
    (
        "Oyaminartok, Polar Werebear",
        &[],
        "Oyaminartok, Polar Werebear has hexproof if it hasn't dealt damage yet.\nWhenever Oyaminartok deals combat damage to a player, create a Food token.\n{U}, Sacrifice a Food: Draft a card from Oyaminartok's spellbook. When you do, add {U}{U}{U}. Spend this mana only to cast blue creature spells.",
        4,
        5,
    ),
    (
        "Ratonhnhaké꞉ton",
        &[],
        "As long as Ratonhnhaké꞉ton hasn't dealt damage yet, it has hexproof and can't be blocked.\nWhenever Ratonhnhaké꞉ton deals combat damage to a player, create a 1/1 black Assassin creature token with menace. When you do, return target Equipment card from your graveyard to the battlefield, then attach it to that token.",
        3,
        3,
    ),
];

/// S5 - `DamageKindFilter::Any` readers consult only the Any set: each of the
/// four siblings that dealt damage has no hexproof before the save and after
/// the old-format restore, and a non-dealing copy of each keeps hexproof.
#[test]
fn s5_any_kind_siblings_unaffected_by_restore() {
    let db = ruric_face_db();
    let any_condition = StaticCondition::Not {
        condition: Box::new(StaticCondition::SourceHasDealtDamage {
            kind: DamageKindFilter::Any,
        }),
    };
    let mut scenario = base_scenario();
    let mut pairs = Vec::new();
    for (name, keywords, text, power, toughness) in ANY_SIBLINGS {
        let mut ids = [ObjectId(0); 2];
        for slot in &mut ids {
            *slot = scenario
                .add_creature(P0, name, *power, *toughness)
                .from_oracle_text_with_keywords(keywords, text)
                .id();
        }
        pairs.push((*name, ids[0], ids[1]));
    }
    let victim = scenario.add_creature(P1, "Victim", 0, 40).id();
    let bites: Vec<ObjectId> = pairs
        .iter()
        .map(|_| {
            scenario
                .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
                .id()
        })
        .collect();
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    {
        // The dealers entered this turn, so their stripped history is provable
        // (complete) and the restore recovers it instead of refusing.
        let state = runner.state_mut();
        let turn = state.turn_number;
        for (_, dealer, _) in &pairs {
            state
                .objects
                .get_mut(dealer)
                .unwrap()
                .entered_battlefield_turn = Some(turn);
        }
    }
    for ((_, dealer, _), bite) in pairs.iter().zip(&bites) {
        runner
            .cast(*bite)
            .target_objects(&[*dealer, victim])
            .resolve();
    }
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    for (name, dealer, control) in &pairs {
        for id in [dealer, control] {
            let conditions = hexproof_conditions(pre.objects[id].static_definitions.0.iter());
            assert!(
                !conditions.is_empty()
                    && conditions
                        .iter()
                        .all(|c| c.as_ref() == Some(&any_condition)),
                "{name}: parsed Not(SourceHasDealtDamage {{ Any }}), got {conditions:?}"
            );
        }
        assert!(pre.objects_that_dealt_damage.contains(dealer), "{name}");
        assert!(
            !has_hexproof(&pre.objects[dealer]),
            "{name}: dealer, pre-save"
        );
        assert!(
            has_hexproof(&pre.objects[control]),
            "{name}: control, pre-save"
        );
    }

    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, pairs.len());
    let restored = restore(json, &db);
    assert_eq!(
        restored.objects_that_dealt_damage, pre.objects_that_dealt_damage,
        "Any-set membership unchanged"
    );
    assert!(!restored.layers_dirty.is_dirty());
    for (name, dealer, control) in &pairs {
        assert!(!has_hexproof(&restored.objects[dealer]), "{name}: dealer");
        assert!(has_hexproof(&restored.objects[control]), "{name}: control");
    }
    let mut runner = GameRunner::from_state(restored);
    let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
    for (name, dealer, control) in &pairs {
        assert!(can_target(&legal, *dealer, P0), "{name}: dealer targetable");
        assert!(
            !can_target(&legal, *control, P0),
            "{name}: control hexproof"
        );
    }
}

/// S6 - CR 400.7: Ruric dealt combat damage, was blinked (a new object), then
/// dealt only noncombat damage. The old incarnation's combat record must not
/// leak into the new object's latch. Revert (drop the incarnation comparison):
/// hexproof FALSE.
#[test]
fn s6_old_save_stale_incarnation_record_is_ignored() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let victim = scenario.add_creature(P1, "Victim", 0, 8).id();
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .id();
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    run_combat(&mut runner, &[ruric], &[]);
    let old_incarnation = runner.state().objects[&ruric].incarnation;
    pass_to_phase(&mut runner, Phase::PostCombatMain);
    {
        let state = runner.state_mut();
        let mut events = Vec::new();
        move_to_zone(state, ruric, Zone::Exile, &mut events);
        move_to_zone(state, ruric, Zone::Battlefield, &mut events);
        flush_layers(state);
    }
    assert!(!runner.state().objects_that_dealt_damage.contains(&ruric));
    runner.cast(bite).target_objects(&[ruric, victim]).resolve();
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        7
    );
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    let obj = &pre.objects[&ruric];
    assert_ne!(obj.incarnation, old_incarnation);
    assert_eq!(obj.entered_battlefield_turn, Some(pre.turn_number));
    let records = records_of(&pre, ruric);
    assert!(
        records
            .iter()
            .any(|r| r.is_combat && r.source_incarnation == Some(old_incarnation)),
        "the old incarnation's combat record is still in this turn's records"
    );
    assert!(records
        .iter()
        .any(|r| !r.is_combat && r.source_incarnation == Some(obj.incarnation)));
    assert!(pre.objects_that_dealt_damage.contains(&ruric));
    assert_eq!(kinds(&pre, ruric), (false, true));

    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    assert_eq!(kinds(&restored, ruric), (false, true));
    assert!(has_hexproof(&restored.objects[&ruric]));
    assert!(
        !opponent_can_target(restored, ruric, opp_bolt),
        "the new object never dealt combat damage: hexproof stays"
    );
}

/// S7 - per object, battlefield only: only the Any-set Ruric on the
/// battlefield changes; a second Ruric with no history and an exiled Any-set
/// id (inconsistent data) stay latch-empty.
#[test]
fn s7_old_save_recovery_is_per_object_and_battlefield_only() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let attacker = add_ruric(&mut scenario, P0, 7);
    let home = add_ruric(&mut scenario, P0, 7);
    let exiled = add_ruric(&mut scenario, P0, 7);
    let mut runner = scenario.build();
    {
        let mut events = Vec::new();
        move_to_zone(runner.state_mut(), exiled, Zone::Exile, &mut events);
    }
    run_combat(&mut runner, &[attacker], &[]);
    runner.state_mut().objects_that_dealt_damage.insert(exiled);
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_eq!(pre.objects[&exiled].zone, Zone::Exile);
    let mut expected: Vec<_> = vec![attacker, exiled];
    expected.sort_by_key(|id| id.0);
    let mut any: Vec<_> = pre.objects_that_dealt_damage.iter().copied().collect();
    any.sort_by_key(|id| id.0);
    assert_eq!(any, expected);

    let (json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, attacker);
    assert_eq!(kinds(&restored, attacker), (true, false));
    assert!(!has_hexproof(&restored.objects[&attacker]));
    assert_eq!(kinds(&restored, home), (false, false));
    assert!(has_hexproof(&restored.objects[&home]));
    assert_eq!(restored.objects[&exiled].zone, Zone::Exile);
    assert_eq!(kinds(&restored, exiled), (false, false));
}

/// S8 - a non-empty latch is never overwritten, even when a this-turn record
/// disagrees with it (a state the current build never produces).
#[test]
fn s8_present_latch_is_never_overwritten() {
    let db = ruric_face_db();
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let victim = scenario.add_creature(P1, "Victim", 0, 8).id();
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .id();
    let mut runner = scenario.build();
    runner.cast(bite).target_objects(&[ruric, victim]).resolve();
    {
        let state = runner.state_mut();
        let mut combat = records_of(state, ruric)
            .pop()
            .expect("the noncombat record");
        combat.is_combat = true;
        state.damage_dealt_this_turn.push_back(combat);
    }
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_eq!(kinds(&pre, ruric), (false, true));
    let json = current_save(&pre);
    assert!(json.to_string().contains("dealt_damage_kinds"));
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    assert_eq!(kinds(&restored, ruric), (false, true));
    assert!(has_hexproof(&restored.objects[&ruric]));
}

/// S9 - a record without `source_incarnation` (a save written before the
/// field existed) cannot be proven to be this incarnation's and is not
/// trusted: the same-turn noncombat entrant of S2 then has no provable
/// history, and Ruric's kind-reading static refuses the restore. The
/// difference from S2 is the absent key alone.
#[test]
fn s9_pre_field_record_without_incarnation_is_not_trusted() {
    let db = ruric_face_db();
    let (pre, ruric, _) = same_turn_noncombat_entrant_fixture();
    let (mut json, stripped) = old_format_save(&pre);
    assert_eq!(stripped, 1);
    assert_eq!(strip_record_incarnation(&mut json, ruric), 1);
    assert_ambiguous_refusal(try_restore(json, &db), ruric);
}

/// Builds the S10 fixture: a printed Ruric (`add_real_card`, carrying
/// `printed_ref`) from the one-face database, optionally attacking P1 this
/// turn. Returns the pre-save state, Ruric and the opponent's bolt.
fn printed_ruric_fixture(db: &CardDatabase, attack: bool) -> (GameState, ObjectId, ObjectId) {
    let mut scenario = base_scenario();
    let ruric = scenario.add_real_card(P0, RURIC_NAME, Zone::Battlefield, db);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&ruric].printed_ref,
        Some(PrintedCardRef {
            oracle_id: RURIC_ORACLE_ID.to_string(),
            face_name: RURIC_NAME.to_string(),
        })
    );
    assert_eq!(
        hexproof_conditions(runner.state().objects[&ruric].static_definitions.0.iter()),
        vec![Some(current_ruric_condition())]
    );
    if attack {
        let life_before = runner.state().players[1].life;
        run_combat(&mut runner, &[ruric], &[]);
        assert_eq!(runner.state().players[1].life, life_before - 7);
    }
    flush_layers(runner.state_mut());
    (runner.state().clone(), ruric, opp_bolt)
}

/// F3 on a save: strip the latch and patch the old `Unrecognized` static into
/// both static lists of `id`, with the pre-restore JSON guards.
fn old_static_save(pre: &GameState, id: ObjectId) -> (Value, usize) {
    let (mut json, stripped) = old_format_save(pre);
    assert_eq!(
        patch_old_static(&mut json, id),
        2,
        "both static lists patched"
    );
    let mut objects = Vec::new();
    object_jsons(&json, id, &mut objects);
    assert!(!objects.is_empty());
    for object in objects {
        let text = Value::Object(object.clone()).to_string();
        assert!(
            !text.contains("SourceHasDealtDamage"),
            "only the old static remains"
        );
        assert!(text.contains(OLD_RURIC_CONDITION_TEXT));
        assert!(object.contains_key("printed_ref"), "printed_ref is saved");
    }
    (json, stripped)
}

/// S10 - the reapply half end to end: an old save carries the OLD
/// `Unrecognized` static (evaluated true) and no latch. Restore replaces the
/// static with the current printed one and reads it against the recovered
/// latch: hexproof FALSE. Reverting the recovery leaves hexproof TRUE; the
/// decode migration (B6) rewrites the saved condition before the reapply, so
/// the reapply and the migration each install the current condition here.
/// Control: with no damage history the current static is still installed and
/// hexproof is TRUE.
#[test]
fn s10_old_static_is_reapplied_and_read_against_the_recovered_latch() {
    let db = ruric_face_db();
    let (pre, ruric, opp_bolt) = printed_ruric_fixture(&db, true);
    assert!(!has_hexproof(&pre.objects[&ruric]));
    let (json, stripped) = old_static_save(&pre, ruric);
    assert_eq!(stripped, 1);
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, ruric);
    let obj = &restored.objects[&ruric];
    // Checked first: reverting the recovery (empty latch) leaves hexproof TRUE
    // here; the saved `Unrecognized` is replaced by both the decode migration
    // and the reapply.
    assert!(
        !has_hexproof(obj),
        "the current static read against the recovered combat latch ends hexproof"
    );
    assert_eq!(
        hexproof_conditions(obj.static_definitions.0.iter()),
        vec![Some(current_ruric_condition())],
        "reapply replaced the saved Unrecognized static"
    );
    assert_eq!(
        hexproof_conditions(obj.base_static_definitions.iter()),
        vec![Some(current_ruric_condition())]
    );
    assert_eq!(kinds(&restored, ruric), (true, false));
    assert!(opponent_can_target(restored, ruric, opp_bolt));

    // Control: no damage history.
    let (pre, ruric, opp_bolt) = printed_ruric_fixture(&db, false);
    let (json, stripped) = old_static_save(&pre, ruric);
    assert_eq!(stripped, 0);
    let restored = restore(json, &db);
    assert!(!restored.layers_dirty.is_dirty());
    let obj = &restored.objects[&ruric];
    assert_eq!(
        hexproof_conditions(obj.static_definitions.0.iter()),
        vec![Some(current_ruric_condition())]
    );
    assert!(obj.dealt_damage_kinds.is_empty());
    assert!(restored.objects_that_dealt_damage.is_empty());
    assert!(has_hexproof(obj));
    assert!(!opponent_can_target(restored, ruric, opp_bolt));
}

// ---------------------------------------------------------------------------
// B4: a player-damage leg's remaining results survive a paused result.
// CR 120.3f and CR 120.3g (702.164c): lifelink and toxic each happen in
// addition to the damage's other results; CR 120.3a/b give the life loss or
// poison result; CR 120.4c: the dealt damage is processed into its results,
// as modified by replacement effects that interact with them. Expected values
// are derived from those rules per chosen CR 616.1 order, never copied from a
// base run.
// ---------------------------------------------------------------------------

/// Verbatim Oracle text of Necrogen Communion (Aura).
const NECROGEN_COMMUNION_ORACLE_TEXT: &str = "Enchant creature you control\nEnchanted creature has toxic 2. (Players dealt combat damage by it also get two poison counters.)\nWhen enchanted creature dies, return that card to the battlefield under your control.";

/// Verbatim Oracle text of Plague Stinger.
const PLAGUE_STINGER_ORACLE_TEXT: &str = "Flying\nInfect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)";

/// A printed Necrogen Communion Aura for P0 (verbatim Oracle; the curated
/// card fixture does not carry it, so it is built like `add_phyresis`).
fn add_necrogen_communion(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(P0, "Necrogen Communion", NECROGEN_COMMUNION_ORACLE_TEXT)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], NECROGEN_COMMUNION_ORACLE_TEXT)
        .id()
}

/// Attach Necrogen Communion through the production attach authority and
/// prove the host has toxic 2 (CR 613.1f) before any damage is dealt.
fn attach_necrogen_communion(runner: &mut GameRunner, aura: ObjectId, host: ObjectId) {
    attach_to(runner.state_mut(), aura, host);
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&host]
            .keywords
            .contains(&Keyword::Toxic(2)),
        "reach-guard: Necrogen Communion grants toxic 2 to the enchanted creature"
    );
}

/// The open poison-counter replacement choice: (chooser, actor, receiver,
/// count, candidate_count).
fn poison_prompt(runner: &GameRunner) -> (PlayerId, PlayerId, PlayerId, u32, usize) {
    let state = runner.state();
    let WaitingFor::ReplacementChoice {
        player,
        candidate_count,
        ..
    } = state.waiting_for
    else {
        panic!("expected a ReplacementChoice, got {:?}", state.waiting_for);
    };
    let pending = state.pending_replacement.as_ref().expect("pending choice");
    let ProposedEvent::AddCounter {
        placement:
            CounterPlacement::Player {
                actor,
                player_id,
                counter_kind: PlayerCounterKind::Poison,
                ..
            },
        count,
        ..
    } = pending.proposed
    else {
        panic!("expected a poison AddCounter, got {:?}", pending.proposed);
    };
    (player, actor, player_id, count, candidate_count)
}

/// Positive life changes of `player` in `events`.
fn gains_of(events: &[GameEvent], player: PlayerId) -> Vec<i32> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == player && *amount > 0 => Some(*amount),
            _ => None,
        })
        .collect()
}

/// `DamageDealt` events as comparable tuples (source, target, amount, combat).
fn damage_tuples(events: &[GameEvent]) -> Vec<(ObjectId, TargetRef, u32, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                is_combat,
                ..
            } => Some((*source_id, target.clone(), *amount, *is_combat)),
            _ => None,
        })
        .collect()
}

/// Ruric (power 5) enchanted with Phyresis (infect) and Necrogen Communion
/// (toxic 2), optionally with one Vorinclex per player.
fn infect_toxic_ruric(pair: bool) -> (GameRunner, ObjectId, Option<(ObjectId, ObjectId)>) {
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 5);
    let phyresis = add_phyresis(&mut scenario);
    let communion = add_necrogen_communion(&mut scenario);
    let vorinclex = pair.then(|| add_two_vorinclex(&mut scenario));
    let mut runner = scenario.build();
    attach_phyresis(&mut runner, phyresis, ruric);
    attach_necrogen_communion(&mut runner, communion, ruric);
    assert!(runner.state().objects[&ruric]
        .keywords
        .contains(&Keyword::Infect));
    (runner, ruric, vorinclex)
}

/// B4-1 / B4-2 - CR 120.3b + CR 120.3g + CR 616.1: Phyresis + Necrogen
/// Communion Ruric (infect, toxic 2) attacks P1 under the Vorinclex pair. The
/// infect poison result pauses; the toxic result is parked with the occurrence
/// and, after the answer, proposed as its own poison event (a second prompt).
/// Derived per order: infect 5 doubled-then-halved 5, halved-then-doubled
/// floor(5/2)*2 = 4; toxic 2 either way (2*2/2 = 2, floor(2/2)*2 = 2). The
/// damage fact is recorded once, at the infect pause (CR 120.4b).
#[test]
fn b4_1_infect_pause_keeps_the_toxic_result() {
    for infect_double_first in [true, false] {
        for toxic_double_first in [true, false] {
            let label = format!(
                "infect_double_first={infect_double_first} toxic_double_first={toxic_double_first}"
            );
            let (mut runner, ruric, vorinclex) = infect_toxic_ruric(true);
            let (doubler, halver) = vorinclex.unwrap();
            let infect_result = if infect_double_first { 5 } else { 4 };
            let drive = drive_combat(&mut runner, &[ruric], &[], |runner, n| {
                let (chooser, actor, receiver, count, candidates) = poison_prompt(runner);
                assert_eq!(
                    (chooser, actor, receiver, candidates),
                    (P1, P0, P1, 2),
                    "{label}"
                );
                let state = runner.state();
                let double_first = match n {
                    1 => {
                        assert_eq!(count, 5, "{label}: prompt 1 is the infect result");
                        let stash = state
                            .pending_damage_post_loss
                            .as_ref()
                            .expect("the infect pause parks the owed toxic result");
                        assert!(stash.is_combat);
                        assert_eq!(stash.stage, DamagePostLossStage::LifelinkGain);
                        assert_eq!(stash.toxic_poison, 2);
                        assert_eq!(stash.actual_amount, 5);
                        assert_eq!(stash.source_id, ruric);
                        assert!(!stash.has_lifelink);
                        assert_eq!(state.players[1].poison_counters, 0);
                        infect_double_first
                    }
                    2 => {
                        assert_eq!(count, 2, "{label}: prompt 2 is the toxic result");
                        assert!(state.pending_damage_post_loss.is_none());
                        assert_eq!(state.players[1].poison_counters, infect_result);
                        // B4-2: recorded once, before the toxic answer.
                        assert_eq!(records_from(state, ruric), 1);
                        assert!(state.objects[&ruric]
                            .dealt_damage_kinds
                            .has(DamageKindFilter::CombatOnly));
                        assert!(!hexproof_now(state, ruric));
                        toxic_double_first
                    }
                    other => panic!("{label}: unexpected prompt {other}"),
                };
                candidate_from(runner, if double_first { doubler } else { halver })
            });
            assert_eq!(drive.prompts, 2, "{label}: the toxic result was proposed");
            assert_eq!(
                runner.state().players[1].poison_counters,
                infect_result + 2,
                "{label}: infect result + toxic result"
            );
            assert_eq!(
                runner.state().players[1].life,
                20,
                "{label}: infect causes no loss"
            );
            assert!(runner.state().pending_damage_post_loss.is_none());
            // B4-2 / B4-3: the same fact tuple as the unpaused run.
            assert_eq!(
                fact_snapshot(&runner, &drive, ruric),
                (1, 1, true, true, false, false),
                "{label}"
            );
        }
    }
}

/// B4-3 - unpaused parity: the same Ruric and Auras without Vorinclex. CR
/// 120.3b gives 5 poison, CR 120.3g 2 more in addition: 7 poison, no loss.
#[test]
fn b4_3_unpaused_infect_toxic_parity() {
    let (mut runner, ruric, _) = infect_toxic_ruric(false);
    let drive = drive_combat(&mut runner, &[ruric], &[], |_, _| {
        panic!("no replacement choice without Vorinclex")
    });
    assert_eq!(drive.prompts, 0);
    assert_eq!(runner.state().players[1].poison_counters, 7);
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        fact_snapshot(&runner, &drive, ruric),
        (1, 1, true, true, false, false)
    );
}

/// B4-4 / B4-5 driver: R10's Horde board (Rest in Peace + Leyline of the Void
/// turn the survivor's combat damage into a mill whose graveyard moves each
/// need an ordering), Ruric power 3 with optional `Toxic(2)`, optional
/// Vorinclex pair (SURVIVOR doubles, HORDE halves). Returns (prompts, loss
/// prompts, toxic prompts, Horde poison, records, combat latch).
fn horde_loss_then_toxic(toxic: bool, pair: bool) -> (usize, usize, usize, u32, usize, bool) {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = horde_scenario();
    scenario.add_real_card(SURVIVOR, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(SURVIVOR, "Leyline of the Void", Zone::Battlefield, db);
    let extra: Vec<Keyword> = if toxic {
        vec![Keyword::Toxic(2)]
    } else {
        vec![]
    };
    let ruric = add_ruric_with(&mut scenario, SURVIVOR, 3, &extra);
    if pair {
        scenario.add_real_card(SURVIVOR, VORINCLEX, Zone::Battlefield, db);
        scenario.add_real_card(HORDE, VORINCLEX, Zone::Battlefield, db);
    }
    for _ in 0..10 {
        scenario.add_real_card(HORDE, "Lightning Bolt", Zone::Library, db);
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    park_survivor_priority(&mut runner);
    flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&ruric]
            .keywords
            .contains(&Keyword::Toxic(2)),
        toxic,
        "reach-guard: the toxic keyword is present exactly when requested"
    );
    let label = format!("toxic={toxic} pair={pair}");

    runner.pass_both_players();
    runner
        .declare_attackers(&[(ruric, AttackTarget::Player(HORDE))])
        .expect("Ruric must be able to attack the Horde");
    let (mut prompts, mut loss_prompts, mut toxic_prompts) = (0, 0, 0);
    for _ in 0..60 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.pass_both_players(),
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            // CR 101.4c + CR 616.1: the redirected loss mills several cards at
            // once, so their controller first picks whose replacement decision
            // to make; announcement order keeps the original sequence.
            WaitingFor::ReplacementDecisionOrder { objects, .. } => {
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![objects[0]],
                    })
                    .expect("choose which simultaneous decision to make first");
            }
            WaitingFor::ReplacementChoice { .. } => {
                prompts += 1;
                let state = runner.state();
                let proposed = &state.pending_replacement.as_ref().unwrap().proposed;
                match proposed {
                    ProposedEvent::ZoneChange { .. } => {
                        loss_prompts += 1;
                        assert_eq!(
                            toxic_prompts, 0,
                            "{label}: every loss prompt precedes toxic"
                        );
                        // Reach-guard: the paused loss parked the leg's owed
                        // results, toxic included.
                        let stash = state
                            .pending_damage_post_loss
                            .as_ref()
                            .expect("the paused loss parks the leg's results");
                        assert!(stash.is_combat, "{label}");
                        assert_eq!(stash.stage, DamagePostLossStage::EmitAndRecord, "{label}");
                        assert_eq!(stash.toxic_poison, if toxic { 2 } else { 0 }, "{label}");
                        assert_eq!(stash.actual_amount, 3, "{label}");
                        assert_eq!(stash.source_id, ruric);
                        assert_eq!(records_from(state, ruric), 0, "{label}: not yet recorded");
                    }
                    ProposedEvent::AddCounter {
                        placement:
                            CounterPlacement::Player {
                                actor,
                                player_id,
                                counter_kind: PlayerCounterKind::Poison,
                                ..
                            },
                        count,
                        ..
                    } => {
                        toxic_prompts += 1;
                        assert_eq!(
                            (*actor, *player_id, *count),
                            (SURVIVOR, HORDE, 2),
                            "{label}"
                        );
                        // B4-5: the stage was EmitAndRecord, so the fact is
                        // written at the toxic pause, once.
                        assert!(state.pending_damage_post_loss.is_none(), "{label}");
                        assert_eq!(records_from(state, ruric), 1, "{label}");
                        assert!(state.objects[&ruric]
                            .dealt_damage_kinds
                            .has(DamageKindFilter::CombatOnly));
                        assert_eq!(state.players[HORDE.0 as usize].poison_counters, 0);
                    }
                    other => panic!("{label}: unexpected prompt {other:?}"),
                }
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("answer the CR 616.1 ordering prompt");
            }
            other => panic!("{label}: unexpected window during combat: {other:?}"),
        }
    }
    let state = runner.state();
    assert_eq!(
        state.phase,
        Phase::PostCombatMain,
        "{label}: combat completes"
    );
    assert!(
        state.pending_damage_post_loss.is_none(),
        "{label}: nothing orphaned"
    );
    assert!(state.pending_replacement.is_none(), "{label}");
    assert!(state.pending_combat_lifelink.is_none(), "{label}");
    (
        prompts,
        loss_prompts,
        toxic_prompts,
        state.players[HORDE.0 as usize].poison_counters,
        records_from(state, ruric),
        state.objects[&ruric]
            .dealt_damage_kinds
            .has(DamageKindFilter::CombatOnly),
    )
}

/// B4-4 - CR 120.3g: the maintainer's scenario. The Horde damage→mill redirect
/// pauses Ruric's loss result three times; after the last answer the toxic 2
/// still owed by the parked occurrence is given (2 poison), the fact is
/// recorded once. Control without `Toxic`: identical loss behaviour, no
/// poison.
#[test]
fn b4_4_loss_pause_then_toxic() {
    assert_eq!(
        horde_loss_then_toxic(true, false),
        (3, 3, 0, 2, 1, true),
        "toxic 2 is given after the paused loss"
    );
    assert_eq!(
        horde_loss_then_toxic(false, false),
        (3, 3, 0, 0, 1, true),
        "control: no toxic, same loss behaviour"
    );
}

/// B4-5 - loss pause, then a toxic pause under the Vorinclex pair: a 4th
/// prompt is the toxic ordering (asked of the Horde, the affected player), the
/// fact is written once at that toxic pause, and the answer gives 2 poison
/// (double-then-half 2, half-then-double 1*2 = 2). Combat completes with
/// nothing orphaned.
#[test]
fn b4_5_loss_pause_then_toxic_pause_records_once() {
    assert_eq!(horde_loss_then_toxic(true, true), (4, 3, 1, 2, 1, true));
}

/// B4-6 - CR 120.3f: a NONcombat infect + lifelink ping whose poison result
/// pauses parks the owed lifelink with the occurrence; after the answer P0
/// gains the 1 damage dealt, once. Sibling: without lifelink nothing is owed,
/// so nothing parks and no life changes.
#[test]
fn b4_6_noncombat_infect_pause_keeps_lifelink() {
    for lifelink in [true, false] {
        let mut scenario = base_scenario();
        let pinger = {
            let mut builder = scenario.add_creature(P0, "Infect Pinger", 1, 1);
            builder.from_oracle_text(PRODIGAL_PYROMANCER);
            builder.with_keyword(Keyword::Infect);
            if lifelink {
                builder.with_keyword(Keyword::Lifelink);
            }
            builder.id()
        };
        let (doubler, halver) = add_two_vorinclex(&mut scenario);
        let mut runner = scenario.build();
        let life = runner.state().players[0].life;

        let outcome = runner.activate(pinger, 0).target_player(P1).resolve();
        let mut events = outcome.events().to_vec();
        assert_poison_ordering_prompt(&runner, doubler, halver);
        let stash = runner.state().pending_damage_post_loss.clone();
        if lifelink {
            let stash = stash.expect("the infect pause parks the owed lifelink");
            assert!(!stash.is_combat);
            assert_eq!(stash.stage, DamagePostLossStage::LifelinkGain);
            assert!(stash.has_lifelink);
            assert_eq!(stash.toxic_poison, 0);
            assert_eq!(stash.actual_amount, 1);
        } else {
            assert!(stash.is_none(), "nothing owed parks nothing");
        }
        assert_eq!(
            runner.state().players[0].life,
            life,
            "nothing gained before the answer"
        );
        let index = candidate_from(&runner, doubler);
        let result = runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the poison ordering");
        events.extend(result.events);
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().pending_damage_post_loss.is_none());
        assert_eq!(runner.state().players[1].poison_counters, 1);
        let expected_gain = i32::from(lifelink);
        assert_eq!(
            runner.state().players[0].life,
            life + expected_gain,
            "lifelink={lifelink}: CR 120.3f gains the damage dealt"
        );
        assert_eq!(gains_of(&events, P0).len(), usize::from(lifelink));
        assert_eq!(records_from(runner.state(), pinger), 1);
        assert_eq!(damage_events(&events, pinger, false), 1);
    }
}

/// B4-7 - multi-leg: two infect + toxic 2 attackers and a plain attacker, all
/// at P1, under the Vorinclex pair (doubler chosen first each time). Prompts:
/// leg 1 infect (3), leg 1 toxic (2), leg 2 infect (2), leg 2 toxic (2).
/// Poison 3 + 2 + 2 + 2 = 9; the plain attacker's loss applies once (20 - 2).
#[test]
fn b4_7_multi_leg_parked_tail_and_remnant() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect, Keyword::Toxic(2)]);
    let second = {
        let mut builder = scenario.add_creature(P0, "Toxic Infector", 2, 2);
        builder.with_keyword(Keyword::Infect);
        builder.with_keyword(Keyword::Toxic(2));
        builder.id()
    };
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let (doubler, _halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();

    let mut seen = Vec::new();
    let drive = drive_combat(&mut runner, &[ruric, second, bear], &[], |runner, _| {
        let (chooser, _, receiver, count, candidates) = poison_prompt(runner);
        assert_eq!((chooser, receiver, candidates), (P1, P1, 2));
        let stash_source = runner
            .state()
            .pending_damage_post_loss
            .as_ref()
            .map(|stash| (stash.source_id, stash.toxic_poison));
        seen.push((count, stash_source));
        candidate_from(runner, doubler)
    });
    assert_eq!(
        seen,
        vec![
            (3, Some((ruric, 2))),
            (2, None),
            (2, Some((second, 2))),
            (2, None)
        ],
        "each leg's infect pause parks its toxic; each toxic prompt follows its leg"
    );
    assert_eq!(drive.prompts, 4);
    let state = runner.state();
    assert_eq!(state.players[1].poison_counters, 9);
    assert_eq!(state.players[1].life, 18, "the plain attacker's loss, once");
    for id in [ruric, second, bear] {
        assert_eq!(records_from(state, id), 1);
        assert_eq!(damage_events(&drive.events, id, true), 1);
    }
}

/// B4-10 - CR 120.3f + CR 120.3b + CR 120.3g: a lifelink + infect + toxic 2
/// Ruric (power 5) under the pair. Both poison results prompt; lifelink gains
/// the damage dealt (5), once, exactly as the unpaused control does, and the
/// poison total is 5 + 2 = 7 for the doubler-first orders.
#[test]
fn b4_10_lifelink_infect_toxic_under_the_pair() {
    let run = |pair: bool| {
        let mut scenario = base_scenario();
        let ruric = add_ruric_with(
            &mut scenario,
            P0,
            5,
            &[Keyword::Infect, Keyword::Toxic(2), Keyword::Lifelink],
        );
        let vorinclex = pair.then(|| add_two_vorinclex(&mut scenario));
        let mut runner = scenario.build();
        let life = runner.state().players[0].life;
        let mut counts = Vec::new();
        let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
            let (chooser, actor, receiver, count, _) = poison_prompt(runner);
            assert_eq!((chooser, actor, receiver), (P1, P0, P1));
            counts.push(count);
            candidate_from(runner, vorinclex.expect("prompts only with the pair").0)
        });
        let state = runner.state();
        (
            drive.prompts,
            counts,
            state.players[1].poison_counters,
            state.players[0].life - life,
            gains_of(&drive.events, P0),
            damage_tuples(&drive.events),
        )
    };
    let paused = run(true);
    assert_eq!(paused.0, 2, "both poison results prompted");
    assert_eq!(paused.1, vec![5, 2], "infect 5, then toxic 2");
    assert_eq!(paused.2, 7);
    assert_eq!(
        paused.3, 5,
        "lifelink gains the damage dealt, not the poison"
    );
    assert_eq!(paused.4, vec![5], "one gain event");
    assert_eq!(paused.5.len(), 1, "one combat DamageDealt");
    let unpaused = run(false);
    assert_eq!((unpaused.0, unpaused.2, unpaused.3), (0, 7, 5));
    assert_eq!(
        unpaused.4, paused.4,
        "the gain multiset matches the control"
    );
    assert_eq!(unpaused.5, paused.5, "the damage events match the control");
}

/// A test-built optional prevention of any counter placement on any player
/// (the typed shape `ReplacementMode::Optional` + `QuantityModification::Prevent`
/// that the mandatory CR 614.17c pre-check skips), on a P1 creature.
fn add_optional_counter_shield(scenario: &mut GameScenario) -> ObjectId {
    let mut def = ReplacementDefinition::new(ReplacementEvent::AddCounter);
    def.mode = ReplacementMode::Optional { decline: None };
    def.quantity_modification = Some(QuantityModification::Prevent);
    def.valid_player = Some(ReplacementPlayerScope::AnyPlayer);
    let mut builder = scenario.add_creature(P1, "Optional Counter Shield", 1, 1);
    builder.with_replacement_definition(def);
    builder.id()
}

/// B4-11 - CR 120.3f + CR 120.4b + CR 614.6: a non-combat infect + lifelink
/// ping whose poison ordering is answered with the optional shield, which is
/// then accepted, ends `Prevented`. The poison result was prevented, but the
/// damage was dealt, so the lifelink parked with the occurrence still gains 1
/// (derived from CR 120.3f, not copied from a base run; the base dropped it
/// and stranded the stash). Nothing is gained twice afterwards.
#[test]
fn b4_11_prevented_answer_still_settles_the_noncombat_stash() {
    let mut scenario = base_scenario();
    let pinger = {
        let mut builder = scenario.add_creature(P0, "Infect Pinger", 1, 1);
        builder.from_oracle_text(PRODIGAL_PYROMANCER);
        builder.with_keyword(Keyword::Infect);
        builder.with_keyword(Keyword::Lifelink);
        builder.id()
    };
    add_two_vorinclex(&mut scenario);
    let shield = add_optional_counter_shield(&mut scenario);
    let mut runner = scenario.build();
    let life = runner.state().players[0].life;

    let outcome = runner.activate(pinger, 0).target_player(P1).resolve();
    let mut events = outcome.events().to_vec();
    let (chooser, actor, receiver, count, candidates) = poison_prompt(&runner);
    assert_eq!(
        (chooser, actor, receiver, count, candidates),
        (P1, P0, P1, 1, 3)
    );
    let stash = runner
        .state()
        .pending_damage_post_loss
        .clone()
        .expect("reach-guard: the infect pause parked the owed lifelink");
    assert!(!stash.is_combat);
    assert_eq!(stash.stage, DamagePostLossStage::LifelinkGain);
    assert!(stash.has_lifelink);
    assert_eq!(stash.toxic_poison, 0);
    let index = candidate_from(&runner, shield);
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("pick the shield")
            .events,
    );
    // Reach-guard: the shield's own accept prompt, so the answer ends through
    // the Prevented arm and not the Execute arm.
    assert!(
        runner
            .state()
            .pending_replacement
            .as_ref()
            .is_some_and(|pending| pending.is_optional),
        "the optional shield asks to be accepted, got {:?}",
        runner.state().waiting_for
    );
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .expect("accept the shield")
            .events,
    );
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert_eq!(
        state.players[1].poison_counters, 0,
        "the poison result was prevented"
    );
    assert!(
        state.pending_damage_post_loss.is_none(),
        "the stash settled"
    );
    assert_eq!(
        state.players[0].life,
        life + 1,
        "CR 120.3f: lifelink for the damage dealt"
    );
    assert_eq!(gains_of(&events, P0), vec![1]);
    assert_eq!(records_from(state, pinger), 1);
    assert_eq!(damage_events(&events, pinger, false), 1);

    // No phantom gain on a later action.
    runner.act(GameAction::PassPriority).expect("pass priority");
    assert_eq!(runner.state().players[0].life, life + 1);
    assert!(runner.state().pending_damage_post_loss.is_none());
}

/// B4-11 control (passes at base too): Solemnity is a MANDATORY prevention,
/// so the CR 614.17c pre-check prevents the poison before any ordering: no
/// prompt, nothing parked, lifelink still gains 1.
#[test]
fn b4_11_control_mandatory_prevention_parks_nothing() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let pinger = {
        let mut builder = scenario.add_creature(P0, "Infect Pinger", 1, 1);
        builder.from_oracle_text(PRODIGAL_PYROMANCER);
        builder.with_keyword(Keyword::Infect);
        builder.with_keyword(Keyword::Lifelink);
        builder.id()
    };
    add_two_vorinclex(&mut scenario);
    scenario.add_real_card(P1, "Solemnity", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let life = runner.state().players[0].life;
    let outcome = runner.activate(pinger, 0).target_player(P1).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    let state = runner.state();
    assert!(state.pending_damage_post_loss.is_none());
    assert_eq!(state.players[1].poison_counters, 0);
    assert_eq!(state.players[0].life, life + 1);
    assert_eq!(records_from(state, pinger), 1);
}

/// B4-12 - CR 120.3b + CR 120.3g + CR 614.6: in combat, Ruric (power 5,
/// infect, toxic 2) under the pair and the optional shield. Picking and
/// accepting the shield prevents the infect result; toxic is owed in addition,
/// so a second poison event is proposed with its own ordering (3 candidates)
/// and accept prompts, and is prevented too: 4 prompts, 0 poison, one record
/// (derived from CR 120.3g/614.6, not copied from a base run; the base never
/// proposed the toxic event).
#[test]
fn b4_12_prevented_infect_answer_still_owes_toxic() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 5, &[Keyword::Infect, Keyword::Toxic(2)]);
    add_two_vorinclex(&mut scenario);
    let shield = add_optional_counter_shield(&mut scenario);
    let mut runner = scenario.build();
    let mut seen = Vec::new();
    let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        let optional = pending.is_optional;
        let (_, _, receiver, count, candidates) = poison_prompt(runner);
        assert_eq!(receiver, P1);
        seen.push((count, if optional { 0 } else { candidates }, optional));
        if optional {
            0
        } else {
            candidate_from(runner, shield)
        }
    });
    assert_eq!(
        seen,
        vec![(5, 3, false), (5, 0, true), (2, 3, false), (2, 0, true)],
        "the toxic event (count 2, 3 candidates) is proposed after the prevented infect"
    );
    assert_eq!(drive.prompts, 4);
    let state = runner.state();
    assert_eq!(state.players[1].poison_counters, 0);
    assert!(state.pending_damage_post_loss.is_none());
    assert_eq!(records_from(state, ruric), 1);
    assert_eq!(damage_events(&drive.events, ruric, true), 1);
}

/// B4-12 sibling - the prompts are not hard-coded to the shield: pick the
/// doubler first, then the halver, then DECLINE the shield at its accept prompt
/// (the test-built shield is `ReplacementMode::Optional`, so it can be
/// declined). Derived per CR 616.1 order: infect 5 -> 10 -> 5, toxic
/// 2 -> 4 -> 2: 7 poison.
#[test]
fn b4_12_sibling_declined_shield_applies_the_chosen_orders() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 5, &[Keyword::Infect, Keyword::Toxic(2)]);
    let (doubler, halver) = add_two_vorinclex(&mut scenario);
    add_optional_counter_shield(&mut scenario);
    let mut runner = scenario.build();
    let mut seen = Vec::new();
    let drive = drive_combat(&mut runner, &[ruric], &[], |runner, _| {
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        let sources: Vec<ObjectId> = pending.candidates.iter().map(|c| c.source).collect();
        let (_, _, _, count, candidate_count) = poison_prompt(runner);
        seen.push((count, candidate_count, pending.is_optional));
        if pending.is_optional {
            1
        } else if sources.contains(&doubler) {
            candidate_from(runner, doubler)
        } else {
            candidate_from(runner, halver)
        }
    });
    assert_eq!(
        seen,
        vec![
            (5, 3, false),
            (10, 2, false),
            (5, 2, true),
            (2, 3, false),
            (4, 2, false),
            (2, 2, true)
        ],
        "each poison event: ordering, ordering, then the declinable shield"
    );
    assert_eq!(drive.prompts, 6);
    assert_eq!(runner.state().players[1].poison_counters, 7);
    assert_eq!(records_from(runner.state(), ruric), 1);
    assert!(runner.state().pending_damage_post_loss.is_none());
}

// ---------------------------------------------------------------------------
// B5: simultaneous combat-damage results needing choices of different
// players are decided in APNAP order (CR 510.2 + CR 616.1 + CR 101.4).
// ---------------------------------------------------------------------------

/// A 3-player game at `active`'s precombat main.
fn three_player_scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// Rotate the turn to `active` (as `park_survivor_priority` does).
fn park_active_priority(runner: &mut GameRunner, active: PlayerId) {
    let state = runner.state_mut();
    state.turn_number = 4;
    state.active_player = active;
    state.phase = Phase::PreCombatMain;
    state.priority_player = active;
    state.waiting_for = WaitingFor::Priority { player: active };
}

/// The prompted player of each poison choice, asserting each prompt's shape:
/// a 2-candidate poison ordering whose chooser is the receiver (CR 616.1,
/// the affected player) and whose actor is `attacker_controller`.
fn drive_apnap_combat(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    attacker_controller: PlayerId,
    doubler: ObjectId,
) -> (Vec<PlayerId>, CombatDrive) {
    let mut order = Vec::new();
    let drive = drive_combat_at(runner, attacks, &[], |runner, _| {
        let (chooser, actor, receiver, _, candidates) = poison_prompt(runner);
        assert_eq!(candidates, 2, "reach-guard: both Vorinclex apply");
        assert_eq!(chooser, receiver, "CR 616.1: the affected player chooses");
        assert_eq!(actor, attacker_controller);
        // B5-2: never the attackers' controller.
        assert_ne!(chooser, attacker_controller);
        order.push(chooser);
        candidate_from(runner, doubler)
    });
    (order, drive)
}

/// B5-1 / B5-2 / B5-4 - P0 active in a 3-player game: Ruric (infect) is
/// declared first at P2, Plague Stinger second at P1, and a plain Bear third
/// at P2. With Vorinclex for P0 and P1 both defenders' poison events need a
/// choice; APNAP from P0 is P1 then P2, so P1 is asked first although P2's
/// attacker was declared first. The resume continues in that order and
/// completes: the Bear's damage lands once, both defenders get a
/// `CombatDamageDealtToPlayer`. Control: declaring P1's attacker first gives
/// the same order.
#[test]
fn b5_1_earlier_apnap_defender_chooses_first() {
    for p1_first in [false, true] {
        let mut scenario = three_player_scenario();
        let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
        let stinger = scenario
            .add_creature(P0, "Plague Stinger", 1, 1)
            .from_oracle_text_with_keywords(&["Flying", "Infect"], PLAGUE_STINGER_ORACLE_TEXT)
            .id();
        let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
        let (doubler, _) = add_two_vorinclex(&mut scenario);
        let mut runner = scenario.build();
        flush_layers(runner.state_mut());
        assert!(
            runner.state().objects[&stinger]
                .keywords
                .contains(&Keyword::Infect),
            "reach-guard: Plague Stinger has infect"
        );
        let p2 = PlayerId(2);
        let mut attacks = vec![
            (ruric, AttackTarget::Player(p2)),
            (stinger, AttackTarget::Player(P1)),
            (bear, AttackTarget::Player(p2)),
        ];
        if p1_first {
            attacks.swap(0, 1);
        }
        let (order, drive) = drive_apnap_combat(&mut runner, &attacks, P0, doubler);
        assert_eq!(order, vec![P1, p2], "p1_first={p1_first}: APNAP P1 then P2");
        let state = runner.state();
        assert_eq!(state.players[1].poison_counters, 1, "1 doubled then halved");
        assert_eq!(state.players[2].poison_counters, 3);
        assert_eq!(state.players[2].life, 18, "B5-4: the Bear's damage, once");
        assert_eq!(damage_events(&drive.events, bear, true), 1);
        for player in [P1, p2] {
            assert!(
                drive.events.iter().any(|event| matches!(
                    event,
                    GameEvent::CombatDamageDealtToPlayer { player_id, .. } if *player_id == player
                )),
                "B5-4: {player:?} has its combat-damage aggregate"
            );
        }
    }
}

/// B5-3 - APNAP follows the active player, not seat index: P1 is active, its
/// infect attackers are declared at P0 first and P2 second; Vorinclex doubles
/// for P1 and halves for P0 (an opponent's counters on P0 and on P2). APNAP
/// from P1 is P2 then P0, so P2 is asked first (a seat-index sort would ask
/// P0 first).
#[test]
fn b5_3_apnap_follows_the_active_player() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = three_player_scenario();
    let first = add_ruric_with(&mut scenario, P1, 3, &[Keyword::Infect]);
    let second = {
        let mut builder = scenario.add_creature(P1, "Infector", 2, 2);
        builder.with_keyword(Keyword::Infect);
        builder.id()
    };
    let doubler = scenario.add_real_card(P1, VORINCLEX, Zone::Battlefield, db);
    scenario.add_real_card(P0, VORINCLEX, Zone::Battlefield, db);
    let mut runner = scenario.build();
    park_active_priority(&mut runner, P1);
    let p2 = PlayerId(2);
    let attacks = [
        (first, AttackTarget::Player(P0)),
        (second, AttackTarget::Player(p2)),
    ];
    let (order, _) = drive_apnap_combat(&mut runner, &attacks, P1, doubler);
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach-guard: P1 is active"
    );
    assert_eq!(order, vec![p2, P0], "APNAP from P1: P2 then P0");
    assert!(runner.state().players[0].poison_counters > 0);
    assert!(runner.state().players[2].poison_counters > 0);
}

// ---------------------------------------------------------------------------
// B6: a saved copy/token of Ruric carrying the legacy `Unrecognized`
// condition is migrated at decode, without reapplying the printed face
// (CR 707.2 + CR 707.9b: a token copy keeps its copiable values, e.g. "isn't
// legendary").
// ---------------------------------------------------------------------------

/// The printed-line description of Ruric's hexproof static, as the parser
/// writes it (the migration keys on it).
const RURIC_HEXPROOF_DESCRIPTION: &str =
    "~ has hexproof as long as they haven't dealt combat damage yet.";

/// Ruric (card-backed, current parse) equipped with the real Helm of the Host;
/// the production beginning-of-combat trigger creates the nonlegendary haste
/// token copy, which attacks P1 alone when `attack`. Returns the pre-save
/// state (Priority, layers flushed), the card-backed Ruric, the token and the
/// opponent's bolt.
fn helm_token_fixture(
    db: &CardDatabase,
    attack: bool,
) -> (GameState, ObjectId, ObjectId, ObjectId) {
    let shared = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let ruric = scenario.add_real_card(P0, RURIC_NAME, Zone::Battlefield, db);
    let helm = scenario.add_real_card(P0, "Helm of the Host", Zone::Battlefield, shared);
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), helm, ruric);
    flush_layers(runner.state_mut());
    runner.advance_to_combat();
    let token = {
        let state = runner.state();
        let tokens: Vec<ObjectId> = state
            .battlefield
            .iter()
            .copied()
            .filter(|id| state.objects[id].is_token)
            .collect();
        assert_eq!(
            tokens.len(),
            1,
            "reach-guard: the Helm trigger made one token"
        );
        let token = tokens[0];
        let obj = &state.objects[&token];
        assert_eq!(obj.name, RURIC_NAME);
        assert!(
            !obj.card_types.supertypes.contains(&Supertype::Legendary),
            "reach-guard: the token copy is not legendary"
        );
        assert_eq!(obj.printed_ref, state.objects[&ruric].printed_ref);
        assert!(obj.keywords.contains(&Keyword::Haste));
        assert_eq!(
            hexproof_conditions(obj.static_definitions.0.iter()),
            vec![Some(current_ruric_condition())]
        );
        assert!(obj
            .static_definitions
            .0
            .iter()
            .any(|d| d.description.as_deref() == Some(RURIC_HEXPROOF_DESCRIPTION)));
        token
    };
    let attacks: Vec<_> = if attack {
        vec![(token, AttackTarget::Player(P1))]
    } else {
        Vec::new()
    };
    runner
        .declare_attackers(&attacks)
        .expect("attack declaration must succeed");
    for _ in 0..40 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            other => panic!("unexpected window during combat: {other:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
    assert_eq!(
        runner.state().players[1].life,
        if attack { 13 } else { 20 },
        "reach-guard: the token dealt 7 combat damage exactly when it attacked"
    );
    flush_layers(runner.state_mut());
    let pre = runner.state().clone();
    assert_eq!(kinds(&pre, token), (attack, false));
    assert_eq!(has_hexproof(&pre.objects[&token]), !attack);
    (pre, ruric, token, opp_bolt)
}

/// Sets (or removes, for `None`) `key` on every serialized object map of `id`.
fn set_object_key(value: &mut Value, id: ObjectId, key: &str, new: Option<&Value>) -> usize {
    match value {
        Value::Object(map) => {
            let mut changed = 0;
            if map.get("id") == Some(&json!(id)) && map.contains_key("static_definitions") {
                match new {
                    Some(new) => {
                        map.insert(key.to_string(), new.clone());
                    }
                    None => {
                        map.remove(key);
                    }
                }
                changed += 1;
            }
            for child in map.values_mut() {
                changed += set_object_key(child, id, key, new);
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .map(|item| set_object_key(item, id, key, new))
            .sum(),
        _ => 0,
    }
}

/// Asserts the restored token stayed a nonlegendary copy and reads the
/// migrated (current) condition.
fn assert_token_migrated(restored: &GameState, token: ObjectId) {
    let obj = &restored.objects[&token];
    assert!(obj.is_token);
    assert!(
        !obj.card_types.supertypes.contains(&Supertype::Legendary),
        "the printed (legendary) face was not reapplied over the token copy"
    );
    assert_eq!(
        hexproof_conditions(obj.static_definitions.0.iter()),
        vec![Some(current_ruric_condition())],
        "the legacy Unrecognized condition was migrated"
    );
    assert_eq!(
        hexproof_conditions(obj.base_static_definitions.iter()),
        vec![Some(current_ruric_condition())]
    );
}

/// B6-1 / B6-5 - CR 611.3a + CR 707.2: a Helm of the Host token copy of Ruric
/// that dealt combat damage, saved in the predecessor shape (no latch, legacy
/// `Unrecognized` static), restores without hexproof: the decode migration
/// rewrites the condition (the token is never re-derived from its printed
/// face), the recovery rebuilds the latch, and the token stays nonlegendary.
/// B6-5: the migrated condition equals what the current parser emits for the
/// card-backed Ruric. Control: a token that dealt no damage keeps hexproof.
#[test]
fn b6_1_helm_token_legacy_static_migrates_without_face_reapply() {
    let db = ruric_face_db();
    let (pre, ruric, token, opp_bolt) = helm_token_fixture(&db, true);
    let (json, stripped) = old_static_save(&pre, token);
    assert_eq!(stripped, 1, "only the token's latch is stripped");
    let restored = restore(json, &db);
    assert_restore_ran(&pre, &restored, token);
    assert_token_migrated(&restored, token);
    assert_eq!(
        restored.objects[&token].printed_ref,
        pre.objects[&token].printed_ref
    );
    // B6-5 parity: the parser's condition for the same printed line.
    assert_eq!(
        hexproof_conditions(restored.objects[&token].static_definitions.0.iter()),
        hexproof_conditions(restored.objects[&ruric].static_definitions.0.iter())
    );
    assert_eq!(kinds(&restored, token), (true, false));
    assert!(
        !has_hexproof(&restored.objects[&token]),
        "the migrated condition read against the recovered latch ends hexproof"
    );
    assert!(opponent_can_target(restored, token, opp_bolt));

    // Control: no damage history, still migrated, hexproof stays.
    let (pre, _, token, opp_bolt) = helm_token_fixture(&db, false);
    let (json, stripped) = old_static_save(&pre, token);
    assert_eq!(stripped, 0);
    let restored = restore(json, &db);
    assert_token_migrated(&restored, token);
    assert!(restored.objects[&token].dealt_damage_kinds.is_empty());
    assert!(has_hexproof(&restored.objects[&token]));
    assert!(!opponent_can_target(restored, token, opp_bolt));
}

/// B6-2 - the migration never consults the card database: the same token with
/// its `printed_ref` removed, or pointing at an unrelated face, migrates too.
#[test]
fn b6_2_migration_ignores_the_printed_ref() {
    let db = ruric_face_db();
    let (pre, _, token, opp_bolt) = helm_token_fixture(&db, true);
    let unrelated = serde_json::to_value(PrintedCardRef {
        oracle_id: "unrelated-oracle".to_string(),
        face_name: "Lightning Bolt".to_string(),
    })
    .unwrap();
    for printed_ref in [None, Some(&unrelated)] {
        let (mut json, _) = old_static_save(&pre, token);
        assert!(set_object_key(&mut json, token, "printed_ref", printed_ref) > 0);
        let restored = restore(json, &db);
        assert_token_migrated(&restored, token);
        assert!(!has_hexproof(&restored.objects[&token]));
        assert!(opponent_can_target(restored, token, opp_bolt));
    }
}

// ---------------------------------------------------------------------------
// B7-B10: APNAP order of simultaneous combat results, the nested wait on a
// damage resume, the incarnation-guarded damage history, and observers across
// the damage-resume pauses.
// ---------------------------------------------------------------------------

/// Verbatim Oracle text of Healer's Hawk.
const HAWK_ORACLE_TEXT: &str =
    "Flying\nLifelink (Damage dealt by this creature also causes you to gain that much life.)";
/// Verbatim Oracle text of Loxodon Warhammer.
const WARHAMMER_ORACLE_TEXT: &str =
    "Equipped creature gets +3/+0 and has trample and lifelink.\nEquip {3}";
/// Verbatim Oracle text of Torbran, Thane of Red Fell.
const TORBRAN_ORACLE_TEXT: &str = "If a red source you control would deal damage to an opponent or a permanent an opponent controls, it deals that much damage plus 2 instead.";
/// Verbatim Oracle text of Karakyk Guardian.
const KARAKYK_ORACLE_TEXT: &str = "Flying, vigilance, trample\nThis creature has hexproof as long as it hasn't dealt damage yet. (It can't be the target of spells or abilities your opponents control.)";
/// The level-1 clause of Cleric Class (the full Class text installs every
/// level's abilities, so only the one replacement clause is built).
const CLERIC_CLASS_LEVEL_ONE: &str =
    "If you would gain life, you gain that much life plus 1 instead.";

fn add_hawk(scenario: &mut GameScenario, controller: PlayerId) -> ObjectId {
    scenario
        .add_creature(controller, "Healer's Hawk", 1, 1)
        .from_oracle_text_with_keywords(&["Flying", "Lifelink"], HAWK_ORACLE_TEXT)
        .id()
}

fn add_lifelink_blocker(scenario: &mut GameScenario, controller: PlayerId, name: &str) -> ObjectId {
    let mut builder = scenario.add_creature(controller, name, 2, 5);
    builder.with_keyword(Keyword::Lifelink);
    builder.id()
}

/// Leyline of Hope and Boon Reflection for `player` (real cards): the
/// non-commuting "+1" / "twice" pair. Returns `(leyline, boon)`.
fn add_leyline_and_boon(scenario: &mut GameScenario, player: PlayerId) -> (ObjectId, ObjectId) {
    let db = shared_card_db().expect("integration card fixture must be available");
    let leyline = scenario.add_real_card(player, "Leyline of Hope", Zone::Battlefield, db);
    let boon = scenario.add_real_card(player, "Boon Reflection", Zone::Battlefield, db);
    (leyline, boon)
}

/// The open choice as `(chooser, kind)`; `kind` names the pending event.
fn choice_kind(runner: &GameRunner) -> (PlayerId, &'static str) {
    let state = runner.state();
    let WaitingFor::ReplacementChoice { player, .. } = state.waiting_for else {
        panic!("expected a ReplacementChoice, got {:?}", state.waiting_for);
    };
    let kind = match &state
        .pending_replacement
        .as_ref()
        .expect("the choice is pending")
        .proposed
    {
        ProposedEvent::AddCounter { .. } => "poison",
        ProposedEvent::LifeGain { .. } => "gain",
        ProposedEvent::LifeLoss { .. } => "loss",
        ProposedEvent::Damage { .. } => "damage",
        _ => "other",
    };
    (player, kind)
}

/// The combat-relevant event sequence: combat `DamageDealt`, life changes and
/// the per-player aggregate.
fn combat_event_seq(events: &[GameEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                is_combat: true, ..
            } => Some("DamageDealt".to_string()),
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *amount > 0 => Some(format!("Gain(P{})", player_id.0)),
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *amount < 0 => Some(format!("Loss(P{})", player_id.0)),
            GameEvent::CombatDamageDealtToPlayer {
                player_id,
                total_damage,
                ..
            } => Some(format!("Agg(P{},{})", player_id.0, total_damage)),
            _ => None,
        })
        .collect()
}

/// Multi-defender combat drive: each defender declares only its own blockers.
fn drive_combat_multi_defender(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    blocks: &[(ObjectId, ObjectId)],
    mut on_prompt: impl FnMut(&mut GameRunner, usize) -> usize,
) -> CombatDrive {
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(attacks)
        .expect("attack declaration must succeed")
        .events;
    let mut prompts = 0;
    for _ in 0..120 {
        if runner.state().phase == Phase::PostCombatMain
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        let result = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::DeclareBlockers { player, .. } => {
                let own: Vec<_> = blocks
                    .iter()
                    .copied()
                    .filter(|(blocker, _)| runner.state().objects[blocker].controller == player)
                    .collect();
                runner.declare_blockers(&own)
            }
            WaitingFor::ReplacementChoice { .. } => {
                prompts += 1;
                let index = on_prompt(runner, prompts);
                runner.act(GameAction::ChooseReplacement { index })
            }
            other => panic!("unexpected window during combat: {other:?}"),
        }
        .expect("combat action must be accepted");
        events.extend(result.events);
    }
    assert_eq!(
        runner.state().phase,
        Phase::PostCombatMain,
        "combat must complete, stuck with {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().pending_combat_lifelink.is_none());
    CombatDrive { events, prompts }
}

/// What one B7-1 / B7-2 run observed.
struct B7Run {
    prompts: Vec<(PlayerId, &'static str, usize)>,
    first_prompt_p1_life: i32,
    first_prompt_p1_poison: u32,
    first_prompt_remnant_markers: Option<Vec<Option<PlayerId>>>,
    first_prompt_batch_seq: Vec<String>,
    p0_delta: i32,
    p1_delta: i32,
    poison: u32,
    gains: Vec<i32>,
    seq: Vec<String>,
}

/// B7-1 board: P0 active; Ruric (power 3) with Phyresis (infect) and a
/// Healer's Hawk attack P1 under the Vorinclex pair; Boon Reflection (and
/// optionally Leyline of Hope) on P0. Answers are chosen by source: Boon
/// first for the gain, the doubler first for the poison. `round_trip` serde
/// round-trips the parked combat record at the first prompt (B7-9).
fn b7_board(with_leyline: bool, round_trip: bool) -> B7Run {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 3);
    let phyresis = add_phyresis(&mut scenario);
    let hawk = add_hawk(&mut scenario, P0);
    if with_leyline {
        scenario.add_real_card(P0, "Leyline of Hope", Zone::Battlefield, db);
    }
    let boon = scenario.add_real_card(P0, "Boon Reflection", Zone::Battlefield, db);
    let (doubler, _halver) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();
    attach_phyresis(&mut runner, phyresis, ruric);
    let (life0, life1) = (
        runner.state().players[0].life,
        runner.state().players[1].life,
    );
    let mut prompts = Vec::new();
    let mut first = None;
    let drive = drive_combat(&mut runner, &[ruric, hawk], &[], |runner, n| {
        let (chooser, kind) = choice_kind(runner);
        let WaitingFor::ReplacementChoice {
            candidate_count, ..
        } = runner.state().waiting_for
        else {
            unreachable!()
        };
        prompts.push((chooser, kind, candidate_count));
        if n == 1 {
            if round_trip {
                let parked = runner
                    .state()
                    .pending_combat_lifelink
                    .clone()
                    .expect("reach-guard: the combat batch is parked");
                assert!(parked.phase_c_remnant.is_some(), "reach-guard: a remnant");
                let json = serde_json::to_string(&parked).expect("serialize");
                let decoded = serde_json::from_str(&json).expect("deserialize");
                assert_eq!(*parked, decoded, "the parked record round-trips");
                runner.state_mut().pending_combat_lifelink = Some(Box::new(decoded));
            }
            let state = runner.state();
            let record = state.pending_combat_lifelink.as_ref();
            first = Some((
                state.players[1].life,
                state.players[1].poison_counters,
                record
                    .and_then(|record| record.phase_c_remnant.as_ref())
                    .map(|remnant| {
                        remnant
                            .remaining
                            .iter()
                            .map(|leg| leg.lifelink_controller)
                            .collect()
                    }),
                record
                    .map(|record| combat_event_seq(&record.batch_events))
                    .unwrap_or_default(),
            ));
        }
        match kind {
            "gain" => candidate_from(runner, boon),
            _ => candidate_from(runner, doubler),
        }
    });
    let (first_prompt_p1_life, first_prompt_p1_poison, markers, batch_seq) =
        first.expect("reach-guard: at least one prompt");
    let state = runner.state();
    B7Run {
        prompts,
        first_prompt_p1_life,
        first_prompt_p1_poison,
        first_prompt_remnant_markers: markers,
        first_prompt_batch_seq: batch_seq,
        p0_delta: state.players[0].life - life0,
        p1_delta: state.players[1].life - life1,
        poison: state.players[1].poison_counters,
        gains: gains_of(&drive.events, P0),
        seq: combat_event_seq(&drive.events),
    }
}

/// B7-1 - CR 510.2 + CR 616.1 + CR 101.4: the poison result (P1's choice) and
/// the lifelink gain (P0's choice) are simultaneous results of one combat
/// batch; P0 is active, so P0 chooses first. Ruric's 3 infect damage: poison
/// 3, doubler first 3 -> 6 -> 3. The Hawk's 1 damage: P1 loses 1 and P0 gains
/// 1, Boon first 1 -> 2 -> 3 (CR 120.3a/f, CR 702.15b). At P0's prompt the
/// whole batch is still parked (both legs, the Hawk's gain marker cleared, no
/// event yet): P1 is still at 20 only because Ruric's own leg can prompt. The
/// staged gain settles with the batch (CR 101.4), so its `LifeChanged` follows
/// the damage it comes from.
#[test]
fn b7_1_active_players_gain_choice_precedes_the_defenders_poison_choice() {
    let run = b7_board(true, false);
    assert_eq!(run.prompts.len(), 2, "reach-guard: both choices opened");
    assert_eq!(
        run.prompts,
        vec![(P0, "gain", 2), (P1, "poison", 2)],
        "APNAP: the active player's gain choice first"
    );
    assert_eq!(run.first_prompt_p1_life, 20);
    assert_eq!(run.first_prompt_p1_poison, 0);
    assert_eq!(
        run.first_prompt_remnant_markers,
        Some(vec![None, None]),
        "both legs parked; the Hawk's settled gain marker is cleared"
    );
    assert!(run.first_prompt_batch_seq.is_empty());
    assert_eq!((run.p0_delta, run.p1_delta, run.poison), (3, -1, 3));
    assert_eq!(run.gains, vec![3], "the gain occurs once");
    assert_eq!(
        run.seq,
        vec![
            "DamageDealt",
            "Loss(P1)",
            "DamageDealt",
            "Gain(P0)",
            "Agg(P1,4)"
        ]
    );
}

/// B7-2 - the same board without Leyline of Hope: a lone mandatory doubler
/// opens no choice, so nothing is staged ahead of a leg and the batch keeps the
/// established order (CR 510.2 specifies no order inside a simultaneous
/// batch; preserved deliberately). Gain 1 -> 2; poison 3.
#[test]
fn b7_2_a_gain_that_cannot_prompt_keeps_its_position() {
    let run = b7_board(false, false);
    assert_eq!(
        run.prompts,
        vec![(P1, "poison", 2)],
        "reach-guard: the poison choice"
    );
    assert_eq!(
        run.first_prompt_remnant_markers,
        Some(vec![Some(P0)]),
        "the Hawk leg is parked with its gain still owed"
    );
    assert_eq!(run.first_prompt_batch_seq, vec!["DamageDealt"]);
    assert_eq!((run.p0_delta, run.p1_delta, run.poison), (2, -1, 3));
    assert_eq!(run.gains, vec![2]);
    assert_eq!(
        run.seq,
        vec![
            "DamageDealt",
            "Loss(P1)",
            "DamageDealt",
            "Gain(P0)",
            "Agg(P1,4)"
        ]
    );
    let gain_at = run.seq.iter().position(|e| e == "Gain(P0)").unwrap();
    let hawk_damage_at = run.seq.iter().rposition(|e| e == "DamageDealt").unwrap();
    assert!(
        gain_at > hawk_damage_at,
        "the gain follows the Hawk's damage"
    );
}

/// B7-9 - the B7-1 batch parked at P0's gain prompt round-trips through serde
/// and resumes from the decoded record to the same final state.
#[test]
fn b7_9_parked_early_gain_round_trips() {
    let live = b7_board(true, false);
    let restored = b7_board(true, true);
    assert_eq!(restored.prompts, live.prompts);
    assert_eq!(
        (restored.p0_delta, restored.p1_delta, restored.poison),
        (live.p0_delta, live.p1_delta, live.poison)
    );
    assert_eq!(restored.gains, live.gains);
    assert_eq!(restored.seq, live.seq);
}

/// B7-3 - CR 101.4c: one player's own simultaneous choices (P1 is both
/// poisoned and gaining) follow the engine's fixed gains-first order: the gain
/// is staged before P1's own leg writes the board, so both read the pre-batch
/// board and the order cannot change either result. P1's 2/5 lifelink blocker
/// deals 2 to the Bear: Boon first 2 -> 4 -> 5; Ruric's infect 3: doubler
/// first 3. P1 ends at 25 with 3 poison.
#[test]
fn b7_3_equal_owner_stages_its_gain_first() {
    let mut scenario = base_scenario();
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let blocker = add_lifelink_blocker(&mut scenario, P1, "Blocker");
    let (_leyline, boon) = add_leyline_and_boon(&mut scenario, P1);
    let (doubler, _) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();
    let mut prompts = Vec::new();
    drive_combat(
        &mut runner,
        &[ruric, bear],
        &[(blocker, bear)],
        |runner, _| {
            let (chooser, kind) = choice_kind(runner);
            prompts.push((chooser, kind));
            match kind {
                "gain" => candidate_from(runner, boon),
                _ => candidate_from(runner, doubler),
            }
        },
    );
    assert_eq!(prompts, vec![(P1, "gain"), (P1, "poison")]);
    assert_eq!(runner.state().players[1].life, 25);
    assert_eq!(runner.state().players[1].poison_counters, 3);
}

/// B7-4 - CR 616.1 + CR 101.4: two lifelink gains of different players with
/// their own choices (no leg prompts: the tail order). P0 active: APNAP is P1
/// then P2, in both declaration orders and although P2's blocker was created
/// first. Each blocker deals 2: Boon first 5; P1 and P2 end at 25.
#[test]
fn b7_4_tail_gains_follow_apnap() {
    for p2_attack_first in [true, false] {
        let mut scenario = three_player_scenario();
        let p2 = PlayerId(2);
        let a1 = scenario.add_creature(P0, "A1", 2, 5).id();
        let a2 = scenario.add_creature(P0, "A2", 2, 5).id();
        let l2 = add_lifelink_blocker(&mut scenario, p2, "L2");
        let l1 = add_lifelink_blocker(&mut scenario, P1, "L1");
        let (_, boon1) = add_leyline_and_boon(&mut scenario, P1);
        let (_, boon2) = add_leyline_and_boon(&mut scenario, p2);
        let mut runner = scenario.build();
        let mut attacks = vec![
            (a1, AttackTarget::Player(P1)),
            (a2, AttackTarget::Player(p2)),
        ];
        if p2_attack_first {
            attacks.reverse();
        }
        let mut order = Vec::new();
        let drive = drive_combat_multi_defender(
            &mut runner,
            &attacks,
            &[(l1, a1), (l2, a2)],
            |runner, _| {
                let (chooser, kind) = choice_kind(runner);
                assert_eq!(kind, "gain");
                order.push(chooser);
                candidate_from(runner, if chooser == P1 { boon1 } else { boon2 })
            },
        );
        assert_eq!(drive.prompts, 2, "reach-guard: both gains prompted");
        assert_eq!(order, vec![P1, p2], "p2_attack_first={p2_attack_first}");
        assert_eq!(runner.state().players[1].life, 25);
        assert_eq!(runner.state().players[2].life, 25);
    }
}

/// B7-5 - APNAP follows the active player: P1 active, its attackers at P0 and
/// P2 are blocked by lifelinkers of P0 (created first) and P2. APNAP from P1
/// is P2 then P0.
#[test]
fn b7_5_tail_gains_follow_the_active_player() {
    let mut scenario = three_player_scenario();
    let p2 = PlayerId(2);
    let a1 = scenario.add_creature(P1, "A1", 2, 5).id();
    let a2 = scenario.add_creature(P1, "A2", 2, 5).id();
    let l0 = add_lifelink_blocker(&mut scenario, P0, "L0");
    let l2 = add_lifelink_blocker(&mut scenario, p2, "L2");
    let (_, boon0) = add_leyline_and_boon(&mut scenario, P0);
    let (_, boon2) = add_leyline_and_boon(&mut scenario, p2);
    let mut runner = scenario.build();
    park_active_priority(&mut runner, P1);
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach-guard: P1 is active"
    );
    let mut order = Vec::new();
    drive_combat_multi_defender(
        &mut runner,
        &[
            (a1, AttackTarget::Player(P0)),
            (a2, AttackTarget::Player(p2)),
        ],
        &[(l0, a1), (l2, a2)],
        |runner, _| {
            let (chooser, kind) = choice_kind(runner);
            assert_eq!(kind, "gain");
            order.push(chooser);
            candidate_from(runner, if chooser == P0 { boon0 } else { boon2 })
        },
    );
    assert_eq!(order, vec![p2, P0], "APNAP from P1: P2 then P0");
    assert_eq!(runner.state().players[0].life, 25);
    assert_eq!(runner.state().players[2].life, 25);
}

/// B7-6 - cross-rank: P0 active; Ruric (infect 3) attacks P2 under the pair
/// (P2 chooses its poison), a Bear attacks P1 and is blocked by P1's 2/5
/// lifelinker (P1 chooses its gain). P1 ranks before P2, so P1's gain choice
/// opens first: Boon first 2 -> 4 -> 5 (Leyline first would be 6); P2 gets 3
/// poison (doubler first).
#[test]
fn b7_6_earlier_players_gain_precedes_a_later_players_poison() {
    let mut scenario = three_player_scenario();
    let p2 = PlayerId(2);
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let blocker = add_lifelink_blocker(&mut scenario, P1, "L1");
    let (_, boon) = add_leyline_and_boon(&mut scenario, P1);
    let (doubler, _) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();
    let mut order = Vec::new();
    let drive = drive_combat_multi_defender(
        &mut runner,
        &[
            (ruric, AttackTarget::Player(p2)),
            (bear, AttackTarget::Player(P1)),
        ],
        &[(blocker, bear)],
        |runner, _| {
            let (chooser, kind) = choice_kind(runner);
            order.push((chooser, kind));
            if kind == "poison" {
                let (chooser, actor, receiver, count, candidates) = poison_prompt(runner);
                assert_eq!(
                    (chooser, actor, receiver, count, candidates),
                    (p2, P0, p2, 3, 2),
                    "reach-guard: P2 chooses its own poison"
                );
                candidate_from(runner, doubler)
            } else {
                candidate_from(runner, boon)
            }
        },
    );
    assert_eq!(order, vec![(P1, "gain"), (p2, "poison")]);
    assert_eq!(gains_of(&drive.events, P1), vec![5]);
    assert_eq!(runner.state().players[2].poison_counters, 3);
}

/// B7-13 - CR 101.4 + CR 616.1: P0 active; a Bear and a Healer's Hawk hit P1
/// (no choice), Ruric (infect) hits P2 under the pair, P0 holds Leyline +
/// Boon. P1's legs apply first (P1 loses 3), then P0's gain is staged ahead of
/// P2's leg and pauses: the gain is not applied at the prompt, and the batch
/// still completes after the answers.
#[test]
fn b7_13_early_gain_pause_completes_the_batch() {
    let mut scenario = three_player_scenario();
    let p2 = PlayerId(2);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let hawk = add_hawk(&mut scenario, P0);
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    let (_, boon) = add_leyline_and_boon(&mut scenario, P0);
    let (doubler, _) = add_two_vorinclex(&mut scenario);
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (bear, AttackTarget::Player(P1)),
            (hawk, AttackTarget::Player(P1)),
            (ruric, AttackTarget::Player(p2)),
        ])
        .expect("attack");
    for _ in 0..30 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            _ => break,
        }
    }
    assert_eq!(choice_kind(&runner), (P0, "gain"), "reach-guard: P0's gain");
    assert_eq!(runner.state().players[1].life, 17, "P1's legs applied");
    assert_eq!(
        runner.state().players[0].life,
        20,
        "the gain is not applied yet"
    );
    // The batch still completes: gain 1 -> 2 -> 3, P2 poison 3.
    for _ in 0..8 {
        if !matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        let index = match choice_kind(&runner).1 {
            "gain" => candidate_from(&runner, boon),
            _ => candidate_from(&runner, doubler),
        };
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer");
    }
    assert_eq!(runner.state().players[0].life, 23);
    assert_eq!(runner.state().players[2].poison_counters, 3);
}

/// One drive of the non-combat damage-resume waits: answers each
/// `ReplacementChoice` with `choose`, accepts each optional effect, passes
/// priority while the stack is non-empty. Returns the prompts seen (chooser,
/// kind, whether a damage stash was parked) and the optional-effect count.
fn drive_waits(
    runner: &mut GameRunner,
    events: &mut Vec<GameEvent>,
    mut choose: impl FnMut(&GameRunner) -> usize,
) -> (Vec<(PlayerId, &'static str, bool)>, usize) {
    let mut prompts = Vec::new();
    let mut optional = 0;
    for _ in 0..32 {
        let result = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { .. } => {
                let (chooser, kind) = choice_kind(runner);
                prompts.push((
                    chooser,
                    kind,
                    runner.state().pending_damage_post_loss.is_some(),
                ));
                let index = choose(runner);
                runner.act(GameAction::ChooseReplacement { index })
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                optional += 1;
                runner.act(GameAction::DecideOptionalEffect { accept: true })
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner.act(GameAction::PassPriority)
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected wait {other:?}"),
        }
        .expect("act");
        events.extend(result.events);
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    (prompts, optional)
}

/// The B8 board: a red Prodigal Pyromancer with Loxodon Warhammer (lifelink),
/// optionally Phyresis (infect), Furnace of Rath and Torbran, and optionally
/// the Vorinclex pair, Leyline + Boon on P0 and Curiosity on the Pyromancer.
/// P1 controls a vanilla 0/8 `wall`, a creature target that survives a 6.
struct B8Board {
    runner: GameRunner,
    pyro: ObjectId,
    torbran: ObjectId,
    doubler: Option<ObjectId>,
    boon: Option<ObjectId>,
    wall: ObjectId,
}

fn b8_board(infect: bool, pair: bool, gain_pair: bool, curiosity: bool) -> B8Board {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let pyro = {
        let mut builder = scenario.add_creature(P0, "Prodigal Pyromancer", 1, 1);
        builder.from_oracle_text(PRODIGAL_PYROMANCER);
        builder.with_color(vec![ManaColor::Red]);
        builder.id()
    };
    let phyresis = infect.then(|| add_phyresis(&mut scenario));
    let hammer = scenario
        .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER_ORACLE_TEXT)
        .with_subtypes(vec!["Equipment"])
        .id();
    let curiosity =
        curiosity.then(|| scenario.add_real_card(P0, "Curiosity", Zone::Battlefield, db));
    scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
    let torbran = scenario
        .add_creature(P0, "Torbran, Thane of Red Fell", 2, 4)
        .from_oracle_text(TORBRAN_ORACLE_TEXT)
        .id();
    let boon = gain_pair.then(|| add_leyline_and_boon(&mut scenario, P0).1);
    let doubler = pair.then(|| add_two_vorinclex(&mut scenario).0);
    let wall = scenario.add_vanilla(P1, 0, 8);
    let mut runner = scenario.build();
    if let Some(phyresis) = phyresis {
        attach_phyresis(&mut runner, phyresis, pyro);
    }
    attach_to(runner.state_mut(), hammer, pyro);
    if let Some(curiosity) = curiosity {
        attach_to(runner.state_mut(), curiosity, pyro);
    }
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&pyro]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: the Warhammer grants lifelink"
    );
    B8Board {
        runner,
        pyro,
        torbran,
        doubler,
        boon,
        wall,
    }
}

/// B8-1 - CR 616.1 + CR 616.1f: the Pyromancer (infect + lifelink) pings P1
/// under Furnace of Rath + Torbran and the Vorinclex pair. Prompt 1 orders the
/// damage modifiers; Torbran first: (1 + 2) * 2 = 6. The resumed hit's poison
/// result raises a SECOND prompt (measured on N2p-a), which must stay the wait
/// with its stash parked: P1's 2-candidate poison choice for 6, the owed
/// lifelink parked, nothing gained yet, one `DamageDealt`. Its answer gives 6
/// poison either way (6 -> 12 -> 6, 6 -> 3 -> 6), then P0 gains 6 exactly once.
#[test]
fn b8_1_resumed_damage_keeps_the_nested_poison_choice() {
    let mut board = b8_board(true, true, false, false);
    let (runner, pyro) = (&mut board.runner, board.pyro);
    let life0 = runner.state().players[0].life;
    let mut events = runner
        .activate(pyro, 0)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert_eq!(choice_kind(runner), (P1, "damage"), "reach-guard: prompt 1");
    let mut sources: Vec<ObjectId> = runner
        .state()
        .pending_replacement
        .as_ref()
        .unwrap()
        .candidates
        .iter()
        .map(|c| c.source)
        .collect();
    sources.sort_by_key(|id| id.0);
    assert_eq!(sources.len(), 2, "Furnace and Torbran compete");
    assert!(sources.contains(&board.torbran));
    let damage_batch = *runner
        .state()
        .pending_replacement
        .as_ref()
        .unwrap()
        .damage_batch_id
        .get();
    assert!(damage_batch.is_some(), "the damage choice parks its batch");
    let index = candidate_from(runner, board.torbran);
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the damage ordering")
            .events,
    );
    // The nested wait is kept.
    let (chooser, actor, receiver, count, candidates) = poison_prompt(runner);
    assert_eq!(
        (chooser, actor, receiver, count, candidates),
        (P1, P0, P1, 6, 2)
    );
    let stash = runner
        .state()
        .pending_damage_post_loss
        .clone()
        .expect("the owed lifelink is parked");
    assert_eq!(stash.stage, DamagePostLossStage::LifelinkGain);
    assert_eq!(stash.actual_amount, 6);
    assert_eq!(*stash.damage_batch_id.get(), damage_batch);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, damage_batch_id, .. }
            if *source_id == pyro && *damage_batch_id.get() == damage_batch
    )));
    assert_eq!(runner.state().players[1].poison_counters, 0);
    assert_eq!(runner.state().players[0].life, life0);
    assert_eq!(damage_events(&events, pyro, false), 1);
    let index = candidate_from(runner, board.doubler.unwrap());
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the poison ordering")
            .events,
    );
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[1].poison_counters, 6);
    assert_eq!(state.players[0].life, life0 + 6);
    assert_eq!(gains_of(&events, P0), vec![6], "gained exactly once");
    assert!(state.pending_damage_post_loss.is_none());
    assert!(state.pending_replacement.is_none());
    assert_eq!(records_from(state, pyro), 1);
}

/// B8-2 - control: without the Vorinclex pair the resumed hit applies at
/// once (no nested prompt): one prompt, 6 poison, P0 gains 6.
#[test]
fn b8_2_resumed_damage_without_a_nested_choice_settles() {
    let mut board = b8_board(true, false, false, false);
    let (runner, pyro) = (&mut board.runner, board.pyro);
    let life0 = runner.state().players[0].life;
    let mut events = runner
        .activate(pyro, 0)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert_eq!(choice_kind(runner), (P1, "damage"), "reach-guard: prompt 1");
    let index = candidate_from(runner, board.torbran);
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer")
            .events,
    );
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[1].poison_counters, 6);
    assert_eq!(state.players[0].life, life0 + 6);
    assert_eq!(gains_of(&events, P0), vec![6]);
    assert!(state.pending_replacement.is_none());
}

/// B8-3 - the non-infect sibling: the resumed hit deals 6 (P1 to 14) and its
/// lifelink gain opens P0's own choice (Leyline + Boon), which must stay the
/// wait. Boon first: 6 -> 12 -> 13, gained once.
#[test]
fn b8_3_resumed_damage_keeps_the_nested_gain_choice() {
    let mut board = b8_board(false, false, true, false);
    let (runner, pyro) = (&mut board.runner, board.pyro);
    let life0 = runner.state().players[0].life;
    let mut events = runner
        .activate(pyro, 0)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    assert_eq!(choice_kind(runner), (P1, "damage"), "reach-guard: prompt 1");
    let index = candidate_from(runner, board.torbran);
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer")
            .events,
    );
    assert_eq!(
        choice_kind(runner),
        (P0, "gain"),
        "the nested gain choice is the wait"
    );
    assert_eq!(runner.state().players[1].life, 14, "the damage was dealt");
    assert_eq!(runner.state().players[0].life, life0);
    let index = candidate_from(runner, board.boon.unwrap());
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the gain ordering")
            .events,
    );
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].life, life0 + 13);
    assert_eq!(gains_of(&events, P0), vec![13]);
    assert!(state.pending_replacement.is_none());
}

/// B8-3c - the creature-target twin of B8-3: the Pyromancer pings P1's 0/8.
/// Torbran applies to a permanent an opponent controls, so Torbran first:
/// (1 + 2) * 2 = 6 damage marked on the 0/8 (it survives). The resumed hit's
/// lifelink gain (CR 702.15b) opens P0's own choice (Leyline + Boon), which
/// must stay the wait with nothing gained yet. Boon first: 6 -> 12 -> 13,
/// gained exactly once.
#[test]
fn b8_3c_resumed_creature_damage_keeps_the_nested_gain_choice() {
    let mut board = b8_board(false, false, true, false);
    let (runner, pyro, wall) = (&mut board.runner, board.pyro, board.wall);
    let life0 = runner.state().players[0].life;
    let life1 = runner.state().players[1].life;
    let mut events = runner
        .activate(pyro, 0)
        .target_object(wall)
        .resolve()
        .events()
        .to_vec();
    assert_eq!(choice_kind(runner), (P1, "damage"), "reach-guard: prompt 1");
    let index = candidate_from(runner, board.torbran);
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer")
            .events,
    );
    assert_eq!(
        choice_kind(runner),
        (P0, "gain"),
        "the nested gain choice is the wait"
    );
    assert_eq!(
        runner.state().objects[&wall].damage_marked(Reader::Outside),
        6,
        "the damage was dealt to the creature"
    );
    assert_eq!(runner.state().players[0].life, life0, "nothing gained yet");
    assert!(gains_of(&events, P0).is_empty());
    let index = candidate_from(runner, board.boon.unwrap());
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("answer the gain ordering")
            .events,
    );
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(state.players[0].life, life0 + 13);
    assert_eq!(gains_of(&events, P0), vec![13], "gained exactly once");
    assert_eq!(
        state.players[1].life, life1,
        "the creature, not P1, was hit"
    );
    assert_eq!(state.objects[&wall].zone, Zone::Battlefield);
    assert_eq!(damage_events(&events, pyro, false), 1);
    assert!(state.pending_replacement.is_none());
    assert!(state.pending_damage_post_loss.is_none());
}

/// B10-2 - CR 603.2 + CR 603.3b + CR 120.4b: the B8-1 board with Curiosity on
/// the Pyromancer. The damage event of the resumed hit is emitted in the
/// answering action that ends on the nested poison choice; its observer must
/// still trigger exactly once.
#[test]
fn b10_2_observer_of_the_resumed_hit_fires_once() {
    let mut board = b8_board(true, true, false, true);
    let (torbran, doubler) = (board.torbran, board.doubler.unwrap());
    let (runner, pyro) = (&mut board.runner, board.pyro);
    let hand0 = runner.state().players[0].hand.len();
    let mut events = runner
        .activate(pyro, 0)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    let (prompts, optional) =
        drive_waits(runner, &mut events, |runner| match choice_kind(runner).1 {
            "damage" => candidate_from(runner, torbran),
            _ => candidate_from(runner, doubler),
        });
    assert_eq!(
        prompts,
        vec![(P1, "damage", false), (P1, "poison", true)],
        "reach-guard: the nested poison choice occurred"
    );
    assert_eq!(optional, 1, "Curiosity triggers once for the one hit");
    assert_eq!(runner.state().players[0].hand.len(), hand0 + 1);
    assert_eq!(runner.state().players[1].poison_counters, 6);
    assert_eq!(gains_of(&events, P0), vec![6]);
}

/// B10-4b - double-collect guard: the B8-1 board with Leyline + Boon on P0
/// and Curiosity. After the poison answer the stash's lifelink gain opens
/// P0's choice and the action exits through the settled-stash helper. The
/// damage observer fires exactly once (it was deferred at the earlier poison
/// pause). Torbran first 6; doubler first 6 poison; Boon first 6 -> 12 -> 13.
/// The relative order of P1's poison choice and P0's gain choice is not
/// asserted (non-combat APNAP is out of scope).
#[test]
fn b10_4b_stash_gain_pause_does_not_double_collect() {
    let mut board = b8_board(true, true, true, true);
    let (torbran, doubler, boon) = (board.torbran, board.doubler.unwrap(), board.boon.unwrap());
    let (runner, pyro) = (&mut board.runner, board.pyro);
    let mut events = runner
        .activate(pyro, 0)
        .target_player(P1)
        .resolve()
        .events()
        .to_vec();
    let (prompts, optional) =
        drive_waits(runner, &mut events, |runner| match choice_kind(runner).1 {
            "damage" => candidate_from(runner, torbran),
            "gain" => candidate_from(runner, boon),
            _ => candidate_from(runner, doubler),
        });
    assert_eq!(prompts.len(), 3);
    assert!(prompts.contains(&(P1, "damage", false)));
    assert!(
        prompts.contains(&(P1, "poison", true)),
        "poison with the stash parked"
    );
    assert!(
        prompts
            .iter()
            .any(|&(chooser, kind, _)| (chooser, kind) == (P0, "gain")),
        "P0's gain choice occurred"
    );
    assert_eq!(optional, 1, "the observer is collected exactly once");
    assert_eq!(gains_of(&events, P0), vec![13]);
    assert_eq!(runner.state().players[1].poison_counters, 6);
    assert!(runner.state().pending_damage_post_loss.is_none());
    assert!(runner.state().pending_replacement.is_none());
}

/// B10-4 - exit (b): SURVIVOR's lifelink pinger (Curiosity attached) pings
/// the Horde seat. The damage is turned into a mill whose graveyard move
/// collides Rest in Peace with Leyline of the Void (the Horde's choice, with
/// the damage results stashed). After that answer the stash settles: the
/// `DamageDealt` is emitted and the lifelink gain opens SURVIVOR's choice
/// (Cleric Class clause + Boon), so the action ends through the settled-stash
/// helper. Curiosity must trigger exactly once. Cleric first: (1 + 1) * 2 = 4.
#[test]
fn b10_4_settled_stash_pause_defers_the_damage_observer() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = horde_scenario();
    scenario.add_real_card(SURVIVOR, "Rest in Peace", Zone::Battlefield, db);
    scenario.add_real_card(SURVIVOR, "Leyline of the Void", Zone::Battlefield, db);
    for _ in 0..10 {
        scenario.add_real_card(HORDE, "Lightning Bolt", Zone::Library, db);
    }
    scenario.with_library_top(SURVIVOR, &["Library A", "Library B", "Library C"]);
    let pinger = {
        let mut builder = scenario.add_creature(SURVIVOR, "Lifelink Pinger", 1, 1);
        builder.from_oracle_text(PRODIGAL_PYROMANCER);
        builder.with_keyword(Keyword::Lifelink);
        builder.id()
    };
    let curiosity = scenario.add_real_card(SURVIVOR, "Curiosity", Zone::Battlefield, db);
    let cleric = scenario
        .add_enchantment_from_oracle(SURVIVOR, "Cleric Class", CLERIC_CLASS_LEVEL_ONE)
        .id();
    scenario.add_real_card(SURVIVOR, "Boon Reflection", Zone::Battlefield, db);
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    park_survivor_priority(&mut runner);
    attach_to(runner.state_mut(), curiosity, pinger);
    flush_layers(runner.state_mut());
    let hand0 = runner.state().players[SURVIVOR.0 as usize].hand.len();
    let mut events = runner
        .activate(pinger, 0)
        .target_player(HORDE)
        .resolve()
        .events()
        .to_vec();
    let (prompts, optional) = drive_waits(&mut runner, &mut events, |runner| {
        match choice_kind(runner).1 {
            "gain" => candidate_from(runner, cleric),
            _ => 0,
        }
    });
    assert_eq!(prompts.len(), 2, "reach-guard: both prompts occurred");
    assert!(
        prompts.contains(&(HORDE, "other", true)),
        "the mill ordering with the damage results stashed"
    );
    assert!(prompts
        .iter()
        .any(|&(c, k, _)| (c, k) == (SURVIVOR, "gain")));
    assert_eq!(optional, 1, "Curiosity triggers exactly once");
    assert_eq!(gains_of(&events, SURVIVOR), vec![4]);
    assert_eq!(
        runner.state().players[SURVIVOR.0 as usize].hand.len(),
        hand0 + 1
    );
    assert!(runner.state().pending_replacement.is_none());
    assert!(runner.state().pending_damage_post_loss.is_none());
}

/// The B10 Chandra's Ignition board (3 players): a Bear with Phyresis,
/// Loxodon Warhammer (power 5, lifelink) and Curiosity; optionally the
/// Vorinclex pair.
fn ignition_board(pair: bool) -> (GameRunner, ObjectId, ObjectId, Option<ObjectId>) {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, PlayerId(2)] {
        scenario.with_library_top(
            player,
            &["Library A", "Library B", "Library C", "Library D"],
        );
    }
    let bear = scenario.add_creature(P0, "Ignition Bear", 2, 2).id();
    let phyresis = add_phyresis(&mut scenario);
    let hammer = scenario
        .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER_ORACLE_TEXT)
        .with_subtypes(vec!["Equipment"])
        .id();
    let curiosity = scenario.add_real_card(P0, "Curiosity", Zone::Battlefield, db);
    let ignition = scenario.add_real_card(P0, "Chandra's Ignition", Zone::Hand, db);
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let doubler = pair.then(|| add_two_vorinclex(&mut scenario).0);
    let mut runner = scenario.build();
    attach_phyresis(&mut runner, phyresis, bear);
    attach_to(runner.state_mut(), hammer, bear);
    attach_to(runner.state_mut(), curiosity, bear);
    flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&bear].power(Reader::Outside),
        Some(5),
        "reach-guard: power 5"
    );
    (runner, bear, ignition, doubler)
}

/// Damage events from `source` to players: `(player, amount)`.
fn player_hits(events: &[GameEvent], source: ObjectId) -> Vec<(PlayerId, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Player(player),
                amount,
                ..
            } if *source_id == source => Some((*player, *amount)),
            _ => None,
        })
        .collect()
}

/// B10-1 - CR 603.2 + CR 603.3b + CR 120.4b: Chandra's Ignition makes the
/// infect + lifelink Bear deal 5 to each other creature and each opponent.
/// Under the pair each opponent's poison result opens its own choice; the
/// second opponent's hit is dealt in the answering action that ends on that
/// choice (the DamageAll continuation drain). Curiosity must trigger once per
/// opponent hit: two optional draws. Doubler first: 5 poison each; lifelink
/// 5 per hit on the two Vorinclex and two opponents. Control: no pair, two
/// draws, gains [5, 5].
#[test]
fn b10_1_damage_chain_observers_survive_the_continuation_pause() {
    for pair in [true, false] {
        let (mut runner, bear, ignition, doubler) = ignition_board(pair);
        let p2 = PlayerId(2);
        let hand0 = runner.state().players[0].hand.len();
        let life0 = runner.state().players[0].life;
        let mut events = runner
            .cast(ignition)
            .target_object(bear)
            .commit()
            .events()
            .to_vec();
        let (prompts, optional) = drive_waits(&mut runner, &mut events, |runner| {
            candidate_from(runner, doubler.expect("prompts only under the pair"))
        });
        let state = runner.state();
        assert_eq!(player_hits(&events, bear), vec![(P1, 5), (p2, 5)]);
        assert_eq!(
            optional, 2,
            "pair={pair}: one Curiosity trigger per opponent hit"
        );
        assert_eq!(
            state.players[0].hand.len() as i64 - hand0 as i64,
            1,
            "two draws minus the cast card"
        );
        if pair {
            // The batch settles every portion's replacement choices before any
            // delivery (CR 616.1 + CR 101.4): the two Vorinclex's counter
            // placements are ordered first (their controllers P0 and P1, nothing
            // stashed yet), then each opponent chooses its own poison result.
            assert_eq!(
                prompts,
                vec![
                    (P0, "poison", false),
                    (P1, "poison", false),
                    (P1, "poison", true),
                    (p2, "poison", true),
                ],
                "reach-guard: each opponent chose its own poison"
            );
            assert_eq!(
                (
                    state.players[1].poison_counters,
                    state.players[2].poison_counters
                ),
                (5, 5)
            );
            assert_eq!(gains_of(&events, P0), vec![5, 5, 5, 5]);
            assert_eq!(state.players[0].life, life0 + 20);
        } else {
            assert!(prompts.is_empty());
            assert_eq!(gains_of(&events, P0), vec![5, 5]);
        }
    }
}

/// B9-1 - CR 400.7: Karakyk Guardian with Unquenchable Fury attacks; while
/// the Fury trigger waits on the stack, Cloudshift blinks the Guardian. The
/// trigger still deals X = 2 (P1's hand) to P1 from the old incarnation; the
/// returned Guardian is a new object that dealt nothing, so neither sticky
/// store is written for it and it keeps hexproof. The occurrence (record and
/// event) carries the old incarnation. Control (no blink): both stores are
/// written and hexproof is gone.
#[test]
fn b9_1_blinked_source_keeps_its_new_incarnations_history_clean() {
    for blink in [true, false] {
        let db = shared_card_db().expect("integration card fixture must be available");
        let mut scenario = base_scenario();
        let guardian = scenario
            .add_creature(P0, "Karakyk Guardian", 6, 6)
            .from_oracle_text_with_keywords(
                &["Flying", "Vigilance", "Trample"],
                KARAKYK_ORACLE_TEXT,
            )
            .id();
        let fury = scenario.add_real_card(P0, "Unquenchable Fury", Zone::Battlefield, db);
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
        scenario.add_basic_land(P0, ManaColor::White);
        let opp_bolt = scenario.add_bolt_to_hand(P1);
        scenario.add_card_to_hand(P1, "Filler");
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), fury, guardian);
        flush_layers(runner.state_mut());
        assert!(hexproof_now(runner.state(), guardian), "premise: hexproof");
        runner.advance_to_combat();
        let mut events = runner
            .declare_attackers(&[(guardian, AttackTarget::Player(P1))])
            .expect("attack")
            .events;
        if let WaitingFor::TriggerTargetSelection { .. } = runner.state().waiting_for {
            events.extend(
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("select the defending player")
                    .events,
            );
        }
        assert!(
            !runner.state().stack.is_empty(),
            "reach-guard: Fury's trigger waits"
        );
        let old = runner.state().objects[&guardian].incarnation;
        if blink {
            events.extend(
                runner
                    .cast(cloudshift)
                    .target_object(guardian)
                    .resolve()
                    .events()
                    .to_vec(),
            );
            assert_ne!(
                runner.state().objects[&guardian].incarnation,
                old,
                "reach-guard: CR 400.7 new object"
            );
            assert_eq!(runner.state().objects[&guardian].zone, Zone::Battlefield);
        }
        for _ in 0..6 {
            if runner.state().stack.is_empty() {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
        }
        assert!(runner.state().stack.is_empty());
        let state = runner.state();
        assert_eq!(state.players[1].life, 18, "Fury dealt X = 2");
        let records: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == guardian)
            .map(|record| (record.source_incarnation, record.amount))
            .collect();
        assert_eq!(records, vec![(Some(old), 2)], "the occurrence is kept");
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { source_id, source_incarnation, .. }
                if *source_id == guardian && *source_incarnation == Some(old)
        )));
        let stale = blink;
        assert_eq!(state.objects_that_dealt_damage.contains(&guardian), !stale);
        assert_eq!(
            state.objects[&guardian].dealt_damage_kinds.is_empty(),
            stale
        );
        assert_eq!(hexproof_now(state, guardian), stale);
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert_eq!(
            can_target(&legal, guardian, P0),
            !stale,
            "blink={blink}: an opponent can target only the damage-dealt incarnation"
        );
    }
}

/// B9-2 - CR 400.7 + CR 616.1: the B9-1 board with a red Guardian, Furnace of
/// Rath and Torbran, so Fury's X = 2 damage meets a replacement ORDER prompt
/// (P1 chooses, CR 616.1). The answer resumes the damage through a context
/// rebuilt from the live object; the incarnation captured when the old
/// Guardian dealt it must survive that pause. Torbran first: (2 + 2) * 2 = 8.
/// With the blink, the occurrence carries the old incarnation and neither
/// sticky store is written for the returned Guardian, which keeps hexproof.
/// Control (no blink): both stores are written and hexproof is gone.
#[test]
fn b9_2_blinked_source_history_survives_a_damage_ordering_prompt() {
    for blink in [true, false] {
        let db = shared_card_db().expect("integration card fixture must be available");
        let mut scenario = base_scenario();
        let guardian = {
            let mut builder = scenario.add_creature(P0, "Karakyk Guardian", 6, 6);
            builder.from_oracle_text_with_keywords(
                &["Flying", "Vigilance", "Trample"],
                KARAKYK_ORACLE_TEXT,
            );
            builder.with_color(vec![ManaColor::Red]);
            builder.id()
        };
        let fury = scenario.add_real_card(P0, "Unquenchable Fury", Zone::Battlefield, db);
        let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
        scenario.add_basic_land(P0, ManaColor::White);
        scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let torbran = scenario
            .add_creature(P0, "Torbran, Thane of Red Fell", 2, 4)
            .from_oracle_text(TORBRAN_ORACLE_TEXT)
            .id();
        let opp_bolt = scenario.add_bolt_to_hand(P1);
        scenario.add_card_to_hand(P1, "Filler");
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), fury, guardian);
        flush_layers(runner.state_mut());
        assert!(hexproof_now(runner.state(), guardian), "premise: hexproof");
        runner.advance_to_combat();
        let mut events = runner
            .declare_attackers(&[(guardian, AttackTarget::Player(P1))])
            .expect("attack")
            .events;
        if let WaitingFor::TriggerTargetSelection { .. } = runner.state().waiting_for {
            events.extend(
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Player(P1)],
                    })
                    .expect("select the defending player")
                    .events,
            );
        }
        assert!(
            !runner.state().stack.is_empty(),
            "reach-guard: Fury's trigger waits"
        );
        let old = runner.state().objects[&guardian].incarnation;
        if blink {
            events.extend(
                runner
                    .cast(cloudshift)
                    .target_object(guardian)
                    .resolve()
                    .events()
                    .to_vec(),
            );
            assert_ne!(
                runner.state().objects[&guardian].incarnation,
                old,
                "reach-guard: CR 400.7 new object"
            );
            assert_eq!(runner.state().objects[&guardian].zone, Zone::Battlefield);
        }
        let (prompts, _) = drive_waits(&mut runner, &mut events, |runner| {
            candidate_from(runner, torbran)
        });
        assert_eq!(
            prompts,
            vec![(P1, "damage", false)],
            "blink={blink}: reach-guard: the damage ordering prompt occurred"
        );
        let state = runner.state();
        assert_eq!(state.players[1].life, 12, "Torbran first: (2 + 2) * 2");
        let records: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == guardian)
            .map(|record| (record.source_incarnation, record.amount))
            .collect();
        assert_eq!(
            records,
            vec![(Some(old), 8)],
            "blink={blink}: the occurrence keeps the dealing incarnation"
        );
        let stale = blink;
        assert_eq!(state.objects_that_dealt_damage.contains(&guardian), !stale);
        assert_eq!(
            state.objects[&guardian].dealt_damage_kinds.is_empty(),
            stale
        );
        assert_eq!(hexproof_now(state, guardian), stale);
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert_eq!(
            can_target(&legal, guardian, P0),
            !stale,
            "blink={blink}: an opponent can target only the damage-dealt incarnation"
        );
    }
}

/// Verbatim Oracle text of Coordinated Clobbering.
const COORDINATED_CLOBBERING_ORACLE_TEXT: &str = "Tap one or two target untapped creatures you control. They each deal damage equal to their power to target creature an opponent controls.";

/// B9-3 - CR 400.7 + CR 616.1: Coordinated Clobbering makes a red Karakyk Guardian and
/// a vanilla 2/2 each deal their power to P1's 0/30 creature under Furnace of
/// Rath and Torbran, so the each-target-power batch parks the Guardian's damage
/// on P1's ORDER prompt (CR 616.1); the non-red 2/2 (Furnace only) needs no
/// prompt. The park must capture the Guardian's incarnation on the record; the
/// answer resumes through a context rebuilt from the live object. Torbran
/// first: (6 + 2) * 2 = 16, plus 2 * 2 = 4 from the 2/2. `legacy` clears the
/// parked incarnation at the prompt (a record saved before the field, or an
/// uncaptured park): the resume must keep the live incarnation rather than
/// regress to `None`. Either way the occurrence carries the dealing
/// incarnation, both sticky stores are written and the Guardian loses hexproof.
#[test]
fn b9_3_each_target_power_park_keeps_the_dealing_incarnation() {
    for legacy in [false, true] {
        let db = shared_card_db().expect("integration card fixture must be available");
        let mut scenario = base_scenario();
        let guardian = {
            let mut builder = scenario.add_creature(P0, "Karakyk Guardian", 6, 6);
            builder.from_oracle_text_with_keywords(
                &["Flying", "Vigilance", "Trample"],
                KARAKYK_ORACLE_TEXT,
            );
            builder.with_color(vec![ManaColor::Red]);
            builder.id()
        };
        scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        let torbran = scenario
            .add_creature(P0, "Torbran, Thane of Red Fell", 2, 4)
            .from_oracle_text(TORBRAN_ORACLE_TEXT)
            .id();
        let ally = scenario.add_vanilla(P0, 2, 2);
        let wall = scenario.add_vanilla(P1, 0, 30);
        let clobbering = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Coordinated Clobbering",
                false,
                COORDINATED_CLOBBERING_ORACLE_TEXT,
            )
            .with_mana_cost(ManaCost::zero())
            .id();
        let opp_bolt = scenario.add_bolt_to_hand(P1);
        let mut runner = scenario.build();
        assert!(hexproof_now(runner.state(), guardian), "premise: hexproof");
        let incarnation = runner.state().objects[&guardian].incarnation;
        let mut events = runner
            .cast(clobbering)
            .target_objects(&[guardian, ally, wall])
            .commit()
            .events()
            .to_vec();
        for _ in 0..4 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
        }
        assert_eq!(
            choice_kind(&runner),
            (P1, "damage"),
            "legacy={legacy}: reach-guard: the damage ordering prompt occurred"
        );
        let pending = runner
            .state()
            .pending_replacement
            .as_ref()
            .expect("the choice is pending");
        assert!(
            matches!(pending.proposed, ProposedEvent::Damage { source_id, .. } if source_id == guardian),
            "reach-guard: the parked record is the Guardian's damage"
        );
        assert_eq!(
            pending.source_incarnation,
            Some(incarnation),
            "the each-target-power park captured the dealing incarnation"
        );
        if legacy {
            runner
                .state_mut()
                .pending_replacement
                .as_mut()
                .expect("the choice is pending")
                .source_incarnation = None;
        }
        let (prompts, _) = drive_waits(&mut runner, &mut events, |runner| {
            candidate_from(runner, torbran)
        });
        assert_eq!(
            prompts,
            vec![(P1, "damage", false)],
            "legacy={legacy}: one damage ordering prompt"
        );
        let state = runner.state();
        assert_eq!(
            state.objects[&wall].damage_marked(Reader::Outside),
            20,
            "16 + 4"
        );
        let records: Vec<_> = state
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == guardian)
            .map(|record| (record.source_incarnation, record.amount))
            .collect();
        assert_eq!(
            records,
            vec![(Some(incarnation), 16)],
            "legacy={legacy}: the occurrence keeps the dealing incarnation"
        );
        assert!(state.objects_that_dealt_damage.contains(&guardian));
        assert!(!state.objects[&guardian].dealt_damage_kinds.is_empty());
        assert!(!hexproof_now(state, guardian));
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert!(
            can_target(&legal, guardian, P0),
            "legacy={legacy}: the Guardian dealt damage, so an opponent can target it"
        );
    }
}

// ---------------------------------------------------------------------------
// B11: simultaneous combat lifelink gains are staged (every replacement choice
// made against the pre-batch board) and settle together at the end of the
// batch (CR 101.4, CR 616.1, CR 616.1f, CR 702.15b).
// ---------------------------------------------------------------------------

/// What one B11 run observed.
struct B11Run {
    prompts: Vec<(PlayerId, &'static str, usize)>,
    /// `(P0 life, P1 life)` at each prompt, in prompt order.
    lives_at_prompt: Vec<(i32, i32)>,
    /// The candidate sources of each gain prompt, in prompt order.
    gain_candidates: Vec<Vec<ObjectId>>,
    p0_life: i32,
    p1_life: i32,
    gains: Vec<i32>,
}

/// The B11 sources of P0's life-gain replacements.
struct B11Sources {
    leyline: Option<ObjectId>,
    phial: ObjectId,
}

/// B11 board: P0 active at `life`, two Healer's Hawks and Phial of Galadriel
/// (plus Leyline of Hope when `with_leyline`), all printed cards. With
/// `with_ruric`, a Phyresis-infect Ruric (power 3) also attacks under the
/// Vorinclex pair, so P1's poison result opens P1's own choice. Every
/// attacker hits P1 unblocked. Gain answers: the first gain prompt picks
/// Phial first, the second Leyline first; poison answers pick the doubler.
/// `on_prompt` sees the runner and the 1-based prompt number before the answer.
fn b11_board(
    life: i32,
    with_leyline: bool,
    with_ruric: bool,
    mut on_prompt: impl FnMut(&mut GameRunner, usize),
) -> B11Run {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    scenario.with_life(P0, life);
    let ruric = with_ruric.then(|| (add_ruric(&mut scenario, P0, 3), add_phyresis(&mut scenario)));
    let hawk_a = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let hawk_b = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let sources = B11Sources {
        leyline: with_leyline
            .then(|| scenario.add_real_card(P0, "Leyline of Hope", Zone::Battlefield, db)),
        phial: scenario.add_real_card(P0, "Phial of Galadriel", Zone::Battlefield, db),
    };
    let doubler = with_ruric.then(|| add_two_vorinclex(&mut scenario).0);
    let mut runner = scenario.build();
    assert_phial_gain_threshold(runner.state(), sources.phial);
    let mut attackers = Vec::new();
    if let Some((ruric, phyresis)) = ruric {
        attach_phyresis(&mut runner, phyresis, ruric);
        attackers.push(ruric);
    }
    attackers.extend([hawk_a, hawk_b]);
    let mut prompts = Vec::new();
    let mut lives_at_prompt = Vec::new();
    let mut gain_candidates = Vec::new();
    let drive = drive_combat(&mut runner, &attackers, &[], |runner, n| {
        let (chooser, kind) = choice_kind(runner);
        let WaitingFor::ReplacementChoice {
            candidate_count, ..
        } = runner.state().waiting_for
        else {
            unreachable!()
        };
        prompts.push((chooser, kind, candidate_count));
        lives_at_prompt.push((
            runner.state().players[0].life,
            runner.state().players[1].life,
        ));
        on_prompt(runner, n);
        match kind {
            "gain" => {
                let candidates: Vec<ObjectId> = runner
                    .state()
                    .pending_replacement
                    .as_ref()
                    .expect("the gain choice is pending")
                    .candidates
                    .iter()
                    .map(|candidate| candidate.source)
                    .collect();
                let first_gain = gain_candidates.is_empty();
                gain_candidates.push(candidates);
                match (first_gain, sources.leyline) {
                    (false, Some(leyline)) => candidate_from(runner, leyline),
                    _ => candidate_from(runner, sources.phial),
                }
            }
            _ => candidate_from(runner, doubler.expect("only Ruric's leg prompts poison")),
        }
    });
    let state = runner.state();
    B11Run {
        prompts,
        lives_at_prompt,
        gain_candidates,
        p0_life: state.players[0].life,
        p1_life: state.players[1].life,
        gains: gains_of(&drive.events, P0),
    }
}

/// Guards a stale fixture export: Phial of Galadriel's life-gain clause is the
/// "while you have 5 or less life" threshold (CR 614.1a), read live when the
/// replacement's applicability is checked.
fn assert_phial_gain_threshold(state: &GameState, phial: ObjectId) {
    use engine::types::ability::{
        Comparator, PlayerScope, QuantityExpr, QuantityRef, ReplacementCondition,
    };
    let gain = state.objects[&phial]
        .replacement_definitions
        .iter_unchecked()
        .find(|def| def.event == ReplacementEvent::GainLife)
        .expect("Phial of Galadriel carries a life-gain replacement");
    assert!(
        matches!(
            &gain.condition,
            Some(ReplacementCondition::OnlyIfQuantity {
                lhs: QuantityExpr::Ref {
                    qty: QuantityRef::LifeTotal {
                        player: PlayerScope::Controller
                    }
                },
                comparator: Comparator::LE,
                rhs: QuantityExpr::Fixed { value: 5 },
                ..
            })
        ),
        "Phial's gain replacement must be gated on its controller's life <= 5, got {:?}",
        gain.condition
    );
}

/// B11-1 - CR 101.4 + CR 616.1 + CR 616.1f + CR 702.15b: P0 at 5 life with
/// two Hawks, Leyline of Hope and Phial of Galadriel; Ruric's infect leg opens
/// P1's poison choice, so P0's two gains are asked first (APNAP). Both gains
/// are results of one simultaneous batch, so each one's replacements are
/// checked against the pre-batch board: P0 has 5 life at BOTH gain prompts and
/// both offer Leyline and Phial. Gain 1, Phial first: 1 -> 2 -> 3. Gain 2,
/// Leyline first: 1 -> 2 -> 4. P0 ends at 5 + 3 + 4 = 12.
#[test]
fn b11_1_both_gains_see_the_pre_batch_board() {
    let mut parked = Vec::new();
    let run = b11_board(5, true, true, |runner, _| parked.push(staged_at(runner)));
    assert_eq!(
        parked,
        vec![(0, true), (1, true), (2, false)],
        "the answered gains wait staged on the parked remnant; only a gain \
         prompt awaits a staged answer"
    );
    assert_eq!(
        run.prompts,
        vec![(P0, "gain", 2), (P0, "gain", 2), (P1, "poison", 2)],
        "both gains prompt (APNAP: P0 first), then P1's poison"
    );
    for candidates in &run.gain_candidates {
        assert_eq!(candidates.len(), 2, "reach-guard: Leyline and Phial");
    }
    assert_eq!(
        run.lives_at_prompt
            .iter()
            .map(|(p0, _)| *p0)
            .collect::<Vec<_>>(),
        vec![5, 5, 5],
        "no gain is settled while a choice of the batch is still open"
    );
    assert_eq!(run.gains, vec![3, 4], "Phial first 3, Leyline first 4");
    assert_eq!(run.p0_life, 12);
    assert_eq!(run.p1_life, 18, "the two Hawks dealt 1 each");
}

/// The parked batch at a prompt: (gains staged on the Phase C remnant,
/// whether the batch awaits a staged gain's answer).
fn staged_at(runner: &GameRunner) -> (usize, bool) {
    let record = runner
        .state()
        .pending_combat_lifelink
        .as_ref()
        .expect("reach-guard: the combat batch is parked");
    let remnant = record
        .phase_c_remnant
        .as_ref()
        .expect("reach-guard: a Phase C remnant is parked");
    assert!(record.staged_gains.is_empty(), "staged on the remnant");
    (remnant.staged_gains.len(), record.awaiting_staged_gain)
}

/// B11-4 - the B11-1 batch parked at P0's SECOND gain prompt (one gain
/// already staged on the remnant, the batch awaiting the second) round-trips
/// through serde and resumes from the decoded record to the same final state.
#[test]
fn b11_4_staged_gains_round_trip() {
    let run = b11_board(5, true, true, |runner, n| {
        if n != 2 {
            return;
        }
        assert_eq!(staged_at(runner), (1, true), "reach-guard");
        let parked = runner
            .state()
            .pending_combat_lifelink
            .clone()
            .expect("the combat batch is parked");
        let json = serde_json::to_string(&parked).expect("serialize");
        assert!(json.contains("\"staged_gains\"") && json.contains("\"awaiting_staged_gain\""));
        let decoded = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(*parked, decoded, "the parked record round-trips");
        runner.state_mut().pending_combat_lifelink = Some(Box::new(decoded));
    });
    assert_eq!(run.prompts.len(), 3);
    assert_eq!(run.gains, vec![3, 4]);
    assert_eq!(run.p0_life, 12);
}

/// B11-2 - threshold control for B11-1: the same board at 6 life. Phial is not
/// applicable to either gain (6 > 5), so Leyline applies alone (mandatory, no
/// choice): each gain is 1 + 1. Only P1's poison choice prompts. 6 + 2 + 2.
#[test]
fn b11_2_threshold_control_at_six_life() {
    let run = b11_board(6, true, true, |_, _| {});
    assert_eq!(run.prompts, vec![(P1, "poison", 2)]);
    assert_eq!(run.gains, vec![2, 2]);
    assert_eq!(run.p0_life, 10);
}

/// B11-3 - CR 616.1f + CR 702.15b: no prompt at all. Phial alone and two
/// Hawks at 5 life: each gain's replacement is checked against the pre-batch
/// 5 life, so both are doubled: 5 + 2 + 2 = 9. At 6 life Phial applies to
/// neither (control): 6 + 1 + 1 = 8.
#[test]
fn b11_3_phial_alone_doubles_both_gains() {
    let run = b11_board(5, false, false, |_, _| {});
    assert!(
        run.prompts.is_empty(),
        "a lone mandatory modifier opens no choice"
    );
    assert_eq!(run.gains, vec![2, 2]);
    assert_eq!(run.p0_life, 9);

    let control = b11_board(6, false, false, |_, _| {});
    assert!(control.prompts.is_empty());
    assert_eq!(control.gains, vec![1, 1]);
    assert_eq!(control.p0_life, 8);
}

/// B11-7 - the tail path (no later player's choice): two Hawks with Leyline
/// and Phial at 5 life. Both gains prompt against the pre-batch 5 life, and
/// the damage is already dealt at both prompts (P0's gains are asked after
/// P1's legs: no leg of the batch can prompt). 5 + 3 + 4 = 12.
#[test]
fn b11_7_tail_gains_see_the_pre_batch_board() {
    let run = b11_board(5, true, false, |_, _| {});
    assert_eq!(run.prompts, vec![(P0, "gain", 2), (P0, "gain", 2)]);
    assert_eq!(run.lives_at_prompt, vec![(5, 18), (5, 18)]);
    assert_eq!(run.gains, vec![3, 4]);
    assert_eq!(run.p0_life, 12);
}

/// One player-owned lifelink blocker scenario for B11-5 / B11-6: P0 (active)
/// attacks with a 2/2 that P1's 2/5 lifelink blocker blocks and, when
/// `unblocked`, a separate unblocked 3/3 that hits P1 for 3. Returns the
/// runner, the attackers and the blocker.
fn owner_damaged_board(
    p1_life: i32,
    unblocked: bool,
    add_replacements: impl FnOnce(&mut GameScenario),
) -> (GameRunner, Vec<ObjectId>, ObjectId) {
    let mut scenario = base_scenario();
    scenario.with_life(P1, p1_life);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let mut attackers = vec![bear];
    if unblocked {
        attackers.push(scenario.add_creature(P0, "Brute", 3, 3).id());
    }
    let blocker = add_lifelink_blocker(&mut scenario, P1, "Blocker");
    add_replacements(&mut scenario);
    (scenario.build(), attackers, blocker)
}

/// B11-5 - CR 101.4c + CR 616.1: P1's lifelink blocker (Leyline + Boon) gains
/// 2 while P0's unblocked 3/3 hits P1. P1 owns both the gain and the damaged
/// player's results, so the gain is staged before that leg applies: at P1's
/// gain prompt P1 still has 20. Boon first: 2 -> 4 -> 5; 20 - 3 + 5 = 22.
#[test]
fn b11_5_owner_damaged_gain_is_asked_before_its_own_leg() {
    let mut boon = None;
    let (mut runner, attackers, blocker) = owner_damaged_board(20, true, |scenario| {
        boon = Some(add_leyline_and_boon(scenario, P1).1);
    });
    let boon = boon.expect("Boon Reflection");
    let mut life_at_prompt = Vec::new();
    drive_combat(
        &mut runner,
        &attackers,
        &[(blocker, attackers[0])],
        |runner, _| {
            assert_eq!(choice_kind(runner), (P1, "gain"), "reach-guard: P1's gain");
            life_at_prompt.push(runner.state().players[1].life);
            candidate_from(runner, boon)
        },
    );
    assert_eq!(
        life_at_prompt,
        vec![20],
        "the gain is asked on the pre-batch board"
    );
    assert_eq!(runner.state().players[1].life, 22);
}

/// B11-6 - CR 616.1f + CR 702.15b: a gain that cannot prompt is still staged
/// before its owner's own leg. P1 at 7 life with Phial of Galadriel; its 2/5
/// lifelink blocker deals 2 while P0's unblocked 3/3 hits P1 for 3. Phial
/// reads the pre-batch 7 life: inapplicable, so P1 ends at 7 - 3 + 2 = 6
/// (legs first would read 4 and double the gain: 8). Control: no unblocked
/// attacker and P1 at 5: the gain is doubled, 5 + 4 = 9.
#[test]
fn b11_6_owner_damaged_non_choice_gain_reads_the_pre_batch_board() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut phial = None;
    let (mut runner, attackers, blocker) = owner_damaged_board(7, true, |scenario| {
        phial = Some(scenario.add_real_card(P1, "Phial of Galadriel", Zone::Battlefield, db));
    });
    assert_phial_gain_threshold(runner.state(), phial.expect("Phial"));
    let drive = drive_combat(
        &mut runner,
        &attackers,
        &[(blocker, attackers[0])],
        |_, _| panic!("no choice opens"),
    );
    assert_eq!(drive.prompts, 0);
    assert_eq!(gains_of(&drive.events, P1), vec![2]);
    assert_eq!(runner.state().players[1].life, 6);

    let (mut control, attackers, blocker) = owner_damaged_board(5, false, |scenario| {
        scenario.add_real_card(P1, "Phial of Galadriel", Zone::Battlefield, db);
    });
    let drive = drive_combat(
        &mut control,
        &attackers,
        &[(blocker, attackers[0])],
        |_, _| panic!("no choice opens"),
    );
    assert_eq!(
        gains_of(&drive.events, P1),
        vec![4],
        "control: Phial is live"
    );
    assert_eq!(control.state().players[1].life, 9);
}

/// Drives a combat in which `leaver` concedes at the prompt `concede_at`
/// (1-based): every other `ReplacementChoice` is answered by `answer`,
/// blockers are declared from `blocks` by their own controller, and the
/// departure's own windows are pumped until the batch drains. Returns every
/// event and the record seen just before the concession.
fn drive_with_concession(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, AttackTarget)],
    blocks: &[(ObjectId, ObjectId)],
    leaver: PlayerId,
    concede_at: usize,
    mut answer: impl FnMut(&GameRunner) -> usize,
) -> (
    Vec<GameEvent>,
    Box<engine::types::game_state::PendingCombatLifelink>,
) {
    runner.advance_to_combat();
    let mut events = runner
        .declare_attackers(attacks)
        .expect("attack declaration must succeed")
        .events;
    let mut prompts = 0;
    let mut before = None;
    for _ in 0..120 {
        if runner.state().pending_combat_lifelink.is_none()
            && before.is_some()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        let result = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            WaitingFor::OrderTriggers { triggers, .. } => runner.act(GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            }),
            WaitingFor::DeclareBlockers { player, .. } => {
                let own: Vec<_> = blocks
                    .iter()
                    .copied()
                    .filter(|(blocker, _)| runner.state().objects[blocker].controller == player)
                    .collect();
                runner.declare_blockers(&own)
            }
            WaitingFor::ReplacementChoice { .. } => {
                prompts += 1;
                if prompts == concede_at {
                    before = runner.state().pending_combat_lifelink.clone();
                    runner.act(GameAction::Concede { player_id: leaver })
                } else {
                    let index = answer(runner);
                    runner.act(GameAction::ChooseReplacement { index })
                }
            }
            other => panic!("unexpected window: {other:?}"),
        }
        .expect("the action must be accepted");
        events.extend(result.events);
    }
    assert!(
        runner.state().pending_combat_lifelink.is_none(),
        "CR 800.4: the batch drains after the departure"
    );
    (
        events,
        before.expect("reach-guard: the concession happened"),
    )
}

/// B11-8a - a departed seat's gain staged on the RECORD (the tail path). P0's
/// 3/6 lifelinker and 1/6 attacker are blocked by P1's two 2/5 lifelinkers;
/// P1 holds Leyline + Boon. P1 answers its first gain (staged on the record:
/// Boon first 2 -> 4 -> 5) and concedes at its second gain's prompt. A
/// leaving player gains no life: the staged gain is swept with the seat, so
/// P1 gets no `LifeChanged` and stays at 20; P0's gain (3) still lands.
#[test]
fn b11_8a_departed_seat_forfeits_a_gain_staged_on_the_record() {
    let mut scenario = three_player_scenario();
    let lifelinker = scenario
        .add_creature(P0, "Attacking Lifelinker", 3, 6)
        .lifelink()
        .id();
    let plain = scenario.add_creature(P0, "Plain Attacker", 1, 6).id();
    let first = add_lifelink_blocker(&mut scenario, P1, "First Blocker");
    let second = add_lifelink_blocker(&mut scenario, P1, "Second Blocker");
    let (_, boon) = add_leyline_and_boon(&mut scenario, P1);
    let mut runner = scenario.build();
    let (events, before) = drive_with_concession(
        &mut runner,
        &[
            (lifelinker, AttackTarget::Player(P1)),
            (plain, AttackTarget::Player(P1)),
        ],
        &[(first, lifelinker), (second, plain)],
        P1,
        2,
        |runner| {
            assert_eq!(choice_kind(runner), (P1, "gain"), "reach-guard: P1's gain");
            candidate_from(runner, boon)
        },
    );
    assert!(
        before.phase_c_remnant.is_none(),
        "reach-guard: the tail path"
    );
    assert_eq!(
        before
            .staged_gains
            .iter()
            .filter(|gain| gain.controller == P1)
            .map(|gain| gain.amount)
            .collect::<Vec<_>>(),
        vec![5],
        "reach-guard: P1's answered gain is staged on the record"
    );
    assert!(
        gains_of(&events, P1).is_empty(),
        "no life gain for the departed seat"
    );
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(
        runner.state().players[0].life,
        23,
        "the survivor's gain lands"
    );
}

/// B11-8b - a departed seat's gain staged on the Phase C REMNANT. P0 active;
/// Ruric (infect 3) attacks P2 under P0's and P2's Vorinclex (P2 chooses its
/// poison), a Bear attacks P1 and is blocked by P1's 2/5 lifelinker (P1 holds
/// Leyline + Boon), and a P0 Hawk hits P2. P1's gain is staged ahead of P2's
/// leg (APNAP) and sits on the remnant while P2's poison prompt is open; P1
/// concedes there. P1 gains nothing and stays at 20; the batch completes
/// (P2 poison 3 with the doubler first) and P0's Hawk gain (1) lands.
#[test]
fn b11_8b_departed_seat_forfeits_a_gain_staged_on_the_remnant() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = three_player_scenario();
    let p2 = PlayerId(2);
    let ruric = add_ruric_with(&mut scenario, P0, 3, &[Keyword::Infect]);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let blocker = add_lifelink_blocker(&mut scenario, P1, "L1");
    let (_, boon) = add_leyline_and_boon(&mut scenario, P1);
    let doubler = scenario.add_real_card(P0, VORINCLEX, Zone::Battlefield, db);
    scenario.add_real_card(p2, VORINCLEX, Zone::Battlefield, db);
    let mut runner = scenario.build();
    let (events, before) = drive_with_concession(
        &mut runner,
        &[
            (ruric, AttackTarget::Player(p2)),
            (bear, AttackTarget::Player(P1)),
            (hawk, AttackTarget::Player(p2)),
        ],
        &[(blocker, bear)],
        P1,
        2,
        |runner| match choice_kind(runner) {
            (chooser, "gain") if chooser == P1 => candidate_from(runner, boon),
            (chooser, "poison") if chooser == p2 => candidate_from(runner, doubler),
            other => panic!("unexpected choice {other:?}"),
        },
    );
    let remnant = before
        .phase_c_remnant
        .as_ref()
        .expect("reach-guard: P2's poison prompt parks a remnant");
    assert_eq!(
        remnant
            .staged_gains
            .iter()
            .map(|gain| (gain.controller, gain.amount))
            .collect::<Vec<_>>(),
        vec![(P1, 5)],
        "reach-guard: P1's answered gain is staged on the remnant"
    );
    assert!(!before.awaiting_staged_gain, "the open prompt is a leg's");
    assert!(
        gains_of(&events, P1).is_empty(),
        "no life gain for the departed seat"
    );
    assert_eq!(runner.state().players[1].life, 20);
    assert_eq!(runner.state().players[2].poison_counters, 3);
    assert_eq!(gains_of(&events, P0), vec![1], "the survivor's gain lands");
}

/// B11-9 - CR 119.7: one controller under "can't gain life". P0's Hawk hits
/// P1 unblocked while P0's Bear is blocked by P1's 2/5 lifelinker; P0 holds
/// "Your opponents can't gain life." P1's gain never reaches the pipeline
/// (nothing staged for it, P1 stays at 20 - 1 = 19) and P0's Hawk gain (1)
/// still lands.
#[test]
fn b11_9_cant_gain_life_gain_is_skipped_and_the_other_gain_lands() {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let hawk = scenario.add_real_card(P0, "Healer's Hawk", Zone::Battlefield, db);
    let bear = scenario.add_creature(P0, "Bear", 2, 2).id();
    let blocker = add_lifelink_blocker(&mut scenario, P1, "Blocker");
    scenario.add_enchantment_from_oracle(P0, "Life Lock", "Your opponents can't gain life.");
    let mut runner = scenario.build();
    let drive = drive_combat(&mut runner, &[hawk, bear], &[(blocker, bear)], |_, _| {
        panic!("no choice opens")
    });
    assert_eq!(gains_of(&drive.events, P0), vec![1], "P0's gain lands");
    assert!(
        gains_of(&drive.events, P1).is_empty(),
        "CR 119.7: P1 gains nothing"
    );
    assert_eq!(runner.state().players[0].life, 21);
    assert_eq!(runner.state().players[1].life, 19);
}

// ---------------------------------------------------------------------------
// B12: an activated ability's damage is dealt by the incarnation it was
// activated from (CR 113.7a, CR 400.7, CR 608.2h, CR 702.15c).
// ---------------------------------------------------------------------------

/// The B12 board: what `longbow_guardian` built.
type LongbowBoard = (
    GameRunner,
    ObjectId,
    ObjectId,
    ObjectId,
    Option<ObjectId>,
    Option<ObjectId>,
);

/// A Karakyk Guardian equipped with a printed Viridian Longbow, Cloudshift
/// and a Plains for P0, and a probing bolt for P1. With `red_ordering`, the
/// Guardian is red and also wears Loxodon Warhammer (lifelink), and Furnace of
/// Rath and Torbran make its damage to P1 an ordering choice. Returns
/// `(runner, guardian, cloudshift, opp_bolt, torbran, warhammer)`.
fn longbow_guardian(red_ordering: bool) -> LongbowBoard {
    let db = shared_card_db().expect("integration card fixture must be available");
    let mut scenario = base_scenario();
    let guardian = {
        let mut builder = scenario.add_creature(P0, "Karakyk Guardian", 6, 6);
        builder.from_oracle_text_with_keywords(
            &["Flying", "Vigilance", "Trample"],
            KARAKYK_ORACLE_TEXT,
        );
        if red_ordering {
            builder.with_color(vec![ManaColor::Red]);
        }
        builder.id()
    };
    let longbow = scenario.add_real_card(P0, "Viridian Longbow", Zone::Battlefield, db);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db);
    scenario.add_basic_land(P0, ManaColor::White);
    let hammer = red_ordering.then(|| {
        scenario
            .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER_ORACLE_TEXT)
            .with_subtypes(vec!["Equipment"])
            .id()
    });
    let torbran = red_ordering.then(|| {
        scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
        scenario
            .add_creature(P0, "Torbran, Thane of Red Fell", 2, 4)
            .from_oracle_text(TORBRAN_ORACLE_TEXT)
            .id()
    });
    let opp_bolt = scenario.add_bolt_to_hand(P1);
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), longbow, guardian);
    if let Some(hammer) = hammer {
        attach_to(runner.state_mut(), hammer, guardian);
    }
    flush_layers(runner.state_mut());
    assert_eq!(
        runner.state().objects[&longbow].attached_to,
        Some(AttachTarget::Object(guardian)),
        "reach-guard: the Longbow equips the Guardian"
    );
    assert!(hexproof_now(runner.state(), guardian), "premise: hexproof");
    (runner, guardian, cloudshift, opp_bolt, torbran, hammer)
}

/// Activates the Longbow-granted "{T}: This creature deals 1 damage to any
/// target." on the Guardian at P1, leaving it on the stack.
fn activate_longbow_ping(runner: &mut GameRunner, guardian: ObjectId) -> Vec<GameEvent> {
    let index = runner.state().objects[&guardian]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                *ability.effect,
                engine::types::ability::Effect::DealDamage { .. }
            )
        })
        .expect("reach-guard: the Longbow grants the Guardian its ping");
    let mut events = runner
        .act(GameAction::ActivateAbility {
            source_id: guardian,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the granted ping")
        .events;
    if let WaitingFor::TargetSelection { .. } = runner.state().waiting_for {
        events.extend(
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![TargetRef::Player(P1)],
                })
                .expect("target P1")
                .events,
        );
    }
    assert_eq!(runner.state().stack.len(), 1, "reach-guard: the ping waits");
    events
}

/// The Guardian's damage records as `(incarnation, amount)`.
fn guardian_records(state: &GameState, guardian: ObjectId) -> Vec<(Option<u64>, u32)> {
    state
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == guardian)
        .map(|record| (record.source_incarnation, record.amount))
        .collect()
}

/// B12-1 - CR 113.7a + CR 400.7 + CR 608.2h: the Guardian activates the
/// Longbow-granted ping; Cloudshift blinks it in response. The ability still
/// deals 1 to P1, from the incarnation it was activated from (its last known
/// information); the returned Guardian is a new object that dealt nothing, so
/// it keeps hexproof. Control (no blink): both stores written, hexproof gone.
#[test]
fn b12_1_blinked_activated_source_deals_from_its_old_incarnation() {
    for blink in [true, false] {
        let (mut runner, guardian, cloudshift, opp_bolt, _, _) = longbow_guardian(false);
        let old = runner.state().objects[&guardian].incarnation;
        let mut events = activate_longbow_ping(&mut runner, guardian);
        if blink {
            events.extend(
                runner
                    .cast(cloudshift)
                    .target_object(guardian)
                    .resolve()
                    .events()
                    .to_vec(),
            );
            assert_ne!(
                runner.state().objects[&guardian].incarnation,
                old,
                "reach-guard: CR 400.7 new object"
            );
        }
        for _ in 0..6 {
            if runner.state().stack.is_empty() {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
        }
        assert!(runner.state().stack.is_empty());
        if blink {
            // Reach-guard: the blink resolved BEFORE the ping dealt its damage.
            let exiled_at = events.iter().position(|event| {
                matches!(event, GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. }
                    if *object_id == guardian)
            });
            let dealt_at = events.iter().position(|event| {
                matches!(event, GameEvent::DamageDealt { source_id, .. } if *source_id == guardian)
            });
            assert!(
                exiled_at.is_some() && exiled_at < dealt_at,
                "reach-guard: Cloudshift resolved before the ping ({exiled_at:?} < {dealt_at:?})"
            );
        }
        let state = runner.state();
        assert_eq!(state.players[1].life, 19, "blink={blink}: the ping dealt 1");
        assert_eq!(
            guardian_records(state, guardian),
            vec![(Some(old), 1)],
            "blink={blink}: the occurrence carries the activating incarnation"
        );
        assert!(events.iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { source_id, source_incarnation, .. }
                if *source_id == guardian && *source_incarnation == Some(old)
        )));
        let stale = blink;
        assert_eq!(state.objects_that_dealt_damage.contains(&guardian), !stale);
        assert_eq!(
            state.objects[&guardian].dealt_damage_kinds.is_empty(),
            stale
        );
        assert_eq!(hexproof_now(state, guardian), stale);
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert_eq!(
            can_target(&legal, guardian, P0),
            !stale,
            "blink={blink}: an opponent can target only the damage-dealt incarnation"
        );
    }
}

/// B12-2 - CR 400.7 + CR 616.1 + CR 702.15c: the B12-1 board with a red
/// Guardian also wearing Loxodon Warhammer (lifelink), Furnace of Rath and
/// Torbran, so the ping meets P1's replacement ORDER prompt. The answer
/// resumes the damage from the parked incarnation's context: after the blink
/// that is its last known information, which has lifelink (the returned
/// Guardian, a new object, wears nothing). Torbran first: (1 + 2) * 2 = 6
/// (P1 20 -> 14, P0 gains 6). With the blink the occurrence keeps the old
/// incarnation and the returned Guardian keeps hexproof; control (no blink):
/// the same totals, both stores written and hexproof gone.
#[test]
fn b12_2_blinked_activated_source_survives_a_damage_ordering_prompt() {
    for blink in [true, false] {
        let (mut runner, guardian, cloudshift, opp_bolt, torbran, hammer) = longbow_guardian(true);
        let torbran = torbran.expect("Torbran");
        let hammer = hammer.expect("Loxodon Warhammer");
        assert!(
            runner.state().objects[&guardian]
                .keywords
                .contains(&Keyword::Lifelink),
            "reach-guard: the Warhammer grants lifelink ({hammer:?})"
        );
        let old = runner.state().objects[&guardian].incarnation;
        let mut events = activate_longbow_ping(&mut runner, guardian);
        if blink {
            events.extend(
                runner
                    .cast(cloudshift)
                    .target_object(guardian)
                    .resolve()
                    .events()
                    .to_vec(),
            );
            assert_ne!(runner.state().objects[&guardian].incarnation, old);
        }
        for _ in 0..4 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                || runner.state().stack.is_empty()
            {
                break;
            }
            events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
        }
        assert_eq!(
            choice_kind(&runner),
            (P1, "damage"),
            "blink={blink}: reach-guard: the damage ordering prompt"
        );
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .source_incarnation,
            Some(old),
            "blink={blink}: the park captured the activating incarnation"
        );
        let (prompts, _) = drive_waits(&mut runner, &mut events, |runner| {
            candidate_from(runner, torbran)
        });
        assert_eq!(prompts, vec![(P1, "damage", false)]);
        let state = runner.state();
        assert_eq!(state.players[1].life, 14, "Torbran first: (1 + 2) * 2");
        assert_eq!(
            gains_of(&events, P0),
            vec![6],
            "blink={blink}: CR 702.15c: the dealing incarnation's lifelink"
        );
        assert_eq!(guardian_records(state, guardian), vec![(Some(old), 6)]);
        let stale = blink;
        assert_eq!(state.objects_that_dealt_damage.contains(&guardian), !stale);
        assert_eq!(
            state.objects[&guardian].dealt_damage_kinds.is_empty(),
            stale
        );
        assert_eq!(hexproof_now(state, guardian), stale);
        let legal = bolt_legal_targets(&mut runner, P1, opp_bolt);
        assert_eq!(can_target(&legal, guardian, P0), !stale, "blink={blink}");
    }
}

/// Verbatim current Oracle text of Mogg Fanatic.
const MOGG_FANATIC_ORACLE_TEXT: &str = "Sacrifice this creature: It deals 1 damage to any target.";

/// B12-5 - CR 113.7a + CR 608.2h + CR 702.15c: a source moved by its OWN cost.
/// Mogg Fanatic equipped with Loxodon Warhammer (granted lifelink) sacrifices
/// itself: the ability deals 1 to P1 from the sacrificed incarnation, whose
/// last known information has lifelink, so P0 gains 1 (the card in the
/// graveyard is a new object without the Warhammer's grant).
#[test]
fn b12_5_self_sacrificed_source_deals_with_its_last_known_lifelink() {
    let mut scenario = base_scenario();
    let fanatic = scenario
        .add_creature(P0, "Mogg Fanatic", 1, 1)
        .from_oracle_text(MOGG_FANATIC_ORACLE_TEXT)
        .id();
    let hammer = scenario
        .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER_ORACLE_TEXT)
        .with_subtypes(vec!["Equipment"])
        .id();
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), hammer, fanatic);
    flush_layers(runner.state_mut());
    assert!(
        runner.state().objects[&fanatic]
            .keywords
            .contains(&Keyword::Lifelink),
        "reach-guard: the Warhammer grants lifelink"
    );
    let old = runner.state().objects[&fanatic].incarnation;
    let outcome = runner.activate(fanatic, 0).target_player(P1).resolve();
    let events = outcome.events().to_vec();
    let state = runner.state();
    assert_eq!(
        state.objects[&fanatic].zone,
        Zone::Graveyard,
        "reach-guard: sacrificed"
    );
    assert_eq!(state.players[1].life, 19, "the ability still deals 1");
    assert_eq!(
        state.players[0].life, 21,
        "CR 702.15c: LKI lifelink gains 1"
    );
    assert_eq!(gains_of(&events, P0), vec![1]);
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, source_incarnation, .. }
            if *source_id == fanatic && *source_incarnation == Some(old)
    )));
}

/// Verbatim Oracle text of Ghost-Lit Raider.
const GHOST_LIT_RAIDER_ORACLE_TEXT: &str = "{2}{R}, {T}: This creature deals 2 damage to target creature.\nChannel — {3}{R}, Discard this card: It deals 4 damage to target creature.";

/// B12-6 - CR 400.7j + CR 113.7a: a source moved by its own cost from a hidden
/// zone to a public one (Channel: discarded from hand), which records no exit
/// LKI for the announced incarnation. The ability finds the object the card
/// became, so the damage is dealt by the card in the graveyard.
#[test]
fn b12_6_channel_discarded_source_still_deals_its_damage() {
    let mut scenario = base_scenario();
    let raider = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Ghost-Lit Raider",
            2,
            1,
            GHOST_LIT_RAIDER_ORACLE_TEXT,
        )
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    let wall = scenario.add_vanilla(P1, 0, 8);
    let mut runner = scenario.build();
    let announced = runner.state().objects[&raider].incarnation;
    let channel = runner.state().objects[&raider]
        .abilities
        .iter()
        .position(|ability| {
            matches!(
                *ability.effect,
                engine::types::ability::Effect::DealDamage { .. }
            ) && ability.activation_zone == Some(Zone::Hand)
        })
        .expect("reach-guard: the Channel ability parsed");
    let outcome = runner
        .activate(raider, channel)
        .target_object(wall)
        .resolve();
    let events = outcome.events().to_vec();
    let state = runner.state();
    assert_eq!(
        state.objects[&raider].zone,
        Zone::Graveyard,
        "reach-guard: discarded"
    );
    let discarded = state.objects[&raider].incarnation;
    assert_ne!(discarded, announced, "CR 400.7: a new object");
    assert_eq!(
        state.objects[&wall].damage_marked(Reader::Outside),
        4,
        "the Channel ability deals 4"
    );
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt { source_id, amount: 4, source_incarnation, .. }
            if *source_id == raider && *source_incarnation == Some(discarded)
    )));
}

/// P2 - CR 120.2a + CR 400.7: the `DamageDealt` edit Ruric's combat damage
/// recorded, replayed through `apply_resolved_ledger_edit`, marks the
/// incarnation that dealt it as the live hit does, and marks nothing for a
/// Ruric that left and returned, which is a new object that dealt no damage.
#[test]
fn p2_replayed_damage_dealt_edit_marks_only_the_dealing_incarnation() {
    use engine::types::resolved_commands::ResolvedLedgerEdit;

    let mut scenario = base_scenario();
    let ruric = add_ruric(&mut scenario, P0, 7);
    let mut runner = scenario.build();
    let pre = runner.state().clone();
    let dealing = pre.objects[&ruric].incarnation;

    run_combat(&mut runner, &[ruric], &[]);
    flush_layers(runner.state_mut());
    let edits: Vec<_> = runner
        .state()
        .resolved_rules_journal
        .entries_since(pre.resolved_rules_journal.entries().len())
        .iter()
        .filter_map(|entry| match entry.command.as_ref() {
            Some(ResolvedRulesCommand::LedgerEdit(command)) => match &command.edit {
                ResolvedLedgerEdit::DamageDealt { record, .. } if record.source_id == ruric => {
                    Some(command.clone())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(edits.len(), 1, "Ruric's combat damage journaled one edit");
    assert!(matches!(
        &edits[0].edit,
        ResolvedLedgerEdit::DamageDealt { record, .. }
            if record.is_combat && record.source_incarnation == Some(dealing)
    ));
    let marked = (true, false, true, false, Zone::Battlefield, dealing);
    assert_eq!(damage_history_row(runner.state(), ruric), marked, "live");

    let mut replay = pre.clone();
    engine::game::ledger::apply_resolved_ledger_edit(&mut replay, &edits[0])
        .expect("the edit replays on the board it was recorded on");
    flush_layers(&mut replay);
    assert_eq!(damage_history_row(&replay, ruric), marked, "replay");

    let mut returned = pre.clone();
    let mut events = Vec::new();
    move_to_zone(&mut returned, ruric, Zone::Exile, &mut events);
    move_to_zone(&mut returned, ruric, Zone::Battlefield, &mut events);
    let records_before = returned.damage_dealt_this_turn.len();
    let new_object = returned.objects[&ruric].incarnation;
    assert_ne!(new_object, dealing);
    engine::game::ledger::apply_resolved_ledger_edit(&mut returned, &edits[0])
        .expect("the edit replays after the blink");
    flush_layers(&mut returned);
    assert_eq!(
        returned.damage_dealt_this_turn.len(),
        records_before + 1,
        "reach-guard: the replayed edit appended its record"
    );
    assert_eq!(
        damage_history_row(&returned, ruric),
        (false, false, false, true, Zone::Battlefield, new_object),
        "the returned Ruric dealt no damage and keeps hexproof"
    );
}

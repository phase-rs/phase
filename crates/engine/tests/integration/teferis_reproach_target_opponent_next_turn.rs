//! Teferi's Reproach (FRC, Instant, `{2}{W}`; issue #10223), verbatim Oracle text:
//!
//! > Choose target opponent. Until that player's next turn, they gain protection from
//! > everything and their life total can't change. All nonland permanents they control phase
//! > out. (While they're phased out, they're treated as though they don't exist. They phase in
//! > before that player untaps during their next untap step.)
//! > Exile Teferi's Reproach.
//!
//! Every cast drives the production `GameScenario`/`GameRunner` cast pipeline. The target
//! opponent is announced as the spell is put on the stack (CR 115.1, CR 601.2c, CR 115.10a) and
//! checked at resolution (CR 608.2b). The declared player gains protection from everything
//! (CR 702.16b, CR 702.16c, CR 702.16e, CR 702.16j) and their life total can't change (CR 119.5,
//! CR 119.7, CR 119.8) until that player's next turn (CR 611.2a); only their nonland permanents
//! phase out, with attached Auras and Equipment phasing out indirectly (CR 702.26a, CR 702.26b,
//! CR 702.26d, CR 702.26g), and the phasing event waits for an actual untap step (CR 702.26m,
//! CR 502.1). The spell follows its instructions in order and exiles itself (CR 608.2c).
//! Libraries are seeded so draw steps never lose a player the game (CR 704.5b). Fixture cards
//! are loaded through `add_real_card`; only Reproach itself is built from its verbatim Oracle
//! text.

use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::effects::attach::attach_to_with_events;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::static_abilities::{
    player_has_cant_gain_life, player_has_cant_lose_life, player_has_protection_from_everything,
    player_unspent_mana_loss_causes_life_loss,
};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{Duration, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaExpiry, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const TEFERIS_REPROACH: &str = "Choose target opponent. Until that player's next turn, they gain protection from everything and their life total can't change. All nonland permanents they control phase out. (While they're phased out, they're treated as though they don't exist. They phase in before that player untaps during their next untap step.)\nExile Teferi's Reproach.";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration fixture must load")
}

fn add_reproach_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Teferi's Reproach", true, TEFERIS_REPROACH)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id()
}

fn pool(parts: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    let mut units = Vec::new();
    for &(kind, count) in parts {
        for _ in 0..count {
            let source = 9900 + units.len() as u64;
            units.push(ManaUnit::new(kind, ObjectId(source), false, vec![]));
        }
    }
    units
}

fn seed_libraries(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        for _ in 0..12 {
            let _ = scenario.add_card_to_library_top(player, "Filler");
        }
    }
}

/// Announce a cast through the production `CastSpell` action. With exactly one legal target
/// assignment the engine auto-selects it before any target prompt and commits straight to the
/// stack (`Priority`); with two or more assignments it parks at `WaitingFor::TargetSelection`.
fn begin_cast(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("spell castable");
}

/// Read the sole target slot's legal targets from a live `TargetSelection` prompt. Callers must
/// only use this where at least two legal target assignments exist: a unique legal assignment is
/// auto-selected during `CastSpell` and never surfaces `TargetSelection`.
fn single_slot_legal_targets(runner: &GameRunner) -> Vec<TargetRef> {
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => {
            assert_eq!(
                target_slots.len(),
                1,
                "only one target slot is expected, got {target_slots:?}"
            );
            target_slots[0].legal_targets.clone()
        }
        other => panic!(
            "expected TargetSelection for a 2+ legal assignment pool (a sole legal target is \
             auto-selected during CastSpell and never surfaces TargetSelection), got {other:?}"
        ),
    }
}

/// Production single-legal-target auto-selection: the cast skipped `TargetSelection`, committed
/// the spell to the stack with exactly `expected` recorded as its target, and returned to a
/// `Priority` window.
fn assert_auto_selected_spell_on_stack(runner: &GameRunner, spell: ObjectId, expected: TargetRef) {
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "a sole legal target is auto-selected during CastSpell, never prompted: {:?}",
        runner.state().waiting_for
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "an auto-targeted spell commits straight to the stack: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the spell is committed to the stack"
    );
    let entry = &runner.state().stack[0];
    assert_eq!(entry.source_id, spell, "stack entry carries the cast spell");
    assert_eq!(entry.controller, P0, "P0 controls the committed spell");
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "the cast spell is on the stack"
    );
    let targets = &entry
        .ability()
        .expect(
            "committed spell stack entry carries a resolved ability with the auto-selected target",
        )
        .targets;
    assert_eq!(
        targets.len(),
        1,
        "exactly one auto-selected target: {targets:?}"
    );
    assert_eq!(targets[0], expected, "auto-selected target");
}

fn assert_self_exiled_state(runner: &GameRunner, reproach: ObjectId) {
    assert_eq!(
        runner.state().objects[&reproach].zone,
        Zone::Exile,
        "CR 608.2c: Exile Teferi's Reproach resolves after the first chain"
    );
    assert_ne!(
        runner.state().objects[&reproach].zone,
        Zone::Graveyard,
        "Teferi's Reproach is exiled, not put into the graveyard"
    );
    assert!(
        runner.state().stack.is_empty(),
        "resolution leaves the stack empty"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "resolution returns to a priority window, got {:?}",
        runner.state().waiting_for
    );
}

/// Pass priority until `player` holds it, with an empty stack.
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    assert!(
        runner.state().stack.is_empty(),
        "pass_priority_to requires an empty stack"
    );
    for _ in 0..8 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if *holder == player => return,
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            other => panic!("pass_priority_to: unexpected prompt {other:?}"),
        }
    }
    panic!("pass_priority_to: priority never reached {player:?}");
}

/// Production priority passing to `expected`'s next precombat main phase, returning every event the
/// driven actions emitted. Nobody attacks or blocks; any other prompt panics (so a Stasis upkeep
/// poll is never driven through this helper).
fn next_turn_with_events(runner: &mut GameRunner, expected: PlayerId) -> Vec<GameEvent> {
    let from = runner.state().turn_number;
    let mut events = Vec::new();
    for _ in 0..400 {
        {
            let state = runner.state();
            if state.turn_number > from
                && state.active_player == expected
                && state.phase == Phase::PreCombatMain
                && matches!(state.waiting_for, WaitingFor::Priority { .. })
            {
                return events;
            }
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                events.extend(runner.pass_holding_team().expect("pass priority"));
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!(
                "next_turn: unexpected prompt {other:?} in {:?} (turn {})",
                runner.state().phase,
                runner.state().turn_number
            ),
        }
    }
    panic!("next_turn: {expected:?}'s precombat main never arrived");
}

/// Production priority passing to `expected`'s next precombat main phase. Nobody attacks or
/// blocks; any other prompt panics (so a Stasis upkeep poll is never driven through this helper).
fn next_turn(runner: &mut GameRunner, expected: PlayerId) {
    let _ = next_turn_with_events(runner, expected);
}

/// Drive the game until `payer` is polled by an unless-payment prompt (e.g. Stasis's upkeep).
fn advance_to_unless_payment(runner: &mut GameRunner, payer: PlayerId) {
    for _ in 0..400 {
        match runner.state().waiting_for.clone() {
            WaitingFor::UnlessPayment { player, .. } => {
                assert_eq!(
                    player, payer,
                    "the unless-payment poll must belong to {payer:?}"
                );
                return;
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!(
                "advance_to_unless_payment: unexpected prompt {other:?} in {:?} (turn {})",
                runner.state().phase,
                runner.state().turn_number
            ),
        }
    }
    panic!("advance_to_unless_payment: {payer:?}'s unless-payment prompt never arrived");
}

/// Pass through the rest of the combat phase with no blockers declared and deal combat damage.
fn finish_combat_without_blocks(runner: &mut GameRunner) -> Outcome {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
                break;
            }
            WaitingFor::Priority { .. }
                if matches!(
                    runner.state().phase,
                    Phase::DeclareBlockers
                        | Phase::CombatDamage
                        | Phase::EndCombat
                        | Phase::PostCombatMain
                ) =>
            {
                break;
            }
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass priority");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order triggers");
            }
            other => {
                panic!("finish_combat_without_blocks: expected a combat window, got {other:?}")
            }
        }
    }
    runner.combat_damage()
}

fn assert_shielded(runner: &GameRunner, player: PlayerId) {
    let state = runner.state();
    assert!(
        player_has_protection_from_everything(state, player),
        "CR 702.16j: {player:?} has protection from everything"
    );
    assert!(
        player_has_cant_gain_life(state, player),
        "CR 119.7: {player:?} can't gain life"
    );
    assert!(
        player_has_cant_lose_life(state, player),
        "CR 119.8: {player:?} can't lose life"
    );
}

fn assert_unshielded(runner: &GameRunner, player: PlayerId) {
    let state = runner.state();
    assert!(
        !player_has_protection_from_everything(state, player),
        "{player:?} must not have protection from everything"
    );
    assert!(
        !player_has_cant_gain_life(state, player),
        "{player:?} must not be barred from gaining life"
    );
    assert!(
        !player_has_cant_lose_life(state, player),
        "{player:?} must not be barred from losing life"
    );
}

fn assert_resolved(outcome: &Outcome) {
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "resolution must finish at Priority, got {:?} with stack size {}",
        outcome.final_waiting_for(),
        outcome.stack_size()
    );
    assert_eq!(
        outcome.stack_size(),
        0,
        "resolution must leave the stack empty"
    );
}

fn assert_self_exiled(outcome: &Outcome, reproach: ObjectId) {
    assert_resolved(outcome);
    assert_eq!(
        outcome.zone_of(reproach),
        Zone::Exile,
        "CR 608.2c: Exile Teferi's Reproach resolves after the first chain"
    );
    assert_ne!(
        outcome.zone_of(reproach),
        Zone::Graveyard,
        "Teferi's Reproach is exiled, not put into the graveyard"
    );
}

fn is_phased_out(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].is_phased_out()
}

/// R1 (2-player): "Choose target opponent" has exactly one legal target, P1, so production
/// auto-selects it during `CastSpell` with no `TargetSelection` prompt; resolution shields P1
/// alone, phases out only P1's creature, and exiles Reproach.
#[test]
fn reproach_two_player_targets_only_the_opponent_and_applies_to_that_player_alone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let p0_creature = scenario.add_vanilla(P0, 2, 2);
    let p0_land = scenario.add_basic_land(P0, ManaColor::White);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Colorless, 2)]));
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    assert_eq!(runner.state().objects[&p1_creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p1_land].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p0_creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p0_land].zone, Zone::Battlefield);
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    assert!(!is_phased_out(&runner, p1_creature));

    // CR 115.1 + CR 601.2c: P1 is the only legal "target opponent", auto-selected before any
    // target prompt and committed to the stack with that exact target.
    begin_cast(&mut runner, reproach);
    assert_auto_selected_spell_on_stack(&runner, reproach, TargetRef::Player(P1));
    runner.advance_until_stack_empty();

    // CR 608.2c: the first chain applies, then Exile Teferi's Reproach resolves.
    assert_self_exiled_state(&runner, reproach);
    assert_shielded(&runner, P1);
    assert!(
        is_phased_out(&runner, p1_creature),
        "CR 702.26b: P1's creature phases out"
    );
    assert!(
        !is_phased_out(&runner, p1_land),
        "P1's land is not a nonland permanent and stays phased in"
    );
    assert!(
        !is_phased_out(&runner, p0_creature),
        "P0's creature is outside P1's controlled permanents"
    );
    assert!(
        !is_phased_out(&runner, p0_land),
        "P0's land stays phased in"
    );
    assert_unshielded(&runner, P0);
}

/// R1 (3-player control): two legal opponents suppress auto-selection, so the prompt pool must
/// be exactly P1/P2 (never the caster P0 or any object); choosing P1 leaves P0 and P2 untouched.
#[test]
fn reproach_three_player_target_selection_offers_only_opponents_and_leaves_the_other_opponent_untouched(
) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Colorless, 2)]));
    let p0_creature = scenario.add_vanilla(P0, 2, 2);
    let p0_land = scenario.add_basic_land(P0, ManaColor::White);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    let p2_creature = scenario.add_vanilla(P2, 2, 2);
    let p2_land = scenario.add_basic_land(P2, ManaColor::White);
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    assert_eq!(runner.state().active_player, P0, "P0 is the active player");
    begin_cast(&mut runner, reproach);
    let legal = single_slot_legal_targets(&runner);
    assert_eq!(
        legal.len(),
        2,
        "only the two opponents are legal targets: {legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Player(P1)),
        "P1 is a legal opponent: {legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Player(P2)),
        "P2 is a legal opponent: {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Player(P0)),
        "CR 115.1: the caster is not its own opponent: {legal:?}"
    );
    assert!(
        !legal
            .iter()
            .any(|target| matches!(target, TargetRef::Object(_))),
        "CR 115.1: 'target opponent' offers only players, not objects: {legal:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the inspected cast");
    assert_eq!(
        runner.state().objects[&reproach].zone,
        Zone::Hand,
        "cancelling the inspected cast returns Reproach to hand"
    );

    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert!(
        is_phased_out(&runner, p1_creature),
        "P1's creature phases out"
    );
    assert!(
        !is_phased_out(&runner, p1_land),
        "P1's land stays phased in"
    );
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P2);
    assert!(!is_phased_out(&runner, p0_creature));
    assert!(!is_phased_out(&runner, p0_land));
    assert!(
        !is_phased_out(&runner, p2_creature),
        "the untargeted opponent's creature stays phased in"
    );
    assert!(!is_phased_out(&runner, p2_land));
}

/// R2: protection from everything blocks targeting, player-Aura attachment, and damage while
/// leaving attacks legal and combat damage prevented; everything lapses at P1's next turn.
#[test]
fn reproach_protection_blocks_targeting_auras_and_damage_until_the_targets_next_turn() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let p0_creature = scenario.add_vanilla(P0, 2, 2);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let reproach = add_reproach_in_hand(&mut scenario);
    let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let flame_rift = scenario.add_real_card(P0, "Flame Rift", Zone::Hand, db);
    let curse_a = scenario.add_real_card(P0, "Curse of Death's Hold", Zone::Hand, db);
    let curse_b = scenario.add_real_card(P0, "Curse of Death's Hold", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    assert!(!is_phased_out(&runner, p1_creature));

    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert!(
        is_phased_out(&runner, p1_creature),
        "P1's creature phases out"
    );
    assert!(!is_phased_out(&runner, p0_creature));
    assert_unshielded(&runner, P0);

    // Two legal targets remain for Lightning Bolt while P1 is protected: P0 and P0's creature
    // (P0's reach guard), while P1 and P1's phased-out creature are excluded.
    begin_cast(&mut runner, bolt);
    let legal = single_slot_legal_targets(&runner);
    assert!(
        legal.contains(&TargetRef::Player(P0)),
        "reach guard: unprotected P0 is a legal Bolt target: {legal:?}"
    );
    assert!(
        legal.contains(&TargetRef::Object(p0_creature)),
        "reach guard: P0's creature is a legal Bolt target: {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Player(P1)),
        "CR 702.16b + CR 702.16j: protected P1 can't be targeted: {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(p1_creature)),
        "CR 702.26b: P1's phased-out creature is treated as though it doesn't exist: {legal:?}"
    );
    runner
        .act(GameAction::CancelCast)
        .expect("cancel the inspected Bolt cast");
    assert_eq!(
        runner.state().objects[&bolt].zone,
        Zone::Hand,
        "cancelling returns Lightning Bolt to hand"
    );

    // Curse of Death's Hold ("Enchant player") has only P0 as a legal player while P1 has
    // protection from everything, so production auto-selects P0 and commits to the stack.
    begin_cast(&mut runner, curse_a);
    assert_auto_selected_spell_on_stack(&runner, curse_a, TargetRef::Player(P0));
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&curse_a].zone,
        Zone::Battlefield,
        "Curse of Death's Hold resolved onto the battlefield"
    );
    assert_eq!(runner.state().objects[&curse_a].controller, P0);
    assert_eq!(
        runner.state().objects[&curse_a].attached_to,
        Some(AttachTarget::Player(P0)),
        "CR 702.16c + CR 702.16j: the Aura attaches to the sole legal player P0"
    );
    assert_ne!(
        runner.state().objects[&curse_a].attached_to,
        Some(AttachTarget::Player(P1)),
        "the Aura is never attached to protected P1"
    );
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);

    // Flame Rift: P0 takes 4 (reach guard: the spell resolved and dealt damage); P1 takes 0
    // because all damage to protected P1 is prevented.
    let outcome = runner.cast(flame_rift).resolve();
    assert_resolved(&outcome);
    outcome.assert_life_delta(P0, -4);
    outcome.assert_life_delta(P1, 0);
    assert_eq!(
        outcome.zone_of(flame_rift),
        Zone::Graveyard,
        "reach guard: Flame Rift resolved"
    );
    assert_shielded(&runner, P1);

    // CR 611.2a: the protection and life lock end as P1's next turn begins; P1's creature phases
    // in during P1's untap step.
    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P1);
    assert!(
        !is_phased_out(&runner, p1_creature),
        "CR 502.1: P1's creature phases in during P1's untap step"
    );
    next_turn(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_unshielded(&runner, P1);

    // After expiry both P0 and P1 are legal Bolt and Curse targets; the declared target P1 is
    // chosen through the real TargetSelection prompt.
    let outcome = runner.cast(bolt).target_player(P1).resolve();
    assert_resolved(&outcome);
    outcome.assert_life_delta(P1, -3);
    assert_eq!(
        outcome.zone_of(bolt),
        Zone::Graveyard,
        "reach guard: Bolt resolved after expiry"
    );
    let outcome = runner.cast(curse_b).target_player(P1).resolve();
    assert_resolved(&outcome);
    assert_eq!(outcome.zone_of(curse_b), Zone::Battlefield);
    assert_eq!(outcome.state().objects[&curse_b].controller, P0);
    assert_eq!(
        outcome.state().objects[&curse_b].attached_to,
        Some(AttachTarget::Player(P1)),
        "after expiry the declared target P1 is legal and the Aura attaches to P1"
    );
}

/// R2 (combat): a protected player stays attackable (CR 702.16j), combat damage is prevented,
/// and after expiry the same attack deals damage (positive control).
#[test]
fn reproach_protected_player_stays_attackable_and_combat_damage_is_prevented() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let attacker = scenario.add_vanilla(P0, 2, 2);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    pass_priority_to(&mut runner, P0);
    assert_eq!(
        runner.state().active_player,
        P1,
        "P0 casts the instant during P1's turn"
    );
    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert_eq!(runner.state().active_player, P1);

    // Before P1's next turn, the shield is still active on P0's turn.
    next_turn(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_shielded(&runner, P1);

    runner.advance_to_combat();
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attack_targets,
            ..
        } => {
            assert_eq!(*player, P0, "P0 declares attackers");
            assert!(
                valid_attack_targets.contains(&AttackTarget::Player(P1)),
                "CR 702.16j: attacking a player with protection from everything is legal: \
                 {valid_attack_targets:?}"
            );
        }
        other => panic!("expected DeclareAttackers, got {other:?}"),
    }
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("CR 702.16j: the attack declaration on protected P1 is accepted");
    finish_combat_without_blocks(&mut runner);
    assert_eq!(
        runner.state().objects[&attacker].zone,
        Zone::Battlefield,
        "the attacker survives combat"
    );
    assert_eq!(
        runner.life(P1),
        20,
        "CR 702.16j + CR 702.16e: combat damage to protected P1 is prevented"
    );

    // CR 611.2a: P1's next turn expires the protection; the same attack now deals its 2 damage.
    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_unshielded(&runner, P1);
    next_turn(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    runner.advance_to_combat();
    match &runner.state().waiting_for {
        WaitingFor::DeclareAttackers {
            player,
            valid_attack_targets,
            ..
        } => {
            assert_eq!(*player, P0, "P0 declares attackers");
            assert!(
                valid_attack_targets.contains(&AttackTarget::Player(P1)),
                "P1 is attackable after expiry: {valid_attack_targets:?}"
            );
        }
        other => panic!("expected DeclareAttackers, got {other:?}"),
    }
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the post-expiry attack is accepted");
    finish_combat_without_blocks(&mut runner);
    assert_eq!(
        runner.life(P1),
        18,
        "after expiry the 2/2's combat damage is dealt"
    );
}

/// R3 (loss): the life lock blocks Blood Tithe's loss for P1 while P0 (unlocked) loses nothing
/// because P1 lost no life; the tithe still resolves, and P0's flags stay false.
#[test]
fn reproach_life_lock_blocks_loss_while_blood_tithe_resolves() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    scenario.with_mana_pool(
        P0,
        pool(&[
            (ManaType::White, 1),
            (ManaType::Black, 1),
            (ManaType::Colorless, 5),
        ]),
    );
    let reproach = add_reproach_in_hand(&mut scenario);
    let tithe = scenario.add_real_card(P0, "Blood Tithe", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_eq!(runner.state().objects[&p1_creature].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&p1_land].zone, Zone::Battlefield);
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);

    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);
    assert!(is_phased_out(&runner, p1_creature));
    assert!(!is_phased_out(&runner, p1_land));

    let outcome = runner.cast(tithe).resolve();
    assert_resolved(&outcome);
    assert_eq!(
        outcome.zone_of(tithe),
        Zone::Graveyard,
        "reach guard: Blood Tithe resolved despite the life lock (CR 119.8)"
    );
    outcome.assert_life_delta(P0, 0);
    outcome.assert_life_delta(P1, 0);
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.life(P0), 20);
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);
}

/// R3 (gain + expiry): while P1's life total can't change, P1's Blood Tithe resolves and P0
/// loses 3 (P0 is not locked) while P1 gains 0 (CR 119.7); after expiry the next tithe works.
#[test]
fn reproach_life_lock_blocks_gain_while_blood_tithe_resolves_and_expires_on_the_targets_next_turn()
{
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::White);
    }
    let p1_swamps: Vec<ObjectId> = (0..4)
        .map(|_| scenario.add_basic_land(P1, ManaColor::Black))
        .collect();
    let reproach = add_reproach_in_hand(&mut scenario);
    let tithe_a = scenario.add_real_card(P1, "Blood Tithe", Zone::Hand, db);
    let tithe_b = scenario.add_real_card(P1, "Blood Tithe", Zone::Hand, db);
    let mut runner = scenario.build();

    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    pass_priority_to(&mut runner, P0);
    assert_eq!(
        runner.state().active_player,
        P1,
        "P0 casts the instant during P1's turn"
    );

    let cast_turn = runner.state().turn_number;
    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);
    assert_eq!(runner.state().active_player, P1);
    for swamp in &p1_swamps {
        assert!(
            !is_phased_out(&runner, *swamp),
            "CR 702.26b: P1's Swamps are lands and stay phased in"
        );
    }

    pass_priority_to(&mut runner, P1);
    let outcome = runner.cast(tithe_a).resolve();
    assert_resolved(&outcome);
    assert_eq!(
        outcome.zone_of(tithe_a),
        Zone::Graveyard,
        "reach guard: Blood Tithe resolved despite the life lock"
    );
    outcome.assert_life_delta(P0, -3);
    outcome.assert_life_delta(P1, 0);
    assert_shielded(&runner, P1);

    // CR 611.2a: the lock ends as P1's next turn begins (after P0's intervening turn).
    next_turn(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert!(
        runner.state().turn_number > cast_turn,
        "P1's next turn has begun"
    );
    assert_unshielded(&runner, P1);

    let outcome = runner.cast(tithe_b).resolve();
    assert_resolved(&outcome);
    assert_eq!(
        outcome.zone_of(tithe_b),
        Zone::Graveyard,
        "reach guard: the second Blood Tithe resolved"
    );
    outcome.assert_life_delta(P0, -3);
    outcome.assert_life_delta(P1, 3);
    assert_unshielded(&runner, P1);
}

/// R4: only P1's nonland permanents phase out; P0-controlled Flight and Bonesplitter attached
/// to the P1 host phase out indirectly with it and return still attached; the tapped host
/// phases in before untapping on P1's next turn.
#[test]
fn reproach_phases_out_only_target_nonlands_and_returns_p0_attachments_with_the_host() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    scenario.with_mana_pool(
        P0,
        pool(&[
            (ManaType::Blue, 1),
            (ManaType::White, 1),
            (ManaType::Colorless, 2),
        ]),
    );
    let host = scenario.add_vanilla(P1, 2, 2);
    let second_nonland = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    let bystander = scenario.add_vanilla(P0, 2, 2);
    let p0_land = scenario.add_basic_land(P0, ManaColor::White);
    let flight = scenario.add_real_card(P0, "Flight", Zone::Hand, db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Battlefield, db);
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    // Setup guard: Flight resolves attached to the P1 host.
    let outcome = runner.cast(flight).target_object(host).resolve();
    assert_resolved(&outcome);
    assert_eq!(outcome.zone_of(flight), Zone::Battlefield);
    assert_eq!(runner.state().objects[&flight].controller, P0);
    assert_eq!(
        runner.state().objects[&flight].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert!(runner.state().objects[&host].attachments.contains(&flight));

    // Setup guard: Bonesplitter attaches to the same P1 host.
    let mut attach_events = Vec::new();
    assert!(
        attach_to_with_events(runner.state_mut(), bonesplitter, host, &mut attach_events),
        "reach guard: Bonesplitter attaches to the host"
    );
    assert_eq!(
        runner.state().objects[&bonesplitter].zone,
        Zone::Battlefield
    );
    assert_eq!(runner.state().objects[&bonesplitter].controller, P0);
    assert_eq!(
        runner.state().objects[&bonesplitter].attached_to,
        Some(AttachTarget::Object(host))
    );
    assert!(runner.state().objects[&host]
        .attachments
        .contains(&bonesplitter));
    for id in [
        host,
        second_nonland,
        p1_land,
        bystander,
        p0_land,
        flight,
        bonesplitter,
    ] {
        assert!(
            !is_phased_out(&runner, id),
            "setup guard: {id:?} starts phased in"
        );
    }
    runner
        .state_mut()
        .objects
        .get_mut(&host)
        .expect("the P1 host is on the battlefield")
        .tapped = true;
    assert!(runner.state().objects[&host].tapped);

    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);

    assert!(
        is_phased_out(&runner, host),
        "CR 702.26b: P1's host is phased out"
    );
    assert!(
        runner.state().objects[&host].tapped,
        "CR 702.26d: phasing does not tap or untap the host"
    );
    assert!(is_phased_out(&runner, second_nonland));
    assert!(
        !is_phased_out(&runner, p1_land),
        "CR 115.10a: the untargeted mass clause phases out only nonland permanents"
    );
    assert!(
        !is_phased_out(&runner, bystander),
        "P0's creature is outside P1's controlled permanents"
    );
    assert!(!is_phased_out(&runner, p0_land));
    for attachment in [flight, bonesplitter] {
        assert!(
            is_phased_out(&runner, attachment),
            "CR 702.26g: an Aura or Equipment attached to a phasing permanent phases out indirectly"
        );
        assert_eq!(
            runner.state().objects[&attachment].zone,
            Zone::Battlefield,
            "CR 702.26d: phasing out is not a zone change"
        );
        assert_eq!(
            runner.state().objects[&attachment].controller,
            P0,
            "CR 702.26d: phasing out is not a control change"
        );
        assert_eq!(
            runner.state().objects[&attachment].attached_to,
            Some(AttachTarget::Object(host)),
            "CR 702.26g: the attachment link persists while phased out"
        );
        assert!(runner.state().objects[&host]
            .attachments
            .contains(&attachment));
    }

    // CR 702.26a + CR 502.1: at P1's next untap step the host phases in before untapping, and
    // both P0-controlled attachments phase in with it still attached (CR 702.26g).
    let before_turn = runner.state().turn_number;
    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert!(
        runner.state().turn_number > before_turn,
        "P1's next turn has begun"
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P1);
    assert!(
        !is_phased_out(&runner, host),
        "CR 702.26a: the host phases in at P1's untap step"
    );
    assert!(
        !runner.state().objects[&host].tapped,
        "CR 702.26a: the phased-in host untaps in P1's untap step"
    );
    assert!(!is_phased_out(&runner, second_nonland));
    assert!(!is_phased_out(&runner, p1_land));
    for attachment in [flight, bonesplitter] {
        assert!(
            !is_phased_out(&runner, attachment),
            "CR 702.26g: the indirectly phased-out attachment phases in with its host"
        );
        assert_eq!(runner.state().objects[&attachment].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&attachment].controller, P0);
        assert_eq!(
            runner.state().objects[&attachment].attached_to,
            Some(AttachTarget::Object(host))
        );
        assert!(runner.state().objects[&host]
            .attachments
            .contains(&attachment));
    }
    assert!(!is_phased_out(&runner, bystander));
    assert!(!is_phased_out(&runner, p0_land));
}

/// R5 (3-player): the duration is keyed to the targeted opponent's next turn, surviving the
/// intervening opponent's turn and expiring at the target's own next turn.
#[test]
fn reproach_three_player_duration_survives_intervening_turn_and_expires_at_targets_turn() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1, P2]);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Colorless, 2)]));
    let p0_creature = scenario.add_vanilla(P0, 2, 2);
    let p0_land = scenario.add_basic_land(P0, ManaColor::White);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    let p2_creature = scenario.add_vanilla(P2, 2, 2);
    let p2_land = scenario.add_basic_land(P2, ManaColor::White);
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    let cast_turn = runner.state().turn_number;
    let outcome = runner.cast(reproach).target_player(P2).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P2);
    assert!(is_phased_out(&runner, p2_creature));
    assert!(!is_phased_out(&runner, p2_land));
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    assert!(!is_phased_out(&runner, p0_creature));
    assert!(!is_phased_out(&runner, p0_land));
    assert!(!is_phased_out(&runner, p1_creature));
    assert!(!is_phased_out(&runner, p1_land));

    // The intervening P1 turn does not retire the target-scoped window.
    next_turn(&mut runner, P1);
    assert!(
        runner.state().turn_number > cast_turn,
        "P1's intervening turn began"
    );
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_shielded(&runner, P2);
    assert!(
        is_phased_out(&runner, p2_creature),
        "P1's untap step does not phase in P2's creature"
    );
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);

    // CR 611.2a: at P2's next turn start the protection and life lock end, and P2's untap step
    // phases in P2's creature (CR 502.1).
    next_turn(&mut runner, P2);
    assert_eq!(runner.state().active_player, P2);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P2);
    assert!(
        !is_phased_out(&runner, p2_creature),
        "P2's phased-out creature phases in during P2's untap step"
    );
    assert!(!is_phased_out(&runner, p2_land));
}

/// R5 (skipped untap, Stasis): a skipped untap step still ends the protection and life lock at
/// the target's turn start (CR 611.2a) while phasing waits for the next actual untap step
/// (CR 702.26m); after Stasis is sacrificed, the next turn phases in and untaps the creature.
#[test]
fn reproach_skipped_untap_ends_protection_and_life_lock_but_phases_in_at_next_actual_untap() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    scenario.with_mana_pool(P0, pool(&[(ManaType::White, 1), (ManaType::Colorless, 2)]));
    let stasis = scenario.add_real_card(P0, "Stasis", Zone::Battlefield, db);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    let reproach = add_reproach_in_hand(&mut scenario);
    let mut runner = scenario.build();

    runner
        .state_mut()
        .objects
        .get_mut(&p1_creature)
        .expect("the P1 creature is on the battlefield")
        .tapped = true;
    assert!(runner.state().objects[&p1_creature].tapped);
    assert_eq!(runner.state().objects[&stasis].zone, Zone::Battlefield);
    assert!(!is_phased_out(&runner, stasis));
    assert!(!is_phased_out(&runner, p1_creature));

    let outcome = runner.cast(reproach).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach);
    assert_shielded(&runner, P1);
    assert!(is_phased_out(&runner, p1_creature));
    assert!(
        runner.state().objects[&p1_creature].tapped,
        "CR 702.26d: phasing out does not change tapped status"
    );
    assert!(!is_phased_out(&runner, p1_land));
    assert_eq!(
        runner.state().objects[&stasis].zone,
        Zone::Battlefield,
        "P0's Stasis stays on the battlefield"
    );
    assert!(
        !is_phased_out(&runner, stasis),
        "P0-controlled Stasis is outside P1's nonland permanent set"
    );

    let cast_turn = runner.state().turn_number;
    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().turn_number > cast_turn, "P1's turn began");
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P1);
    assert!(
        is_phased_out(&runner, p1_creature),
        "CR 702.26m: the skipped untap step means the phasing event does not occur"
    );
    assert!(
        runner.state().objects[&p1_creature].tapped,
        "the skipped untap step leaves the creature tapped"
    );
    assert!(!is_phased_out(&runner, p1_land));
    assert_eq!(runner.state().objects[&stasis].zone, Zone::Battlefield);
    assert!(!is_phased_out(&runner, stasis));

    advance_to_unless_payment(&mut runner, P0);
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::UnlessPayment { player, .. } if *player == P0
        ),
        "expected P0's Stasis unless-payment prompt, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::Upkeep);
    runner
        .act(GameAction::PayUnlessCost { pay: false })
        .expect("decline Stasis's upkeep payment");
    assert_eq!(
        runner.state().objects[&stasis].zone,
        Zone::Graveyard,
        "CR 118.12: declining the unless payment sacrifices Stasis"
    );

    next_turn(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_unshielded(&runner, P1);
    assert!(
        !is_phased_out(&runner, p1_creature),
        "CR 702.26a: the creature phases in at the next actual untap step"
    );
    assert!(
        !runner.state().objects[&p1_creature].tapped,
        "CR 702.26a: the phased-in creature untaps during the untap step"
    );
    assert!(!is_phased_out(&runner, p1_land));
    assert_eq!(
        runner.state().objects[&stasis].zone,
        Zone::Graveyard,
        "Stasis remains in the graveyard"
    );
}

/// F1 regression (two-player): a controller-scoped "until your next turn" life lock must
/// survive the outgoing cleanup step's mana drain. P0 controls Yurlok of Scorch Thrash
/// ("A player losing unspent mana causes that player to lose that much life."); P1 controls Birgi, God of
/// Storytelling, whose cast trigger adds {R} with until-end-of-turn retention. P1 casts Teferi's
/// Protection on P0's turn, so P1 holds that unspent {R} and has a life lock until P1's next turn.
/// The {R} empties as P0's cleanup step ends (CR 500.5), while the life lock must still be active
/// (CR 611.2a) so P1 loses 0 life (CR 119.8); the lock retires only once the drain has completed
/// and is gone in P1's turn.
#[test]
fn protection_life_lock_survives_cleanup_mana_drain_against_yurlok() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let yurlok = scenario.add_real_card(P0, "Yurlok of Scorch Thrash", Zone::Battlefield, db);
    let birgi = scenario.add_real_card(P1, "Birgi, God of Storytelling", Zone::Battlefield, db);
    let protection = scenario.add_real_card(P1, "Teferi's Protection", Zone::Hand, db);
    scenario.with_mana_pool(P1, pool(&[(ManaType::White, 1), (ManaType::Colorless, 2)]));
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&yurlok].zone,
        Zone::Battlefield,
        "reach guard: P0 controls Yurlok"
    );
    assert_eq!(
        runner.state().objects[&birgi].zone,
        Zone::Battlefield,
        "reach guard: P1 controls Birgi"
    );
    assert_eq!(
        runner.state().objects[&protection].zone,
        Zone::Hand,
        "reach guard: P1 holds Teferi's Protection"
    );
    assert!(
        player_unspent_mana_loss_causes_life_loss(runner.state(), P1),
        "reach guard: Yurlok's static makes P1 lose life for unspent mana"
    );
    assert_unshielded(&runner, P1);
    let p1_life_before = runner.life(P1);

    // P1 casts Teferi's Protection on P0's turn. Birgi's cast trigger adds {R}
    // with until-end-of-turn retention, then Protection installs the life lock
    // and protection and phases out P1's permanents (including Birgi).
    pass_priority_to(&mut runner, P1);
    runner.cast(protection).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&protection].zone,
        Zone::Exile,
        "reach guard: Teferi's Protection resolved and exiled itself"
    );
    assert!(
        runner.state().objects[&birgi].is_phased_out(),
        "reach guard: Teferi's Protection phased out P1's Birgi"
    );
    assert_shielded(&runner, P1);
    assert!(
        player_unspent_mana_loss_causes_life_loss(runner.state(), P1),
        "reach guard: Yurlok still observes P1's unspent-mana loss"
    );
    let red_expiries: Vec<_> = runner.state().players[P1.0 as usize]
        .mana_pool
        .units()
        .filter(|unit| unit.color == ManaType::Red)
        .map(|unit| unit.expiry)
        .collect();
    assert_eq!(
        red_expiries,
        vec![Some(ManaExpiry::EndOfTurn)],
        "reach guard: Birgi's cast trigger added exactly one retained {{R}} to P1's pool"
    );
    assert_eq!(runner.life(P1), p1_life_before);

    // Cross P0's cleanup step into P1's turn through production actions.
    let cast_turn = runner.state().turn_number;
    let boundary_events = next_turn_with_events(&mut runner, P1);
    assert_eq!(
        runner.state().active_player,
        P1,
        "reach guard: P1's turn began"
    );
    assert!(
        runner.state().turn_number > cast_turn,
        "reach guard: the turn number advanced past P0's turn"
    );
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_eq!(
        runner.state().players[P1.0 as usize].mana_pool.total(),
        0,
        "reach guard: P1's unspent {{R}} emptied as P0's cleanup step ended"
    );
    assert_eq!(
        boundary_events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::ManaPoolEmptied {
                    player_id,
                    color: ManaType::Red,
                    ..
                } if *player_id == P1
            ))
            .count(),
        1,
        "reach guard: the cleanup-boundary mana drain emitted P1's {{R}} empty event: \
         {boundary_events:?}"
    );
    assert_eq!(
        runner.life(P1),
        p1_life_before,
        "CR 500.5 + CR 611.2a + CR 119.8: Teferi's Protection's life lock must still apply while \
         P1's unspent mana empties at the end of P0's cleanup step, so Yurlok's loss changes no life"
    );
    assert_unshielded(&runner, P1);
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .all(|effect| !matches!(effect.duration, Duration::UntilNextTurnOf { .. })),
        "CR 611.2a: P1's until-next-turn effects retired once the cleanup drain completed"
    );
}

/// R6 (SHAPE): the parser lowers Teferi's Reproach to two spell/exile abilities with no printed
/// life-lock statics and zero parse warnings. This is the revert-failing AST guard against the
/// old parse (one ability, two printed statics, and a `Duration_NextTurn` warning).
#[test]
fn reproach_parses_without_printed_life_lock_statics() {
    let parsed = parse_oracle_text(
        TEFERIS_REPROACH,
        "Teferi's Reproach",
        &[],
        &["Instant".to_string()],
        &[],
    );
    assert!(
        parsed.parse_warnings.is_empty(),
        "Teferi's Reproach must parse with zero warnings: {:?}",
        parsed.parse_warnings
    );
    assert!(
        parsed.statics.is_empty(),
        "no printed CantGainLife/CantLoseLife statics: {:?}",
        parsed.statics
    );
    assert!(parsed.triggers.is_empty(), "{:?}", parsed.triggers);
    assert!(parsed.replacements.is_empty(), "{:?}", parsed.replacements);
    assert_eq!(
        parsed.abilities.len(),
        2,
        "declaring + effect chain and self-exile ability: {parsed:#?}"
    );

    let declaring = &parsed.abilities[0];
    assert!(
        matches!(&*declaring.effect, Effect::TargetOnly { .. }),
        "the first ability must be the declaring TargetOnly root: {:?}",
        declaring.effect
    );
    assert!(
        declaring.declares_chosen_group.is_some(),
        "the target-opponent declaration must tag its chosen group"
    );
    let self_exile = &parsed.abilities[1];
    assert!(
        matches!(
            &*self_exile.effect,
            Effect::ChangeZone {
                destination: Zone::Exile,
                ..
            }
        ),
        "the second ability must be the self-exile ChangeZone: {:?}",
        self_exile.effect
    );
}

/// R6 (runtime) + R7: Reproach sitting in hand or library installs no global life lock and
/// phases nothing out; Blood Tithe still moves life normally and the hand copy then casts,
/// shields P1, and exiles itself.
#[test]
fn reproach_in_hand_and_library_does_not_interfere_with_life_or_phase_out() {
    let db = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    seed_libraries(&mut scenario, &[P0, P1]);
    let p1_creature = scenario.add_vanilla(P1, 2, 2);
    let p1_land = scenario.add_basic_land(P1, ManaColor::White);
    scenario.with_mana_pool(
        P0,
        pool(&[
            (ManaType::White, 1),
            (ManaType::Black, 1),
            (ManaType::Colorless, 5),
        ]),
    );
    let reproach_in_hand = add_reproach_in_hand(&mut scenario);
    let reproach_in_library = scenario
        .add_spell_to_library_top(P0, "Teferi's Reproach", true)
        .from_oracle_text(TEFERIS_REPROACH)
        .id();
    let tithe = scenario.add_real_card(P0, "Blood Tithe", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&reproach_in_hand].zone,
        Zone::Hand,
        "pre-cast guard: Reproach A is in hand"
    );
    assert_eq!(
        runner.state().objects[&reproach_in_library].zone,
        Zone::Library,
        "pre-cast guard: Reproach B is on top of the library"
    );
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    assert!(!is_phased_out(&runner, p1_creature));

    let outcome = runner.cast(tithe).resolve();
    assert_resolved(&outcome);
    assert_eq!(
        outcome.zone_of(tithe),
        Zone::Graveyard,
        "reach guard: Blood Tithe resolved"
    );
    outcome.assert_life_delta(P0, 3);
    outcome.assert_life_delta(P1, -3);
    assert_unshielded(&runner, P0);
    assert_unshielded(&runner, P1);
    assert!(!is_phased_out(&runner, p1_creature));
    assert_eq!(
        runner.state().objects[&reproach_in_hand].zone,
        Zone::Hand,
        "Reproach A is still in hand after the tithe"
    );
    assert_eq!(
        runner.state().objects[&reproach_in_library].zone,
        Zone::Library,
        "Reproach B is still in the library after the tithe"
    );

    // Note: runtime non-interference alone cannot catch the old printed-static parse because
    // card statics only function on the battlefield (CR 113.6, CR 604.2); the revert-failing
    // guard for that parse is `reproach_parses_without_printed_life_lock_statics` above.
    let outcome = runner.cast(reproach_in_hand).target_player(P1).resolve();
    assert_self_exiled(&outcome, reproach_in_hand);
    assert_shielded(&runner, P1);
    assert_unshielded(&runner, P0);
    assert!(is_phased_out(&runner, p1_creature));
    assert!(!is_phased_out(&runner, p1_land));
    assert_eq!(
        runner.state().objects[&reproach_in_library].zone,
        Zone::Library,
        "the library copy of Reproach is never cast or exiled"
    );
}

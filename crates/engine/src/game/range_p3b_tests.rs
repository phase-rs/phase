//! Tests for ROI P3b: CR 801.7/7a, 801.8, 801.9, 801.12, 801.13a/b, 801.14,
//! 801.16, 801.18 (Planechase exempt), and ingress gate admission.

use std::collections::{BTreeMap, HashSet};

use crate::game::effects::attach;
use crate::game::elimination;
use crate::game::engine;
use crate::game::game_object::AttachTarget;
use crate::game::planechase;
use crate::game::range;
use crate::game::replacement::{self, ReplacementResult};
use crate::game::sba;
use crate::game::scenario::{GameRunner, GameScenario};
use crate::types::ability::{
    DamageRedirectTarget, DamageTargetFilter, DamageTargetPlayerScope, Effect, PlayerFilter,
    PreventionAmount, QuantityExpr, RedirectionLifetime, ReplacementDefinition, ReplacementMode,
    ResolvedAbility, ShieldKind, TargetFilter, TargetRef, TypedFilter,
};
use crate::types::card_type::{CoreType, Supertype};
use crate::types::events::GameEvent;
use crate::types::format::{FormatConfig, RangeOfInfluenceConfig};
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::keywords::Keyword;
use crate::types::phase::Phase;
use crate::types::player::PlayerId;
use crate::types::proposed_event::ProposedEvent;
use crate::types::zones::Zone;
use crate::types::ReplacementEvent;

fn p(id: u8) -> PlayerId {
    PlayerId(id)
}

fn n_seat_limited(
    player_count: u8,
    default_range: u8,
    player_overrides: BTreeMap<PlayerId, u8>,
) -> GameScenario {
    let mut config = FormatConfig::standard();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range,
        player_overrides,
    }));
    GameScenario::new_with_format(config, player_count, 42)
}

fn six_seat_range_one() -> GameScenario {
    n_seat_limited(6, 1, BTreeMap::new())
}

fn begin_limited(runner: &mut GameRunner) {
    engine::start_game_skip_mulligan(runner.state_mut());
    let state = runner.state_mut();
    state.phase = Phase::PreCombatMain;
    state.active_player = p(0);
    state.priority_player = p(0);
}

fn damage_event(
    source_id: ObjectId,
    target: TargetRef,
    amount: u32,
    is_combat: bool,
) -> ProposedEvent {
    ProposedEvent::Damage {
        source_id,
        target,
        amount,
        is_combat,
        source_name: None,
        source_incarnation: None,
        applied: HashSet::new(),
    }
}

// ── CR 801.7 / 801.7a: Trigger containment ──

#[test]
fn trigger_event_in_range_blocked_aura_pair() {
    let mut scenario = six_seat_range_one();
    let rob_aura_1 = scenario
        .add_enchantment_from_oracle(p(1), "Aura Bare", "")
        .id();
    let rob_aura_2 = scenario
        .add_enchantment_from_oracle(p(1), "Aura Filtered", "")
        .id();
    let alex_bear = scenario.add_vanilla(p(0), 2, 2);
    let far_blocker = scenario.add_vanilla(p(3), 2, 2);
    let near_blocker = scenario.add_vanilla(p(2), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let bare_event = GameEvent::AttackerBecameBlocked {
        attacker: alex_bear,
        attacker_incarnation: None,
    };
    assert!(
        range::trigger_event_in_range(runner.state(), rob_aura_1, p(1), &bare_event, false),
        "CR 801.7: bare becomes-blocked involves only attacker (in Rob's range)"
    );

    let far_filtered = GameEvent::AttackerBecameBlockedByFilteredBlocker {
        attacker: alex_bear,
        blocker: far_blocker,
    };
    assert!(
        !range::trigger_event_in_range(runner.state(), rob_aura_2, p(1), &far_filtered, false),
        "CR 801.7: out-of-range blocker suppresses filtered becomes-blocked trigger"
    );

    let near_filtered = GameEvent::AttackerBecameBlockedByFilteredBlocker {
        attacker: alex_bear,
        blocker: near_blocker,
    };
    assert!(
        range::trigger_event_in_range(runner.state(), rob_aura_2, p(1), &near_filtered, false),
        "CR 801.7: in-range blocker allows filtered becomes-blocked trigger"
    );
}

#[test]
fn trigger_event_in_range_zone_change_before_after_state() {
    let mut scenario = six_seat_range_one();
    let carissa_demon = scenario.add_vanilla(p(3), 5, 5);
    let alex_demon = scenario.add_vanilla(p(0), 5, 5);
    let bear = scenario.add_vanilla(p(3), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let record = {
        let obj = runner.state_mut().objects.get_mut(&bear).unwrap();
        obj.owner = p(0);
        obj.controller = p(3);
        let obj = &runner.state().objects[&bear];
        obj.snapshot_for_zone_change(bear, Some(Zone::Battlefield), Zone::Graveyard)
    };
    let event = GameEvent::ZoneChanged {
        object_id: bear,
        from: Some(Zone::Battlefield),
        to: Zone::Graveyard,
        record: Box::new(record),
    };

    assert!(
        range::trigger_event_in_range(runner.state(), carissa_demon, p(3), &event, true),
        "CR 801.7a: Carissa's Extractor Demon triggers (before-state controller is Carissa)"
    );
    assert!(
        !range::trigger_event_in_range(runner.state(), alex_demon, p(0), &event, true),
        "CR 801.7a: Alex's Extractor Demon does NOT trigger (before-state controller is out of range)"
    );
    assert!(
        range::trigger_event_in_range(runner.state(), alex_demon, p(0), &event, false),
        "CR 801.7a: graveyard-arrival trigger uses after-state owner (Alex)"
    );
}

// ── CR 801.8: Aura attach range ──

#[test]
fn aura_on_out_of_range_creature_goes_to_graveyard_at_sba() {
    let mut scenario = six_seat_range_one();
    let near_bear = scenario.add_vanilla(p(1), 2, 2);
    let far_bear = scenario.add_vanilla(p(3), 2, 2);
    let near_aura = scenario
        .add_enchantment_from_oracle(p(0), "Near Aura", "")
        .id();
    let far_aura = scenario
        .add_enchantment_from_oracle(p(0), "Far Aura", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    for (aura, host) in [(near_aura, near_bear), (far_aura, far_bear)] {
        let obj = runner.state_mut().objects.get_mut(&aura).unwrap();
        obj.card_types.subtypes.push("Aura".to_string());
        obj.keywords.push(Keyword::Enchant(TargetFilter::Typed(
            TypedFilter::creature(),
        )));
        obj.attached_to = Some(AttachTarget::Object(host));
        runner
            .state_mut()
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .push(aura);
    }

    assert!(attach::can_attach_to_object(
        runner.state(),
        near_aura,
        near_bear
    ));
    assert!(!attach::can_attach_to_object(
        runner.state(),
        far_aura,
        far_bear
    ));

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&near_aura].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&far_aura].zone, Zone::Graveyard);
}

#[test]
fn curse_aura_on_out_of_range_player_goes_to_graveyard_at_sba() {
    let mut scenario = six_seat_range_one();
    let near_curse = scenario
        .add_enchantment_from_oracle(p(0), "Near Curse", "")
        .id();
    let far_curse = scenario
        .add_enchantment_from_oracle(p(0), "Far Curse", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    for (curse, host) in [(near_curse, p(1)), (far_curse, p(3))] {
        let obj = runner.state_mut().objects.get_mut(&curse).unwrap();
        obj.card_types.subtypes.push("Aura".to_string());
        obj.keywords.push(Keyword::Enchant(TargetFilter::Player));
        obj.attached_to = Some(AttachTarget::Player(host));
    }

    assert!(attach::can_attach_to_player(
        runner.state(),
        near_curse,
        p(1)
    ));
    assert!(!attach::can_attach_to_player(
        runner.state(),
        far_curse,
        p(3)
    ));

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&near_curse].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&far_curse].zone, Zone::Graveyard);
}

// ── CR 801.9: Equipment/Fortification attach range ──

#[test]
fn equipment_on_out_of_range_creature_unattaches_at_sba() {
    let mut scenario = six_seat_range_one();
    let near_bear = scenario.add_vanilla(p(1), 2, 2);
    let far_bear = scenario.add_vanilla(p(3), 2, 2);
    let near_eq = scenario
        .add_artifact_from_oracle(p(0), "Near Sword", "")
        .id();
    let far_eq = scenario
        .add_artifact_from_oracle(p(0), "Far Sword", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    for (eq, host) in [(near_eq, near_bear), (far_eq, far_bear)] {
        let obj = runner.state_mut().objects.get_mut(&eq).unwrap();
        obj.card_types.subtypes.push("Equipment".to_string());
        obj.attached_to = Some(AttachTarget::Object(host));
        runner
            .state_mut()
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .push(eq);
    }

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(
        runner.state().objects[&near_eq].attached_to,
        Some(AttachTarget::Object(near_bear))
    );
    assert_eq!(runner.state().objects[&far_eq].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&far_eq].attached_to, None);
}

// ── CR 801.12: World-rule narrowing ──

fn add_world(scenario: &mut GameScenario, controller: PlayerId, name: &str) -> ObjectId {
    scenario
        .add_enchantment_from_oracle(controller, name, "")
        .id()
}

fn stamp_world(state: &mut GameState, id: ObjectId, ts: u64) {
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types.supertypes.push(Supertype::World);
    obj.timestamp = ts;
}

#[test]
fn world_rule_out_of_range_worlds_both_survive() {
    let mut scenario = six_seat_range_one();
    let w0 = add_world(&mut scenario, p(0), "World A");
    let w3 = add_world(&mut scenario, p(3), "World B");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    stamp_world(runner.state_mut(), w0, 10);
    stamp_world(runner.state_mut(), w3, 20);

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&w0].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&w3].zone, Zone::Battlefield);
}

#[test]
fn world_rule_in_range_and_mixed_chain() {
    let mut scenario = six_seat_range_one();
    let w0 = add_world(&mut scenario, p(0), "World 0");
    let w1 = add_world(&mut scenario, p(1), "World 1");
    let w2 = add_world(&mut scenario, p(2), "World 2");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    stamp_world(runner.state_mut(), w0, 10);
    stamp_world(runner.state_mut(), w1, 20);
    stamp_world(runner.state_mut(), w2, 30);

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&w0].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&w1].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&w2].zone, Zone::Battlefield);
}

#[test]
fn world_rule_in_range_tie_kills_both() {
    let mut scenario = six_seat_range_one();
    let w0 = add_world(&mut scenario, p(0), "World Tie A");
    let w1 = add_world(&mut scenario, p(1), "World Tie B");
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    stamp_world(runner.state_mut(), w0, 10);
    stamp_world(runner.state_mut(), w1, 10);

    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
    assert_eq!(runner.state().objects[&w0].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&w1].zone, Zone::Graveyard);
}

// ── CR 801.13a: Captain's Maneuver redirect containment ──

#[test]
fn redirect_to_out_of_source_range_drops_redirected_portion_and_keeps_remainder() {
    let mut scenario = six_seat_range_one();
    // P0 = Alex, P1 = Rob (in Alex's range), P2 = Carissa (in Rob's range, OUT of Alex's range)
    let lava_axe = scenario
        .add_artifact_from_oracle(p(0), "Lava Axe Proxy", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    let carissa_life_before = runner.state().players[2].life;

    let mut shield =
        ReplacementDefinition::new(ReplacementEvent::DamageDone).mode(ReplacementMode::Mandatory);
    shield.source_controller = Some(p(1));
    shield.damage_target_filter = Some(DamageTargetFilter::Player {
        player: DamageTargetPlayerScope::Specific(p(1)),
    });
    shield.redirect_target = Some(TargetFilter::SpecificPlayer { id: p(2) });
    shield.shield_kind = ShieldKind::Redirection {
        recipient: DamageRedirectTarget::ChosenTarget,
        lifetime: RedirectionLifetime::OneOpportunity,
        amount: PreventionAmount::Next(3),
    };
    runner.state_mut().pending_damage_replacements.push(shield);

    let mut events = Vec::new();
    let result = replacement::replace_event(
        runner.state_mut(),
        damage_event(lava_axe, TargetRef::Player(p(1)), 5, false),
        &mut events,
    );
    match result {
        ReplacementResult::Execute(ProposedEvent::Damage { target, amount, .. }) => {
            assert_eq!(target, TargetRef::Player(p(1)));
            assert_eq!(amount, 2, "CR 801.13a: 2 damage remains on Rob");
        }
        other => panic!("expected Execute(Damage 2 to Rob), got {other:?}"),
    }
    assert_eq!(
        runner.state().players[2].life,
        carissa_life_before,
        "CR 801.13a: Carissa takes 0 damage"
    );
}

// ── CR 801.13b: Prevention source / recipient / Fog scope ──

#[test]
fn prevention_source_specified_ignores_out_of_range_source() {
    let mut scenario = six_seat_range_one();
    let enchantment = scenario
        .add_enchantment_from_oracle(p(0), "Prevent Creatures", "")
        .id();
    let far_creature = scenario.add_vanilla(p(3), 2, 2);
    let near_creature = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let mut repl = ReplacementDefinition::new(ReplacementEvent::DamageDone)
        .mode(ReplacementMode::Mandatory)
        .damage_source_filter(TargetFilter::Typed(TypedFilter::creature()));
    repl.shield_kind = ShieldKind::Prevention {
        amount: PreventionAmount::All,
    };
    runner
        .state_mut()
        .objects
        .get_mut(&enchantment)
        .unwrap()
        .replacement_definitions
        .push(repl);

    let mut events = Vec::new();
    assert!(
        matches!(
            replacement::replace_event(
                runner.state_mut(),
                damage_event(far_creature, TargetRef::Player(p(1)), 3, true),
                &mut events,
            ),
            ReplacementResult::Execute(ProposedEvent::Damage { amount: 3, .. })
        ),
        "CR 801.13b: out-of-range creature damage is NOT prevented by source-specified shield"
    );
    assert!(
        matches!(
            replacement::replace_event(
                runner.state_mut(),
                damage_event(near_creature, TargetRef::Player(p(1)), 3, true),
                &mut events,
            ),
            ReplacementResult::Prevented
        ),
        "CR 801.13b: in-range creature damage IS prevented"
    );
}

#[test]
fn prevention_recipient_specified_prevents_out_of_range_source() {
    let mut scenario = six_seat_range_one();
    let far_source = scenario
        .add_artifact_from_oracle(p(3), "Lightning Blast Proxy", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let mut repl =
        ReplacementDefinition::new(ReplacementEvent::DamageDone).mode(ReplacementMode::Mandatory);
    repl.source_controller = Some(p(0));
    repl.damage_target_filter = Some(DamageTargetFilter::Player {
        player: DamageTargetPlayerScope::Specific(p(1)),
    });
    repl.shield_kind = ShieldKind::Prevention {
        amount: PreventionAmount::All,
    };
    runner.state_mut().pending_damage_replacements.push(repl);

    let mut events = Vec::new();
    assert!(
        matches!(
            replacement::replace_event(
                runner.state_mut(),
                damage_event(far_source, TargetRef::Player(p(1)), 4, false),
                &mut events,
            ),
            ReplacementResult::Prevented
        ),
        "CR 801.13b (Mending Hands): recipient in Alex's range prevents out-of-range source damage"
    );
}

#[test]
fn prevention_fog_requires_both_source_and_recipient_in_range() {
    let mut scenario = six_seat_range_one();
    let far_creature = scenario.add_vanilla(p(3), 2, 2);
    let near_creature = scenario.add_vanilla(p(1), 2, 2);
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let mut repl =
        ReplacementDefinition::new(ReplacementEvent::DamageDone).mode(ReplacementMode::Mandatory);
    repl.source_controller = Some(p(0));
    repl.shield_kind = ShieldKind::Prevention {
        amount: PreventionAmount::All,
    };
    runner.state_mut().pending_damage_replacements.push(repl);

    let mut events = Vec::new();
    assert!(
        matches!(
            replacement::replace_event(
                runner.state_mut(),
                damage_event(far_creature, TargetRef::Player(p(1)), 3, true),
                &mut events,
            ),
            ReplacementResult::Execute(ProposedEvent::Damage { amount: 3, .. })
        ),
        "CR 801.13b (Fog): out-of-range attacker hitting in-range player is NOT prevented"
    );
    assert!(
        matches!(
            replacement::replace_event(
                runner.state_mut(),
                damage_event(near_creature, TargetRef::Player(p(0)), 3, true),
                &mut events,
            ),
            ReplacementResult::Prevented
        ),
        "CR 801.13b (Fog): both in range IS prevented"
    );
}

// ── CR 801.14: "You win" eliminates in-range opponents only ──

#[test]
fn win_by_effect_eliminates_only_in_range_opponents() {
    let scenario = six_seat_range_one();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let mut events = Vec::new();
    elimination::win_by_effect(runner.state_mut(), p(0), &mut events);
    assert!(!runner.state().players[0].is_eliminated);
    assert!(runner.state().players[1].is_eliminated);
    assert!(runner.state().players[5].is_eliminated);
    assert!(!runner.state().players[2].is_eliminated);
    assert!(!runner.state().players[3].is_eliminated);
    assert!(!runner.state().players[4].is_eliminated);
    assert!(
        runner.state().game_end.is_none(),
        "CR 801.14: out-of-range opponents keep playing"
    );
}

// ── CR 801.16: Mandatory-loop partial draw ──

#[test]
fn mandatory_loop_draw_eliminates_involved_controller_and_range() {
    let scenario = six_seat_range_one();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    let mut events = Vec::new();
    elimination::mandatory_loop_draw(runner.state_mut(), &[p(0)], &mut events);
    assert!(runner.state().players[0].is_eliminated);
    assert!(runner.state().players[1].is_eliminated);
    assert!(runner.state().players[5].is_eliminated);
    assert!(!runner.state().players[2].is_eliminated);
    assert!(!runner.state().players[3].is_eliminated);
    assert!(!runner.state().players[4].is_eliminated);
    assert!(
        runner.state().game_end.is_none(),
        "CR 801.16: outside players continue playing"
    );
}

#[test]
fn mandatory_loop_draw_unlimited_ends_whole_game_in_draw() {
    let scenario = GameScenario::new_with_format(FormatConfig::standard(), 4, 42);
    let mut runner = scenario.build();
    engine::start_game_skip_mulligan(runner.state_mut());

    let mut events = Vec::new();
    elimination::mandatory_loop_draw(runner.state_mut(), &[p(0)], &mut events);
    assert!(
        matches!(
            runner.state().game_end.as_ref().map(|e| e.winner),
            Some(None)
        ),
        "unlimited loop draw ends the whole game in a draw"
    );
}

// ── CR 801.18: Planechase exemption ──

#[test]
fn planechase_plane_and_sentinel_exempt_from_limited_range() {
    let mut scenario = n_seat_limited(6, 0, BTreeMap::new());
    let plane_id = scenario
        .add_enchantment_from_oracle(p(0), "Test Plane", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);
    runner
        .state_mut()
        .objects
        .get_mut(&plane_id)
        .unwrap()
        .card_types
        .core_types = vec![CoreType::Plane];
    let sentinel = planechase::planar_ability_sentinel_id(p(0));

    assert!(planechase::is_range_exempt_planar_source(
        runner.state(),
        plane_id
    ));
    assert!(planechase::is_range_exempt_planar_source(
        runner.state(),
        sentinel
    ));
    assert!(range::snapshot_for_source(runner.state(), plane_id).is_none());
    assert!(range::snapshot_for_source(runner.state(), sentinel).is_none());

    let far_event = GameEvent::TurnStarted {
        player_id: p(3),
        turn_number: 2,
    };
    assert!(
        range::trigger_event_in_range(runner.state(), plane_id, p(0), &far_event, false),
        "CR 801.18: plane trigger sees out-of-range players"
    );

    let ability = ResolvedAbility::new(
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
        vec![],
        plane_id,
        p(0),
    );
    let affected = crate::game::effects::speed_effects::players_for_filter(
        runner.state(),
        &PlayerFilter::All,
        &ability,
    );
    assert_eq!(
        affected.len(),
        6,
        "CR 801.18: plane ability affects all 6 players even at range 0"
    );

    assert!(
        crate::game::targeting::player_is_legal_target(runner.state(), p(3), plane_id, p(0)),
        "CR 801.18: plane ability can target out-of-range player even at range 0"
    );
    let counted = crate::game::quantity::player_count_matching_ids_for_ability(
        runner.state(),
        &PlayerFilter::All,
        &ability,
    );
    assert_eq!(
        counted.len(),
        6,
        "CR 801.18: plane quantity information sees all 6 players even at range 0"
    );
}

#[test]
fn non_planar_source_stays_restricted_at_range_zero() {
    let mut scenario = n_seat_limited(6, 0, BTreeMap::new());
    let spell_id = scenario
        .add_artifact_from_oracle(p(0), "Normal Artifact", "")
        .id();
    let mut runner = scenario.build();
    begin_limited(&mut runner);

    assert!(!planechase::is_range_exempt_planar_source(
        runner.state(),
        spell_id
    ));
    assert!(range::snapshot_for_source(runner.state(), spell_id).is_some());
    assert!(
        !crate::game::targeting::player_is_legal_target(runner.state(), p(3), spell_id, p(0)),
        "CR 801.4: non-planar source cannot target out-of-range player at range 0"
    );
    let ability = ResolvedAbility::new(
        Effect::GainLife {
            amount: QuantityExpr::Fixed { value: 1 },
            player: TargetFilter::Controller,
        },
        vec![],
        spell_id,
        p(0),
    );
    assert_eq!(
        crate::game::quantity::player_count_matching_ids_for_ability(
            runner.state(),
            &PlayerFilter::All,
            &ability,
        )
        .len(),
        1,
        "CR 801.11: non-planar quantity read sees only self at range 0"
    );
}

// ── Ingress gate open ──

#[test]
fn ingress_admits_limited_range_config() {
    let mut config = FormatConfig::commander();
    config.range_of_influence = Some(Box::new(RangeOfInfluenceConfig {
        default_range: 1,
        player_overrides: BTreeMap::new(),
    }));
    assert!(config.reject_unimplemented_range_of_influence().is_ok());
    assert!(config.validate_for_player_count(6).is_ok());
}

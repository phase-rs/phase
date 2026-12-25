//! Awe Strike — one-shot target-source prevention, driven through the real
//! cast pipeline (GameScenario + GameRunner::cast(...).resolve()).
//!
//! Verbatim Oracle text under test (Scryfall):
//!   "The next time target creature would deal damage this turn, prevent that
//!    damage. You gain life equal to the damage prevented this way."
//!
//! Defects this guards against (backlog class 11):
//!   1. The target creature was dropped — the shield prevented EVERY source's
//!      damage instead of only the chosen creature's.
//!   2. The shield never consumed — "the next time" is a single opportunity
//!      (CR 615.3), so later damage events must go through.
//!   3. The "gain life equal to the damage prevented this way" rider was
//!      dropped as an independent sibling instead of firing off the shield.
//!
//! CR 614.1a + CR 615.1a + CR 615.3 + CR 609.7a + CR 609.7b + CR 514.2 +
//! CR 115.1.

use engine::game::effects::deal_damage;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::types::ability::{
    Effect, QuantityExpr, ResolvedAbility, ShieldKind, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{DamageKind, GameState, WaitingFor};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;

use crate::impulsive_maneuvers_batch_shield::{
    assert_damage_complete, declare_attacks, reach_combat_damage,
};

const AWE_STRIKE: &str = "The next time target creature would deal damage this turn, prevent that damage. You gain life equal to the damage prevented this way.";

fn damage_ability(
    source_id: engine::types::identifiers::ObjectId,
    target: TargetRef,
    amount: i32,
) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        },
        vec![target],
        source_id,
        P1,
    )
}

/// CR 615.1a + CR 615.3: The first damage event from the chosen creature is
/// prevented and the rider gains life equal to the prevented amount exactly
/// once; a second event goes through (single opportunity, CR 615.3).
#[test]
fn awe_strike_prevents_first_source_damage_once_then_lets_second_through() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let b1 = scenario.add_creature(P1, "B1", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let outcome = runner.cast(spell).target_objects(&[b1]).resolve();
    assert_eq!(
        outcome.life_delta(P0),
        0,
        "casting Awe Strike itself must not change P0's life"
    );

    // First event: 3 damage from b1 to P0 → prevented, +3 life (CR 615.5).
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(b1, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("b1's first damage resolves");
    assert_eq!(
        runner.life(P0),
        p0_before + 3,
        "first b1 damage prevented AND P0 gains life equal to the prevented damage"
    );
    assert!(
        events.iter().any(|e| matches!(e,
            GameEvent::DamagePrevented { amount: 3, hits, is_combat, .. }
                if hits.get().iter().map(|hit| (hit.source_id, hit.amount, hit.kind, hit.ended))
                    .eq([(b1, 3, Some(DamageKind::Noncombat), Some(1))])
                    && *is_combat.get() == Some(false))),
        "the first damage event must emit DamagePrevented(3), all of it b1's, ending the hit"
    );

    // Second event: 3 damage from b1 to P0 → goes through (no shield left).
    let p0_now = runner.life(P0);
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(b1, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("b1's second damage resolves");
    assert_eq!(
        runner.life(P0),
        p0_now - 3,
        "second b1 damage must go through — the one-shot shield was consumed"
    );
}

/// CR 120.8 + CR 609.7b (fix round 2, review #7334): a 0-damage event must
/// not consume the one-shot shield and must not fire the "damage prevented
/// this way" rider. A 0-damage source deals no damage at all (CR 120.8) — the
/// prevention has no event to replace — and a shield that prevents no damage
/// is not used up (CR 609.7b). This test drives the replacement pipeline with
/// a genuine 0-amount `ProposedEvent::Damage` from the chosen creature (the
/// public `replace_event` seam, reached by `deal_damage`'s gate on every
/// production path), then proves the shield still stops a later 3-damage event
/// with the rider firing exactly once (+3, and the 0-damage pass produced no
/// life gain and no `DamagePrevented` event).
#[test]
fn awe_strike_zero_damage_event_does_not_consume_shield_or_fire_rider() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let b1 = scenario.add_creature(P1, "B1", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let _outcome = runner.cast(spell).target_objects(&[b1]).resolve();
    let shield = runner
        .state()
        .pending_damage_replacements
        .iter()
        .find(|r| r.shield_kind == ShieldKind::PreventionOneShot)
        .expect("the one-shot shield must be installed");
    assert!(
        !shield.is_consumed,
        "reach guard: the shield starts unconsumed"
    );

    // Zero-damage event from the chosen creature (CR 120.8: deals no damage).
    let mut events = Vec::new();
    let result = engine::game::replacement::replace_event(
        runner.state_mut(),
        engine::types::proposed_event::ProposedEvent::Damage {
            source_id: b1,
            target: TargetRef::Player(P0),
            amount: 0,
            is_combat: false,
            source_name: None,
            source_incarnation: None,
            applied: std::collections::HashSet::new(),
        },
        &mut events,
    );
    assert!(
        matches!(
            result,
            engine::game::replacement::ReplacementResult::Execute(_)
        ),
        "a 0-damage event must pass through unmodified, got {result:?}"
    );
    assert_eq!(
        runner.life(P0),
        p0_before,
        "a 0-damage event must not change life (no prevention, no rider gain)"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { .. })),
        "a 0-damage event must not emit DamagePrevented"
    );
    let shield = runner
        .state()
        .pending_damage_replacements
        .iter()
        .find(|r| r.shield_kind == ShieldKind::PreventionOneShot)
        .expect("the shield must still exist after the 0-damage event");
    assert!(
        !shield.is_consumed,
        "CR 609.7b: a shield that prevented no damage must not be used up"
    );

    // The shield survives: the next nonzero event from the chosen creature is
    // still prevented and the rider fires exactly once (+3).
    let p0_now = runner.life(P0);
    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(b1, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("b1's 3-damage resolves");
    assert_eq!(
        runner.life(P0),
        p0_now + 3,
        "the surviving shield must still prevent the later 3-damage event and \
         gain life equal to the damage prevented this way"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { amount: 3, .. })),
        "the 3-damage event must emit DamagePrevented(3)"
    );
    let shield = runner
        .state()
        .pending_damage_replacements
        .iter()
        .find(|r| r.shield_kind == ShieldKind::PreventionOneShot);
    assert!(
        shield.is_none() || shield.is_some_and(|r| r.is_consumed),
        "after the 3-damage prevention the one-shot shield must be consumed (CR 615.3)"
    );
}

/// CR 609.7a + CR 609.7b: the shield binds to the CHOSEN creature only — a
/// different source's damage goes through untouched, and the shield survives.
#[test]
fn awe_strike_shield_binds_to_chosen_creature_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let b1 = scenario.add_creature(P1, "B1", 3, 3).id();
    let b2 = scenario.add_creature(P1, "B2", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let _outcome = runner.cast(spell).target_objects(&[b1]).resolve();

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(b2, TargetRef::Player(P0), 3),
        &mut events,
    )
    .expect("b2's damage resolves");
    assert_eq!(
        runner.life(P0),
        p0_before - 3,
        "a non-chosen creature's damage must NOT be prevented"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { .. })),
        "no prevention event may fire for a non-chosen source"
    );
}

/// CR 510.2 + CR 615.5 + CR 615.3: within a simultaneous combat-damage batch
/// (driven through the real combat step), the one-shot shield prevents the
/// single matching event and the rider fires exactly once (+3, not +6).
#[test]
fn awe_strike_prevents_combat_damage_batch_with_single_rider_fire() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P0 controls the attacker and casts Awe Strike (P0 is the active player
    // with priority in PreCombatMain); the attacker attacks P1.
    let b1 = scenario.add_creature(P0, "B1", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let p0_before = runner.life(P0);
    let _outcome = runner.cast(spell).target_objects(&[b1]).resolve();
    // Sanity: the shield is installed in the pending registry.
    assert!(
        runner
            .state()
            .pending_damage_replacements
            .iter()
            .any(|r| r.shield_kind.is_shield()),
        "the one-shot shield must be installed before combat"
    );

    // Drive b1 through a real combat step: it attacks P1 unblocked, dealing 3
    // combat damage in a simultaneous batch (CR 510.2). Manual driver —
    // `advance_to_combat` auto-passes the DeclareAttackers action (declaring
    // no attackers), so pass priority manually until the prompt surfaces.
    let mut attacked = false;
    let mut blocked = false;
    for _ in 0..64 {
        match runner.state().waiting_for.clone() {
            engine::types::game_state::WaitingFor::Priority { .. } => {
                if runner
                    .act(engine::types::actions::GameAction::PassPriority)
                    .is_err()
                {
                    break;
                }
            }
            engine::types::game_state::WaitingFor::DeclareAttackers { .. } if !attacked => {
                attacked = true;
                if runner
                    .declare_attackers(&[(b1, engine::game::combat::AttackTarget::Player(P1))])
                    .is_err()
                {
                    break;
                }
            }
            engine::types::game_state::WaitingFor::DeclareAttackers { .. } => {
                if runner.declare_attackers(&[]).is_err() {
                    break;
                }
            }
            engine::types::game_state::WaitingFor::DeclareBlockers { .. } if !blocked => {
                blocked = true;
                if runner.declare_blockers(&[]).is_err() {
                    break;
                }
            }
            engine::types::game_state::WaitingFor::DeclareBlockers { .. } => {
                if runner.declare_blockers(&[]).is_err() {
                    break;
                }
            }
            engine::types::game_state::WaitingFor::OrderTriggers { .. } => {
                if runner
                    .act(engine::types::actions::GameAction::OrderTriggers { order: vec![0] })
                    .is_err()
                {
                    break;
                }
            }
            _ => break,
        }
    }
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.life(P0),
        p0_before + 3,
        "the combat damage is prevented and the rider gains +3 exactly once \
         (a double fire would gain +6); got {}",
        runner.life(P0)
    );
}

/// CR 609.7 + CR 614.1a: the shield is source-scoped, so the chosen creature's
/// damage to a CREATURE recipient is prevented too.
#[test]
fn awe_strike_prevents_chosen_sources_damage_to_creature_recipient() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let b1 = scenario.add_creature(P1, "B1", 3, 3).id();
    let victim = scenario.add_creature(P0, "Victim", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let _outcome = runner.cast(spell).target_objects(&[b1]).resolve();

    let mut events = Vec::new();
    deal_damage::resolve(
        runner.state_mut(),
        &damage_ability(b1, TargetRef::Object(victim), 2),
        &mut events,
    )
    .expect("b1's damage to the creature resolves");
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        0,
        "the chosen creature's damage to a creature recipient must be prevented"
    );
}

/// CR 115.1 + CR 601.2c + CR 609.7a: the cast surfaces exactly one target
/// slot (the chosen creature) and the installed shield's resolved source
/// filter is `And { [SpecificObject(b1), Typed(creature)] }` — a source-scoped
/// shield, not a blanket prevent-all, and not hosted on the creature.
#[test]
fn awe_strike_cast_surfaces_single_creature_slot_and_source_scoped_shield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let b1 = scenario.add_creature(P1, "B1", 3, 3).id();
    let b2 = scenario.add_creature(P1, "B2", 3, 3).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_objects(&[b1]).resolve();

    let state = outcome.state();
    let shield = state
        .pending_damage_replacements
        .iter()
        .find(|r| r.shield_kind.is_shield())
        .expect("the one-shot shield must be installed in the pending registry");
    assert_eq!(
        shield.shield_kind,
        ShieldKind::PreventionOneShot,
        "the shield must be the one-shot prevention kind"
    );
    assert_eq!(
        shield.damage_source_filter,
        Some(TargetFilter::And {
            filters: vec![
                TargetFilter::SpecificObject { id: b1 },
                TargetFilter::Typed(engine::types::ability::TypedFilter::creature()),
            ],
        }),
        "the shield must bind to the chosen creature (CR 609.7a) with the typed \
         CR 609.7b recheck leaf — not a blanket prevent-all"
    );
    // Not hosted on either creature as a recipient.
    assert!(
        !state.objects[&b1]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|r| r.shield_kind.is_shield()),
        "the source-scoped shield must not be hosted on the chosen creature as a recipient"
    );
    assert!(
        !state.objects[&b2]
            .replacement_definitions
            .as_slice()
            .iter()
            .any(|r| r.shield_kind.is_shield()),
        "the shield must not be hosted on the unchosen creature"
    );
}

/// CR 615.5: Dazzling Reflection — "You gain life equal to target creature's
/// power. The next time that creature would deal damage this turn, prevent
/// that damage." The rider gains the target creature's power immediately, and
/// the "that creature" one-shot prevention binds to the chosen creature.
#[test]
fn dazzling_reflection_target_power_gain_and_that_creature_prevent() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::game_state::CastPaymentMode;
    use engine::types::zones::Zone;

    let db = crate::support::shared_card_db().expect("integration card fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let chosen = scenario.add_real_card(P0, "Triskelion", Zone::Battlefield, db);
    let unchosen = scenario.add_real_card(P1, "Triskelion", Zone::Battlefield, db);
    let spell = scenario.add_real_card(P0, "Dazzling Reflection", Zone::Hand, db);
    scenario.with_mana_pool(
        P0,
        vec![
            ManaUnit::new(ManaType::White, spell, false, vec![]),
            ManaUnit::new(ManaType::White, spell, false, vec![]),
        ],
    );

    let mut runner = scenario.build();
    // Shrink the chosen Triskelion to power 3 through its own ability, so a
    // gain that read the unchosen (power 4) creature would fail below. Both
    // keep counters to activate again afterward.
    runner
        .act(GameAction::ActivateAbility {
            source_id: chosen,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the chosen Triskelion");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("aim the chosen Triskelion at P1");
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&chosen].power(Reader::Outside),
        Some(3)
    );
    assert_eq!(
        runner.state().objects[&unchosen].power(Reader::Outside),
        Some(4)
    );
    let p0_before = runner.life(P0);
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Dazzling Reflection");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "expected Dazzling Reflection's target prompt, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    let legal = &target_slots[0].legal_targets;
    assert_eq!(legal.len(), 2);
    assert!(legal.contains(&TargetRef::Object(chosen)));
    assert!(legal.contains(&TargetRef::Object(unchosen)));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(chosen)),
        })
        .expect("commit Dazzling Reflection's shared target");
    for _ in 0..2 {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));

    let after_gain = p0_before + 3;
    assert_eq!(
        runner.life(P0),
        after_gain,
        "the gain reads the chosen Triskelion's power (3), not the unchosen one's (4)"
    );

    // After the spell resolves, pass the active player's priority to P1.
    runner
        .act(GameAction::PassPriority)
        .expect("give P1 priority");
    for source in [unchosen, chosen] {
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("activate Triskelion");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P0)),
            })
            .expect("aim Triskelion at P0");
        assert_eq!(runner.state().stack.len(), 1);
        runner.act(GameAction::PassPriority).expect("pass priority");
        let resolution = runner
            .act(GameAction::PassPriority)
            .expect("resolve damage ability");
        let damage_done = resolution.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::DamageDealt { source_id, target: TargetRef::Player(P0), amount: 1, .. }
                    if *source_id == source
            )
        });
        let damage_prevented = resolution.events.iter().any(|event| {
            matches!(
                event,
                GameEvent::DamagePrevented {
                    target: TargetRef::Player(P0),
                    amount: 1,
                    ..
                }
            )
        });
        assert_eq!(damage_done, source == unchosen, "damage from {source:?}");
        assert_eq!(
            damage_prevented,
            source == chosen,
            "prevention for {source:?}"
        );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0, .. }
        ));
        assert_eq!(runner.life(P0), after_gain - 1, "damage from {source:?}");
    }
}

/// CR 609.7 + CR 615.3: a Dromoka's Command source-scoped prevention shield
/// (Typed(instant|sorcery) leaf) must NOT become one-shot — its
/// `Prevention { All }` shield stays continuous.
///
/// Positioning note (discriminator-precision guard, one-sided): this test is
/// the NEGATIVE side of the exact-shape discriminator
/// (`is_oneshot_target_source_prevent_shape`) — it proves the shape predicate
/// REJECTS a `Typed(instant|sorcery)` leaf, so a too-wide discriminator
/// (any `ParentTargetSlot` + any creature-containing `Typed`) fails here.
/// It does NOT by itself prove the positive side: if the whole one-shot
/// machinery were reverted, this test still passes (a missing discriminator
/// trivially leaves `Prevention { All }`). The positive side is pinned by
/// `awe_strike_cast_surfaces_single_creature_slot_and_source_scoped_shield`
/// and `awe_strike_prevents_first_source_damage_once_then_lets_second_through`
/// (both fail on revert — verified). A positive in-test assertion that the
/// shared predicate accepts the Awe Strike shape is added below to keep the
/// two sides of the same predicate in one place.
#[test]
fn dromokas_command_source_scoped_shield_is_not_consumed() {
    const DROMOKAS: &str = "Choose two —\n\
        • Prevent all damage target instant or sorcery spell would deal this turn.\n\
        • Target player sacrifices an enchantment.\n\
        • Put a +1/+1 counter on target creature.\n\
        • Target creature you control fights target creature you don't control.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let my_creature = scenario.add_creature(P0, "Bear", 2, 2).id();
    let instant = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Damage Instant",
            true,
            "This spell deals 3 damage to target player.",
        )
        .id();
    let dromoka = scenario
        .add_spell_to_hand_from_oracle(P0, "Dromoka's Command", true, DROMOKAS)
        .id();

    let mut runner = scenario.build();
    // Cast the instant, answer its player target, leave it on the stack.
    let instant_card = runner.state().objects[&instant].card_id;
    runner
        .act(engine::types::actions::GameAction::CastSpell {
            object_id: instant,
            card_id: instant_card,
            targets: vec![],
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("cast the damage instant");
    if let engine::types::game_state::WaitingFor::TargetSelection { .. } =
        runner.state().waiting_for.clone()
    {
        let _ = runner.act(engine::types::actions::GameAction::SelectTargets {
            targets: vec![TargetRef::Player(P0)],
        });
    }
    let _outcome = runner
        .cast(dromoka)
        .modes(&[0, 2])
        .target_objects(&[instant, my_creature])
        .resolve();

    let shield = runner
        .state()
        .pending_damage_replacements
        .iter()
        .find(|r| {
            matches!(
                &r.damage_source_filter,
                Some(TargetFilter::And { filters })
                    if filters
                        .iter()
                        .any(|f| matches!(f, TargetFilter::SpecificObject { .. }))
            )
        })
        .expect("the source-scoped shield must exist");
    assert_eq!(
        shield.shield_kind,
        ShieldKind::Prevention {
            amount: engine::types::ability::PreventionAmount::All
        },
        "Dromoka's Command must install a continuous Prevention All shield, not one-shot"
    );
    assert!(
        !shield.consume_on_apply,
        "Dromoka's Command shield must not be consume-on-apply"
    );
    // Positive side of the same predicate, in the same test: the shared
    // exact-shape discriminator ACCEPTS the Awe Strike source-filter shape
    // (And{[ParentTargetSlot{0}, Typed(creature)]}) — proving the negative
    // assertions above exercise a live predicate that does discriminate.
    assert!(
        engine::types::ability::is_oneshot_target_source_prevent_shape(&TargetFilter::And {
            filters: vec![
                TargetFilter::ParentTargetSlot { index: 0 },
                TargetFilter::Typed(engine::types::ability::TypedFilter::creature()),
            ],
        }),
        "the shared shape predicate must accept the Awe Strike one-shot shape"
    );
    // And the predicate must REJECT the Dromoka leaf (a creature-containing
    // `Typed` is not enough — the type list must be exactly [Creature]).
    assert!(
        !engine::types::ability::is_oneshot_target_source_prevent_shape(&TargetFilter::And {
            filters: vec![
                TargetFilter::ParentTargetSlot { index: 0 },
                TargetFilter::Typed(
                    engine::types::ability::TypedFilter::new(
                        engine::types::ability::TypeFilter::AnyOf(vec![
                            engine::types::ability::TypeFilter::Instant,
                            engine::types::ability::TypeFilter::Sorcery,
                        ])
                    )
                    .with_type(engine::types::ability::TypeFilter::Creature),
                ),
            ],
        }),
        "the shared shape predicate must reject a Typed leaf that is not exactly [Creature]"
    );
}

/// CR 510.2 + CR 615.8: the next instance includes both trample recipients.
/// CR 615.5: the rider gains the total prevented amount once.
#[test]
fn awe_strike_prevents_both_trample_portions_and_gains_five_life_once() {
    use engine::types::game_state::WaitingFor;
    use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
    use engine::types::zones::Zone;

    use crate::impulsive_maneuvers_batch_shield::{
        assert_damage_complete, assign_trample, damage_amounts, declare_attacks,
        reach_combat_damage,
    };

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Trampler", 5, 5).trample().id();
    let blocker = scenario.add_creature(P1, "Blocker", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, spell, false, vec![])],
    );
    let mut runner = scenario.build();
    let outcome = runner.cast(spell).target_objects(&[attacker]).resolve();
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    assert_eq!(outcome.life_delta(P0), 0);
    assert_eq!(outcome.state().objects[&spell].zone, Zone::Graveyard);
    assert!(outcome
        .state()
        .pending_damage_replacements
        .iter()
        .any(|shield| {
            shield.shield_kind == ShieldKind::PreventionOneShot && !shield.is_consumed
        }));

    let mut events = declare_attacks(&mut runner, &[attacker]);
    events.extend(reach_combat_damage(&mut runner, &[(blocker, attacker)]));
    events.extend(assign_trample(&mut runner, attacker, &[(blocker, 2)], 3));
    assert_damage_complete(&runner);

    assert_eq!(
        damage_amounts(&events, blocker, TargetRef::Object(attacker)),
        vec![2],
        "reach guard: the blocker's independent combat damage must be delivered"
    );
    assert_eq!(
        runner.state().objects[&attacker].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(runner.life(P1), 20);
    assert_eq!(runner.state().objects[&blocker].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&blocker].damage_marked(Reader::Outside),
        0
    );
    assert!(damage_amounts(&events, attacker, TargetRef::Object(blocker)).is_empty());
    assert!(damage_amounts(&events, attacker, TargetRef::Player(P1)).is_empty());

    // CR 615.13 + CR 615.5: one `DamagePrevented` per (shield, recipient)
    // through the shared `fire_batch_prevention_riders` contract — the two
    // trample portions keep per-recipient amounts, while `source_id` names the
    // preventing shield (the `ObjectId(0)` sentinel: Awe Strike's one-shot has
    // no host permanent), not the damage source.
    let prevented: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                source_id,
                target,
                amount,
                ..
            } => Some((*source_id, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(prevented.len(), 2);
    let shield = engine::types::identifiers::ObjectId(0);
    assert!(prevented.contains(&(shield, TargetRef::Object(blocker), 2)));
    assert!(prevented.contains(&(shield, TargetRef::Player(P1), 3)));
    let gains: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == P0 && *amount > 0 => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(gains, vec![5], "the rider must gain five life in ONE event");
    assert_eq!(runner.life(P0), 25);
}

/// CR 510.2 + CR 615.8 + CR 616.1: the next instance of a trampler's damage
/// spans every portion of its simultaneous combat damage, even when a
/// replacement-order choice on one portion parks the batch. The trampler
/// assigns 2 to a plain blocker, 2 to a self-shielded blocker and 2 to the
/// player. Awe Strike applies to the plain blocker's portion; on the shielded
/// blocker's portion its controller orders Awe Strike against the blocker's
/// own shield (choosing the shield), and the batch is saved and restored at
/// that choice. The player's portion is proposed after the pause and is still
/// part of the instance Awe Strike prevents: P1 loses no life and the rider
/// gains P0 the 4 Awe Strike prevented, once.
#[test]
fn awe_strike_covers_portions_after_a_parked_ordering_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_creature(P0, "Trampler", 6, 6).trample().id();
    let plain = scenario.add_creature(P1, "Plain Blocker", 0, 2).id();
    // Full printed Fog Bank: this row only deals combat damage. Flying and
    // defender do not restrict this block; power 0 creates no return damage.
    let shielded = scenario
        .add_creature_from_oracle(
            P1,
            "Fog Bank",
            0,
            2,
            "Defender (This creature can't attack.)\nFlying\nPrevent all combat damage \
             that would be dealt to and dealt by this creature.",
        )
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Awe Strike", true, AWE_STRIKE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, spell, false, vec![])],
    );
    let mut runner = scenario.build();
    runner.cast(spell).target_objects(&[attacker]).resolve();

    let mut events = declare_attacks(&mut runner, &[attacker]);
    events.extend(reach_combat_damage(
        &mut runner,
        &[(plain, attacker), (shielded, attacker)],
    ));
    events.extend(
        runner
            .act(GameAction::AssignCombatDamage {
                mode: engine::types::game_state::CombatDamageAssignmentMode::Normal,
                assignments: vec![(plain, 2), (shielded, 2)],
                trample_damage: 2,
                controller_damage: 0,
            })
            .expect("submit the trample split")
            .events,
    );

    // The shielded blocker's portion meets Awe Strike (already applied to
    // this instance) and the blocker's own shield: P1 orders them.
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected the shielded portion's ordering choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, P1, "CR 616.1: the affected object's controller");
    assert!(
        candidates.iter().any(|c| c.source_id != shielded),
        "Awe Strike still applies to the instance after its first portion"
    );
    let index = candidates
        .iter()
        .position(|c| c.source_id == shielded)
        .expect("the blocker's own shield is a candidate");

    // Persist the parked batch at the choice and continue on the restored game.
    let json = serde_json::to_string(runner.state()).expect("serialize parked state");
    *runner.state_mut() = serde_json::from_str::<GameState>(&json).expect("restore");

    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("order the blocker's shield first")
            .events,
    );
    assert_damage_complete(&runner);

    assert_eq!(
        runner.life(P1),
        20,
        "the player's portion, proposed after the pause, is prevented"
    );
    let gains: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *player_id == P0 && *amount > 0 => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(
        gains,
        vec![4],
        "the rider gains what Awe Strike prevented (2 + 2) once"
    );
}

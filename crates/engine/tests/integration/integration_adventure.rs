//! Integration tests for Adventure casting subsystem.
//!
//! Exercises all four building blocks together through the full engine pipeline:
//! - Adventure casting (face choice, exile-on-resolve, countered-to-graveyard)
//! - Playing the card from exile with AdventureCreature permission (creature cast, land play)
//! - BecomesTarget trigger with event-context target resolution
//! - Damage prevention restriction (AddRestriction effect)
//! - Full Bonecrusher Giant lifecycle

use engine::ai_support::{candidate_actions, legal_actions};
use engine::game::game_object::BackFaceData;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, CastingPermission, Effect, GameRestriction, QuantityExpr,
    RestrictionExpiry, TargetFilter, TargetRef, TriggerDefinition,
};
use engine::types::actions::GameAction;
use engine::types::card::LayoutKind;
use engine::types::card_type::{CardType, CoreType};
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use std::sync::Arc;

use crate::support::shared_card_db;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Add mana directly to a player's pool (bypasses land tapping).
fn add_mana(runner: &mut GameRunner, player: PlayerId, color: ManaType, count: usize) {
    let state = runner.state_mut();
    let player_data = state.players.iter_mut().find(|p| p.id == player).unwrap();
    for _ in 0..count {
        player_data
            .mana_pool
            .add(ManaUnit::new(color, ObjectId(0), false, Vec::new()));
    }
}

/// Build the Adventure back_face data for Stomp.
fn stomp_back_face() -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Stomp".to_string(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: {
            let mut ct = CardType::default();
            ct.core_types.push(CoreType::Instant);
            ct
        },
        mana_cost: ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        },
        keywords: Vec::new(),
        abilities: vec![
            // Stomp effect 1: AddRestriction (damage can't be prevented this turn)
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::AddRestriction {
                    restriction: GameRestriction::DamagePreventionDisabled {
                        source: ObjectId(0), // placeholder, filled at resolution
                        expiry: RestrictionExpiry::EndOfTurn,
                        scope: None,
                    },
                },
            ),
            // Stomp effect 2: DealDamage 2 to any target
            AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::DealDamage {
                    amount: QuantityExpr::Fixed { value: 2 },
                    target: TargetFilter::Any,
                    damage_source: None,
                    excess: None,
                },
            ),
        ],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![ManaColor::Red],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        layout_kind: Some(LayoutKind::Adventure),
        parse_warnings: vec![],
    }
}

/// Build the BecomesTarget trigger definition for Bonecrusher Giant.
fn bonecrusher_trigger() -> TriggerDefinition {
    TriggerDefinition::new(TriggerMode::BecomesTarget).execute(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: 2 },
            target: TargetFilter::TriggeringSpellController,
            damage_source: None,
            excess: None,
        },
    ))
}

/// Create a Bonecrusher Giant Adventure card in a player's hand via GameScenario.
/// Returns the ObjectId. Must be called before `scenario.build()`.
fn add_bonecrusher_to_hand(scenario: &mut GameScenario) -> ObjectId {
    let obj_id = scenario
        .add_creature_to_hand(P0, "Bonecrusher Giant", 4, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    obj_id
}

/// Attach Adventure back_face and BecomesTarget trigger to a Bonecrusher Giant object.
/// Must be called on the `GameRunner` after `scenario.build()`.
fn setup_bonecrusher_adventure(runner: &mut GameRunner, obj_id: ObjectId) {
    let state = runner.state_mut();
    let obj = state.objects.get_mut(&obj_id).unwrap();
    obj.back_face = Some(stomp_back_face());

    let trigger = bonecrusher_trigger();
    obj.trigger_definitions.push(trigger.clone());
    Arc::make_mut(&mut obj.base_trigger_definitions).push(trigger);
}

// ---------------------------------------------------------------------------
// Test 1: Adventure cast choice from hand
// ---------------------------------------------------------------------------

/// CR 716.3a: Casting an Adventure card from hand should prompt the player
/// to choose between creature face and Adventure face.
#[test]
fn adventure_cast_stomp_from_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obj_id = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, obj_id);
    let card_id = runner.state().objects[&obj_id].card_id;
    add_mana(&mut runner, P0, ManaType::Red, 3);

    let result = runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    assert!(
        matches!(
            result.waiting_for,
            WaitingFor::CastOffer {
                player,
                kind: CastOfferKind::Adventure { .. },
            } if player == P0
        ),
        "Expected AdventureCastChoice, got {:?}",
        result.waiting_for
    );
}

/// CR 716.3a + CR 118.6a: A land-front Adventure card can be cast as its
/// instant/sorcery face even though the land itself has no mana cost. Lindblum,
/// Industrial Regency // Mage Siege represents the Final Fantasy Town cycle.
#[test]
fn land_front_adventure_offers_only_its_castable_spell_face() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let object_id = scenario
        .add_land_to_hand(P0, "Lindblum, Industrial Regency")
        .id();
    let mut runner = scenario.build();

    let mut mage_siege = stomp_back_face();
    mage_siege.name = "Mage Siege".to_string();
    mage_siege.card_types.subtypes.push("Adventure".to_string());
    mage_siege.layout_kind = Some(LayoutKind::Adventure);
    runner
        .state_mut()
        .objects
        .get_mut(&object_id)
        .unwrap()
        .back_face = Some(mage_siege);
    add_mana(&mut runner, P0, ManaType::Red, 2);

    let card_id = runner.state().objects[&object_id].card_id;
    let cast = GameAction::CastSpell {
        object_id,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    };
    assert!(
        legal_actions(runner.state()).contains(&cast),
        "a land-front Adventure's castable spell face must reach legal actions"
    );

    runner
        .act(cast)
        .expect("Mage Siege should reach its Adventure cast offer");
    let offered_faces: Vec<bool> = legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::ChooseAdventureFace { creature } => Some(creature),
            _ => None,
        })
        .collect();
    assert_eq!(
        offered_faces,
        vec![false],
        "the uncastable land face must not be offered as a spell"
    );

    let result = runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("Mage Siege should cast as the Adventure face");
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("the chosen Adventure face should complete target selection");
    }
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0));
}

// ---------------------------------------------------------------------------
// Test 2: Adventure spell resolves to exile
// ---------------------------------------------------------------------------

/// CR 716.3d: When an Adventure spell resolves, the card goes to exile
/// (not graveyard) with AdventureCreature permission.
#[test]
fn adventure_exile_on_resolve() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obj_id = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, obj_id);
    let card_id = runner.state().objects[&obj_id].card_id;
    add_mana(&mut runner, P0, ManaType::Red, 3);

    // Cast the spell
    runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    // Choose Adventure face
    let result = runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose adventure face should succeed");

    // Handle target selection if prompted
    if matches!(result.waiting_for, WaitingFor::TargetSelection { .. }) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target selection should succeed");
    }

    // Resolve the spell (pass priority for both players)
    runner.resolve_top();

    // Card should be in exile
    let obj = runner.state().objects.get(&obj_id).unwrap();
    assert_eq!(obj.zone, Zone::Exile, "Adventure should resolve to exile");

    // Should have AdventureCreature permission
    assert!(
        obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "Should have AdventureCreature permission after Adventure resolves"
    );

    // Name should be restored to creature face
    assert_eq!(
        obj.name, "Bonecrusher Giant",
        "Name should be restored to creature face after exile"
    );
}

// ---------------------------------------------------------------------------
// Test 3: Countered Adventure goes to graveyard
// ---------------------------------------------------------------------------

/// CR 716.3d: If an Adventure spell is countered (moved from stack to graveyard
/// without resolving), it goes to graveyard (not exile) and does NOT get
/// AdventureCreature permission.
///
/// Uses direct zone manipulation to simulate counter effect, avoiding full
/// two-player counter spell interaction complexity.
#[test]
fn adventure_countered_to_graveyard() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obj_id = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, obj_id);
    let card_id = runner.state().objects[&obj_id].card_id;
    add_mana(&mut runner, P0, ManaType::Red, 3);

    // Cast as Adventure (Stomp)
    runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose adventure should succeed");

    // Handle target selection for Stomp if needed
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target selection should succeed");
    }

    // Simulate the counter effect: remove from stack, move to graveyard
    // (This is what the counter effect handler does)
    {
        let state = runner.state_mut();
        state.stack.retain(|e| e.id != obj_id);
        zones::move_to_zone(state, obj_id, Zone::Graveyard, &mut Vec::new());
    }

    // Card should be in graveyard, NOT exile
    let obj = runner.state().objects.get(&obj_id).unwrap();
    assert_eq!(
        obj.zone,
        Zone::Graveyard,
        "Countered Adventure should go to graveyard"
    );
    assert!(
        !obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "Countered spell should NOT get AdventureCreature permission"
    );
}

// ---------------------------------------------------------------------------
// Test 4: Cast creature from exile
// ---------------------------------------------------------------------------

/// CR 716.3d: A card in exile with AdventureCreature permission can be cast
/// as a creature from exile. No face choice is prompted (always creature).
#[test]
fn adventure_cast_creature_from_exile() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Create a Bonecrusher Giant in hand first
    let obj_id = scenario
        .add_creature_to_hand(P0, "Bonecrusher Giant", 4, 3)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();

    let mut runner = scenario.build();

    // Move to exile and add casting permission via runner
    {
        let state = runner.state_mut();
        zones::move_to_zone(state, obj_id, Zone::Exile, &mut Vec::new());
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.casting_permissions
            .push(CastingPermission::AdventureCreature { granted_to: None });
    }

    let card_id = runner.state().objects[&obj_id].card_id;
    add_mana(&mut runner, P0, ManaType::Red, 3);

    // Should NOT prompt for face choice (from exile, always creature)
    let result = runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast from exile should succeed");

    assert!(
        !matches!(
            result.waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            }
        ),
        "Casting from exile should NOT prompt for face choice, got {:?}",
        result.waiting_for
    );
}

// ---------------------------------------------------------------------------
// Test 5: BecomesTarget trigger fires and deals damage
// ---------------------------------------------------------------------------

/// Bonecrusher Giant on the battlefield: when it becomes the target of a spell,
/// its trigger fires dealing 2 damage to that spell's controller.
#[test]
fn bonecrusher_becomes_target_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Put Bonecrusher Giant on P0's battlefield
    let giant_id = scenario.add_creature(P0, "Bonecrusher Giant", 4, 3).id();

    // P1 has a Lightning Bolt targeting the Giant
    let bolt_id = scenario.add_bolt_to_hand(P1);

    let mut runner = scenario.build();

    // Add the BecomesTarget trigger via runner
    {
        let trigger = bonecrusher_trigger();
        let state = runner.state_mut();
        let obj = state.objects.get_mut(&giant_id).unwrap();
        obj.trigger_definitions.push(trigger.clone());
        Arc::make_mut(&mut obj.base_trigger_definitions).push(trigger);
    }

    let bolt_card_id = runner.state().objects[&bolt_id].card_id;
    add_mana(&mut runner, P1, ManaType::Red, 1);

    let initial_p1_life = runner.life(P1);

    // P0 passes priority
    runner
        .act(GameAction::PassPriority)
        .expect("P0 pass should succeed");

    // P1 casts Lightning Bolt
    runner
        .act(GameAction::CastSpell {
            object_id: bolt_id,
            card_id: bolt_card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast bolt should succeed");

    // Handle target selection for bolt
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(giant_id)),
            })
            .expect("target selection should succeed");
    }

    // Check stack state after target selection -- trigger should have fired
    let stack_desc: Vec<_> = runner
        .state()
        .stack
        .iter()
        .map(|e| match &e.kind {
            engine::types::game_state::StackEntryKind::Spell { .. } => "Spell",
            engine::types::game_state::StackEntryKind::ActivatedAbility { .. } => "Activated",
            engine::types::game_state::StackEntryKind::TriggeredAbility { .. } => "Triggered",
            engine::types::game_state::StackEntryKind::KeywordAction { .. } => "KeywordAction",
            engine::types::game_state::StackEntryKind::CombatDamage { .. } => "CombatDamage",
        })
        .collect();

    // BecomesTarget trigger should be on the stack above the bolt
    assert!(
        stack_desc.contains(&"Triggered"),
        "BecomesTarget trigger should be on stack. Stack: {:?}",
        stack_desc
    );

    // Resolve everything (trigger resolves first, then bolt)
    for _ in 0..30 {
        if runner.state().stack.is_empty() {
            break;
        }
        if runner.act(GameAction::PassPriority).is_err() {
            break;
        }
    }

    // P1 should have taken 2 damage from the BecomesTarget trigger
    // (TriggeringSpellController resolves to P1 since P1 cast the bolt)
    assert!(
        runner.life(P1) <= initial_p1_life - 2,
        "P1 should have taken at least 2 damage from BecomesTarget trigger, life: {} (was {})",
        runner.life(P1),
        initial_p1_life
    );
}

// ---------------------------------------------------------------------------
// Test 6: Stomp damage prevention disabled
// ---------------------------------------------------------------------------

/// Stomp adds a DamagePreventionDisabled restriction when it resolves.
#[test]
fn stomp_damage_prevention_disabled() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obj_id = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, obj_id);
    let card_id = runner.state().objects[&obj_id].card_id;
    add_mana(&mut runner, P0, ManaType::Red, 3);

    // Cast as Adventure (Stomp)
    runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose adventure should succeed");

    // Handle target selection for Stomp
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target selection should succeed");
    }

    // Resolve Stomp
    runner.resolve_top();

    // Should have DamagePreventionDisabled restriction
    assert!(
        runner
            .state()
            .restrictions
            .iter()
            .any(|r| matches!(r, GameRestriction::DamagePreventionDisabled { .. })),
        "Stomp should add DamagePreventionDisabled restriction, restrictions: {:?}",
        runner.state().restrictions
    );
}

// ---------------------------------------------------------------------------
// Test 7: Full Bonecrusher Giant lifecycle
// ---------------------------------------------------------------------------

/// End-to-end: Cast Stomp (Adventure) from hand -> resolves to exile ->
/// cast Bonecrusher Giant (creature) from exile -> enters battlefield.
#[test]
fn bonecrusher_full_flow() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obj_id = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, obj_id);
    let card_id = runner.state().objects[&obj_id].card_id;

    // --- Turn 1: Cast Stomp ---
    add_mana(&mut runner, P0, ManaType::Red, 2);

    runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast should succeed");

    // Choose Adventure face
    runner
        .act(GameAction::ChooseAdventureFace { creature: false })
        .expect("choose adventure should succeed");

    // Handle target selection for Stomp
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .expect("target selection should succeed");
    }

    // Resolve Stomp
    runner.resolve_top();

    // Verify: card in exile with AdventureCreature permission
    let obj = runner.state().objects.get(&obj_id).unwrap();
    assert_eq!(
        obj.zone,
        Zone::Exile,
        "After Stomp resolves: should be in exile"
    );
    assert!(
        obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "After Stomp resolves: should have AdventureCreature permission"
    );
    assert_eq!(
        obj.name, "Bonecrusher Giant",
        "After Stomp resolves: name should be creature face"
    );

    // --- Turn 2: Cast creature from exile ---
    add_mana(&mut runner, P0, ManaType::Red, 3);

    // CR 716.3d + CR 305.1: a creature-front adventurer is played from exile by
    // casting it; the land-play route stays closed to a nonland card.
    let actions = legal_actions(runner.state());
    assert!(
        actions.iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == obj_id)
        ),
        "the exiled creature face must be offered as a cast; legal actions: {actions:?}"
    );
    assert!(
        !actions.iter().any(
            |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == obj_id)
        ),
        "a creature-front adventurer must not be offered as a land play"
    );

    // Should not prompt for face choice from exile
    let result = runner
        .act(GameAction::CastSpell {
            object_id: obj_id,
            card_id,
            targets: vec![],

            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast creature from exile should succeed");

    assert!(
        !matches!(
            result.waiting_for,
            WaitingFor::CastOffer {
                kind: CastOfferKind::Adventure { .. },
                ..
            }
        ),
        "Should not prompt for face choice from exile"
    );

    // Resolve the creature spell
    runner.resolve_top();

    // Verify: creature on the battlefield
    let obj = runner.state().objects.get(&obj_id).unwrap();
    assert_eq!(
        obj.zone,
        Zone::Battlefield,
        "Bonecrusher Giant should be on battlefield"
    );
    assert_eq!(obj.power(Reader::Outside), Some(4), "Should have 4 power");
    assert_eq!(
        obj.toughness(Reader::Outside),
        Some(3),
        "Should have 3 toughness"
    );

    // AdventureCreature permission should be cleared (cleared on zone change from exile)
    assert!(
        !obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "AdventureCreature permission should be cleared after leaving exile"
    );
}

// ---------------------------------------------------------------------------
// Test 8: Adventure qualifier uses the cast-time spell record
// ---------------------------------------------------------------------------

/// CR 716.2a + CR 716.4: A creature spell cast from an Adventure card has the
/// Adventure card's alternative characteristics for the qualifier, even when
/// the creature face is the face cast. The ordinary-creature cast is the
/// negative control; the Adventure spell's exile-and-recast path is the
/// positive reach guard.
#[test]
fn garenbrig_squire_triggers_only_for_adventure_creature_casts() {
    const GARENBRIG_SQUIRE: &str =
        "Whenever you cast a creature spell that has an Adventure, Garenbrig Squire gets +1/+1 until end of turn.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let squire = scenario
        .add_creature_from_oracle(P0, "Garenbrig Squire", 2, 2, GARENBRIG_SQUIRE)
        .id();
    let ordinary_creature = scenario.add_creature_to_hand(P0, "Grizzly Bear", 2, 2).id();
    let adventure_creature = add_bonecrusher_to_hand(&mut scenario);

    let mut runner = scenario.build();
    setup_bonecrusher_adventure(&mut runner, adventure_creature);
    add_mana(&mut runner, P0, ManaType::Red, 5);

    runner.cast(ordinary_creature).resolve();
    let ordinary_record = runner
        .state()
        .spells_cast_this_turn_by_player
        .get(&P0)
        .and_then(|records| records.back())
        .expect("ordinary creature cast must be recorded");
    assert!(!ordinary_record.has_adventure);
    let squire_after_ordinary = runner.state().objects.get(&squire).unwrap();
    assert_eq!(squire_after_ordinary.power(Reader::Outside), Some(2));
    assert_eq!(squire_after_ordinary.toughness(Reader::Outside), Some(2));

    runner
        .cast(adventure_creature)
        .adventure_face(false)
        .target_player(P1)
        .resolve();
    let adventure_spell_record = runner
        .state()
        .spells_cast_this_turn_by_player
        .get(&P0)
        .and_then(|records| records.back())
        .expect("Adventure spell cast must be recorded");
    assert!(!adventure_spell_record.has_adventure);
    let squire_after_adventure_spell = runner.state().objects.get(&squire).unwrap();
    assert_eq!(squire_after_adventure_spell.power(Reader::Outside), Some(2));
    assert_eq!(
        squire_after_adventure_spell.toughness(Reader::Outside),
        Some(2)
    );

    runner.cast(adventure_creature).resolve();
    let adventure_record = runner
        .state()
        .spells_cast_this_turn_by_player
        .get(&P0)
        .and_then(|records| records.back())
        .expect("Adventure creature cast must be recorded");
    assert!(adventure_record.has_adventure);
    let squire_after_adventure = runner.state().objects.get(&squire).unwrap();
    assert_eq!(squire_after_adventure.power(Reader::Outside), Some(3));
    assert_eq!(squire_after_adventure.toughness(Reader::Outside), Some(3));
}

// ---------------------------------------------------------------------------
// Test 9: Land-front Adventure played as a land from exile
// ---------------------------------------------------------------------------

/// Stages the real Lindblum, Industrial Regency // Mage Siege in P0's hand with
/// `hand_extras` (each a real card put into its player's hand), casts Mage Siege
/// as the Adventure and resolves it during P0's precombat main phase. Both
/// libraries are seeded so later draw steps have cards. Returns the runner,
/// Lindblum's id, and the extra cards' ids in order.
fn lindblum_resolved_to_exile(
    hand_extras: &[(PlayerId, &str)],
) -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 Filler A", "P0 Filler B", "P0 Filler C"]);
    scenario.with_library_top(P1, &["P1 Filler A", "P1 Filler B", "P1 Filler C"]);
    let lindblum = scenario.add_real_card(P0, "Lindblum, Industrial Regency", Zone::Hand, db);
    let extras = hand_extras
        .iter()
        .map(|&(player, name)| scenario.add_real_card(player, name, Zone::Hand, db))
        .collect();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    add_mana(&mut runner, P0, ManaType::Red, 3);

    runner.cast(lindblum).adventure_face(false).resolve();

    let state = runner.state();
    let obj = &state.objects[&lindblum];
    assert_eq!(
        obj.zone,
        Zone::Exile,
        "CR 716.3d: the resolved Adventure must be exiled"
    );
    assert!(
        obj.card_types.core_types.contains(&CoreType::Land),
        "CR 716.4: in exile the card has only its land characteristics"
    );
    assert!(
        obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "CR 716.3d: the resolved Adventure must carry its play-from-exile permission"
    );
    assert!(state.stack.is_empty(), "Mage Siege must have resolved");
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority after Mage Siege resolves, got {:?}",
        state.waiting_for
    );
    assert_eq!(state.lands_played_this_turn, 0);
    (runner, lindblum, extras)
}

fn play_land(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    GameAction::PlayLand {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
    }
}

fn lands_played_by(runner: &GameRunner, player: PlayerId) -> u8 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .lands_played_this_turn
}

/// Advances turn by turn to `player`'s precombat main phase, declaring no
/// attackers at any declare-attackers prompt on the way. Callers assert the
/// reached turn and phase.
fn advance_to_precombat_main_of(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..6 {
        if runner.state().active_player == player && runner.state().phase == Phase::PreCombatMain {
            return;
        }
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareAttackers { .. }
        ) {
            runner
                .declare_attackers(&[])
                .expect("a player may declare no attackers");
            runner.advance_until_stack_empty();
            continue;
        }
        runner.advance_to_phase(Phase::End);
        runner.advance_to_phase(Phase::PreCombatMain);
    }
}

/// CR 716.3d + CR 116.2a: after Mage Siege resolves, its owner may play the
/// exiled Lindblum as a land: the land special action is offered to the player
/// and the AI, never a cast (CR 305.1), and it enters tapped from its own
/// "This land enters tapped." (CR 614.1d) as the turn's land play.
#[test]
fn land_front_adventure_is_playable_as_a_land_from_exile() {
    let (mut runner, lindblum, extras) = lindblum_resolved_to_exile(&[(P0, "Mountain")]);
    let mountain = extras[0];
    let play = play_land(&runner, lindblum);
    let play_mountain = play_land(&runner, mountain);

    let actions = legal_actions(runner.state());
    assert!(
        actions.contains(&play),
        "CR 716.3d: the exiled land-front Adventure must be playable as a land; legal actions: {actions:?}"
    );
    assert!(
        actions.contains(&play_mountain),
        "reach guard: the hand land is offered before any land play"
    );
    assert!(
        !actions.iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == lindblum)
        ),
        "CR 305.1: a land card is never cast as a spell"
    );
    assert!(
        candidate_actions(runner.state())
            .iter()
            .any(|candidate| candidate.action == play),
        "the AI candidate surface must offer the exiled land play"
    );

    runner
        .act(play)
        .expect("the exiled land-front Adventure must be played as a land");

    let state = runner.state();
    let obj = &state.objects[&lindblum];
    assert_eq!(obj.zone, Zone::Battlefield);
    assert!(
        obj.tapped,
        "CR 614.1d: Lindblum's own replacement makes it enter tapped"
    );
    assert!(
        !obj.casting_permissions
            .contains(&CastingPermission::AdventureCreature { granted_to: None }),
        "CR 400.7: the permission ends when the card leaves exile"
    );
    assert_eq!(state.lands_played_this_turn, 1);
    assert_eq!(lands_played_by(&runner, P0), 1);
    assert!(
        state.stack.is_empty(),
        "CR 116.2a: a land play uses no stack"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 keeps priority after the land play, got {:?}",
        state.waiting_for
    );
    assert!(
        !legal_actions(state).contains(&play_mountain),
        "CR 305.2b: the exiled land play spent the turn's land drop"
    );
}

/// CR 305.2b + CR 716.3d: the exiled land-front Adventure obeys the normal land
/// allowance; once the turn's land drop is used it can't be played.
#[test]
fn exiled_land_front_adventure_respects_the_used_land_drop() {
    let (mut runner, lindblum, extras) = lindblum_resolved_to_exile(&[(P0, "Mountain")]);
    let mountain = extras[0];
    let play = play_land(&runner, lindblum);
    let play_mountain = play_land(&runner, mountain);

    let actions = legal_actions(runner.state());
    assert!(
        actions.contains(&play),
        "reach guard: the exiled land play is offered while the drop is unused; legal actions: {actions:?}"
    );
    assert!(actions.contains(&play_mountain));

    runner
        .act(play_mountain)
        .expect("the hand Mountain uses the turn's land drop");
    assert_eq!(runner.state().objects[&mountain].zone, Zone::Battlefield);
    assert_eq!(runner.state().lands_played_this_turn, 1);

    assert!(
        !legal_actions(runner.state()).contains(&play),
        "CR 305.2b: no land play remains for the exiled Adventure"
    );
    assert!(
        runner.act(play).is_err(),
        "CR 305.2b: the action gate must refuse the exiled land play"
    );
    assert_eq!(runner.state().objects[&lindblum].zone, Zone::Exile);
    assert_eq!(runner.state().lands_played_this_turn, 1);
}

/// CR 116.2a: the exiled land-front Adventure is played only while the stack
/// is empty.
#[test]
fn exiled_land_front_adventure_waits_for_an_empty_stack() {
    let (mut runner, lindblum, extras) = lindblum_resolved_to_exile(&[(P0, "Lightning Bolt")]);
    let bolt = extras[0];
    let play = play_land(&runner, lindblum);

    let actions = legal_actions(runner.state());
    assert!(
        actions.contains(&play),
        "reach guard: the exiled land play is offered on an empty stack; legal actions: {actions:?}"
    );

    add_mana(&mut runner, P0, ManaType::Red, 1);
    let mut committed = runner.cast(bolt).target_player(P1).commit();
    assert!(
        !committed.state().stack.is_empty(),
        "Lightning Bolt must be on the stack"
    );
    assert!(
        matches!(committed.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority with Bolt on the stack, got {:?}",
        committed.state().waiting_for
    );
    assert!(
        !legal_actions(committed.state()).contains(&play),
        "CR 116.2a: a land can't be played while the stack is non-empty"
    );
    assert!(
        committed.act(play).is_err(),
        "CR 116.2a: the action gate must refuse the land play on a non-empty stack"
    );
    assert_eq!(committed.state().objects[&lindblum].zone, Zone::Exile);
}

/// CR 305.3 + CR 716.3d: only that player (who cast Mage Siege, here also its
/// owner) may play it, and only on their own turn; the permission lasts for as long as the card remains exiled, so
/// it is still usable on the owner's next turn.
#[test]
fn exiled_land_front_adventure_is_played_only_on_its_owners_turn() {
    let (mut runner, lindblum, extras) = lindblum_resolved_to_exile(&[(P1, "Mountain")]);
    let p1_mountain = extras[0];
    let play = play_land(&runner, lindblum);
    let play_p1_mountain = play_land(&runner, p1_mountain);

    advance_to_precombat_main_of(&mut runner, P1);
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority in its main phase, got {:?}",
        runner.state().waiting_for
    );
    let actions = legal_actions(runner.state());
    assert!(
        actions.contains(&play_p1_mountain),
        "reach guard: P1's own land plays enumerate; legal actions: {actions:?}"
    );
    assert!(
        !actions.contains(&play),
        "CR 716.3d: only that player may play the exiled card, not the opponent"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P1 may pass priority");
    assert_eq!(runner.state().active_player, P1);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must receive priority in P1's main phase, got {:?}",
        runner.state().waiting_for
    );
    assert!(
        !legal_actions(runner.state()).contains(&play),
        "CR 305.3: P0 can't play a land on P1's turn"
    );
    assert!(
        runner.act(play.clone()).is_err(),
        "CR 305.3: the action gate must refuse a land play on the opponent's turn"
    );
    assert_eq!(runner.state().objects[&lindblum].zone, Zone::Exile);

    advance_to_precombat_main_of(&mut runner, P0);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must hold priority in its next main phase, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&lindblum].zone, Zone::Exile);
    let actions = legal_actions(runner.state());
    assert!(
        actions.contains(&play),
        "CR 716.3d: the permission lasts while the card remains exiled; legal actions: {actions:?}"
    );
    runner
        .act(play)
        .expect("P0 may play the exiled land on its next turn");
    assert_eq!(runner.state().objects[&lindblum].zone, Zone::Battlefield);
}

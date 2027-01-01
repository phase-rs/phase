//! Integration tests for Bramble Elemental and Shielding Plax:
//!
//! Bramble Elemental:
//! "Whenever an Aura becomes attached to this creature, create two 1/1 green Saproling creature tokens."
//!
//! Shielding Plax:
//! "Enchant creature
//! When this Aura enters, draw a card.
//! Enchanted creature can't be the target of spells or abilities your opponents control."

use engine::game::combat::AttackTarget;
use engine::game::dungeon::DungeonId;
use engine::game::engine::EngineError;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::has_keyword;
use engine::game::object_reads::Reader;
use engine::game::perf_counters;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::types::ability::{FilterProp, KeywordAction, StaticDefinition, TargetFilter};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, StackResolutionOutcome};
use engine::types::game_state::{
    CastPaymentMode, PersistedGameState, PersistedRestoreFinalization, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::CardId;
use engine::types::keywords::Keyword;
use engine::types::log::LogSegment;
use engine::types::mana::{ManaColor, ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::{ProhibitionScope, StaticMode};
use engine::types::zones::Zone;
use engine::types::ObjectId;
use engine::types::TargetRef;

const BRAMBLE_ELEMENTAL: &str =
    "Whenever an Aura becomes attached to this creature, create two 1/1 green Saproling creature tokens.";

const SHIELDING_PLAX: &str = "Enchant creature\nWhen this Aura enters, draw a card.\nEnchanted creature can't be the target of spells or abilities your opponents control.";

/// Synthetic grammar fixture, not a printed card. No printed Aura has the
/// compound "gets +N/+N and can't be the target of spells or abilities your
/// opponents control" shape: per Scryfall the only Auras with this restriction
/// are Shielding Plax and Canopy Cover, each stating it as its own sentence (so
/// they parse to the direct `CantBeTargeted` static, not this compound
/// continuous grant). The nearest printed compound is the kicked Vines of
/// Vastwood, a spell (see `vines_of_vastwood_scopes_opponents_from_its_caster`).
const COMPOUND_AURA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and can't be the target of spells or abilities your opponents control.";

const ENORMOUS_ENERGY_BLADE: &str = "Equipped creature gets +4/+0.\nWhenever this Equipment becomes attached to a creature, tap that creature.\nEquip {0}";

const GRAFTED_WARGEAR: &str = "Equipped creature gets +3/+2.\nWhenever Grafted Wargear becomes unattached from a permanent, sacrifice that permanent.\nEquip {0}";

/// Whether `def` is the opponent-scoped targeting restriction on "enchanted
/// creature" (`CantBeTargeted { who: Opponents }` affecting `EnchantedBy`).
fn is_enchanted_creature_opponent_restriction(def: &StaticDefinition) -> bool {
    matches!(
        def.mode,
        StaticMode::CantBeTargeted {
            who: ProhibitionScope::Opponents,
            by: None,
        }
    ) && matches!(
        &def.affected,
        Some(TargetFilter::Typed(typed)) if typed.properties.contains(&FilterProp::EnchantedBy)
    )
}

fn saproling_count(runner: &GameRunner, player: PlayerId) -> usize {
    let state = runner.state();
    state
        .battlefield
        .iter()
        .filter_map(|id| state.objects.get(id))
        .filter(|obj| {
            obj.controller == player
                && obj.card_types.subtypes.iter().any(|s| s == "Saproling")
                && obj.power(Reader::Outside) == Some(1)
                && obj.toughness(Reader::Outside) == Some(1)
        })
        .count()
}

#[test]
fn bramble_elemental_creates_tokens_when_enchanted_by_shielding_plax() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest"]);

    let bramble = scenario
        .add_creature_from_oracle(P0, "Bramble Elemental", 4, 4, BRAMBLE_ELEMENTAL)
        .id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let mut runner = scenario.build();

    // Cast Shielding Plax targeting Bramble Elemental
    let outcome = runner.cast(plax).target_object(bramble).resolve();

    // 1. Bramble Elemental creates two 1/1 green Saprolings
    assert_eq!(
        saproling_count(&runner, P0),
        2,
        "Bramble Elemental must create 2 Saproling tokens when an Aura becomes attached"
    );

    // 2. Shielding Plax ETB draws a card (hand delta since commit is +1)
    outcome.assert_hand_drawn(P0, 1);

    // 3. Shielding Plax carries CantBeTargeted { Opponents } affecting the enchanted creature,
    // and does NOT grant Keyword::Hexproof directly to the creature (CR 109.5).
    assert!(
        !has_keyword(&runner.state().objects[&bramble], &Keyword::Hexproof),
        "Shielding Plax must not grant Keyword::Hexproof directly to the creature"
    );
}

#[test]
fn shielding_plax_restricts_targeting_of_enchanted_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"]);

    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let mut runner = scenario.build();

    // Initially Grizzly Bears does not have Hexproof
    assert!(
        !has_keyword(&runner.state().objects[&bear], &Keyword::Hexproof),
        "Grizzly Bears should not have Hexproof before being enchanted"
    );

    // Cast Shielding Plax targeting Grizzly Bears
    runner.cast(plax).target_object(bear).resolve();

    // After resolution, Grizzly Bears does not receive the Hexproof keyword directly (CR 109.5);
    // targeting is governed by the Aura's static CantBeTargeted ability.
    assert!(
        !has_keyword(&runner.state().objects[&bear], &Keyword::Hexproof),
        "Shielding Plax must not grant Hexproof keyword (governed by CantBeTargeted static)"
    );

    // The restriction is the Aura's typed static: opponent-scoped, affecting the
    // enchanted creature (and not a keyword grant).
    assert!(
        runner.state().objects[&plax]
            .static_definitions
            .iter_unchecked()
            .any(is_enchanted_creature_opponent_restriction),
        "Shielding Plax must carry CantBeTargeted {{ Opponents }} affecting the enchanted creature"
    );

    // Shielding Plax itself is NOT the creature and does not have Hexproof on itself
    assert!(
        !has_keyword(&runner.state().objects[&plax], &Keyword::Hexproof),
        "Shielding Plax itself must not have Hexproof"
    );
}

#[test]
fn compound_aura_grants_pt_and_cant_be_targeted_to_enchanted_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let sibling_1 = scenario.add_creature(P0, "Sibling Bear 1", 2, 2).id();
    let sibling_2 = scenario.add_creature(P0, "Sibling Bear 2", 2, 2).id();

    let probe = scenario
        .add_spell_to_hand(P1, "Targeting Probe", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Targeting Probe deals 1 damage to target creature.")
        .id();

    let aura = scenario
        .add_spell_to_hand(P0, "Compound Shield", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], COMPOUND_AURA)
        .id();

    let mut runner = scenario.build();

    runner.cast(aura).target_object(bear).resolve();

    // Grizzly Bears gets +1/+1
    let bear_obj = &runner.state().objects[&bear];
    assert_eq!(
        bear_obj.power(Reader::Outside),
        Some(3),
        "Grizzly Bears should get +1/+1 (power 3)"
    );
    assert_eq!(
        bear_obj.toughness(Reader::Outside),
        Some(3),
        "Grizzly Bears should get +1/+1 (toughness 3)"
    );
    assert!(
        !has_keyword(bear_obj, &Keyword::Hexproof),
        "Compound Aura must not grant Hexproof keyword (governed by CantBeTargeted static)"
    );

    // The parsed/cast compound fixture must also restrict targeting at runtime:
    // the opponent cannot select the enchanted host but can select either
    // unprotected sibling.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .act(GameAction::CastSpell {
            object_id: probe,
            card_id: runner.state().objects[&probe].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("opponent can begin casting the probe");
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!("expected production target selection");
    };
    let legal = &target_slots[0].legal_targets;
    assert!(
        !legal.contains(&TargetRef::Object(bear)),
        "the enchanted host must be excluded for the opponent"
    );
    assert!(legal.contains(&TargetRef::Object(sibling_1)));
    assert!(legal.contains(&TargetRef::Object(sibling_2)));
    assert!(
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bear)),
            })
            .is_err(),
        "selecting the enchanted host must be rejected"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(sibling_1)),
        })
        .expect("a legal unprotected sibling is selectable");
}

#[test]
fn opponent_cannot_target_creature_enchanted_by_shielding_plax() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"]);

    let protected_bear = scenario.add_creature(P0, "Protected Bear", 2, 2).id();
    let unprotected_bear_1 = scenario.add_creature(P0, "Unprotected Bear 1", 2, 2).id();
    let unprotected_bear_2 = scenario.add_creature(P0, "Unprotected Bear 2", 2, 2).id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let p0_buff = scenario
        .add_spell_to_hand(P0, "Giant Growth", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Target creature gets +3/+3 until end of turn.")
        .id();

    let spitting_earth = scenario
        .add_spell_to_hand(P1, "Spitting Earth", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Spitting Earth deals damage to target creature equal to the number of Mountains you control.")
        .id();

    let mut runner = scenario.build();

    // P0 enchants Protected Bear with Shielding Plax
    runner.cast(plax).target_object(protected_bear).resolve();

    // Positive Control 1: P0 (the controller) CAN target Protected Bear with a spell
    let p0_result = runner
        .cast(p0_buff)
        .target_object(protected_bear)
        .try_resolve();
    assert!(
        p0_result.is_ok(),
        "Controller must be able to target their own Hexproof creature"
    );

    // Give active turn and priority to P1 (opponent)
    runner.state_mut().active_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.state_mut().priority_player = P1;

    // Negative Test: P1 initiates casting Spitting Earth
    let cast_res = runner.act(GameAction::CastSpell {
        object_id: spitting_earth,
        card_id: runner.state().objects[&spitting_earth].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        cast_res.is_ok(),
        "Initiating cast must enter target selection"
    );

    // Verify engine excludes protected_bear from legal_targets for opponent
    let waiting = runner.state().waiting_for.clone();
    if let WaitingFor::TargetSelection {
        ref target_slots, ..
    } = waiting
    {
        assert!(
            !target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(protected_bear)),
            "Protected bear must not be in legal targets for opponent"
        );
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(unprotected_bear_1)),
            "Unprotected bear 1 must be in legal targets for opponent"
        );
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(unprotected_bear_2)),
            "Unprotected bear 2 must be in legal targets for opponent"
        );
    } else {
        panic!("Expected WaitingFor::TargetSelection, got: {waiting:?}");
    }

    // Attempting to select protected_bear must be rejected with "Illegal target selected"
    let choose_res = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(protected_bear)),
    });
    match choose_res {
        Err(EngineError::InvalidAction(ref msg)) => {
            assert!(
                msg.contains("Illegal target"),
                "Expected illegal target rejection message, got: {msg}"
            );
        }
        Err(other) => panic!("Expected InvalidAction(Illegal target), got: {other:?}"),
        Ok(_) => panic!("Opponent targeting creature with Hexproof must fail, but succeeded"),
    }

    // Positive Control 2: Selecting unprotected_bear_1 succeeds
    let choose_valid = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(unprotected_bear_1)),
    });
    assert!(
        choose_valid.is_ok(),
        "Opponent choosing unprotected creature must succeed"
    );
}

#[test]
fn shielding_plax_different_controller_scope_cr_109_5() {
    // CR 109.5: "For a static ability, this is the current controller of the object it's on."
    // Shielding Plax says: "Enchanted creature can't be the target of spells or abilities your opponents control."
    // Here, P0 controls Shielding Plax attached to P1's creature.
    // P0's opponents are prohibited from targeting the creature (so P1 cannot target their own creature).
    // P0 is NOT an opponent of P0, so P0 CAN target P1's enchanted creature.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"]);

    let p1_bear = scenario.add_creature(P1, "P1 Bear", 2, 2).id();
    let p1_unprotected_bear_1 = scenario
        .add_creature(P1, "P1 Unprotected Bear 1", 2, 2)
        .id();
    let p1_unprotected_bear_2 = scenario
        .add_creature(P1, "P1 Unprotected Bear 2", 2, 2)
        .id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let p0_buff = scenario
        .add_spell_to_hand(P0, "Giant Growth", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Target creature gets +3/+3 until end of turn.")
        .id();

    let spitting_earth = scenario
        .add_spell_to_hand(P1, "Spitting Earth", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Spitting Earth deals damage to target creature equal to the number of Mountains you control.")
        .id();

    let mut runner = scenario.build();

    // P0 enchants P1's creature with Shielding Plax
    runner.cast(plax).target_object(p1_bear).resolve();

    // Positive Control: P0 (Aura controller) CAN target P1's creature
    let p0_result = runner.cast(p0_buff).target_object(p1_bear).try_resolve();
    assert!(
        p0_result.is_ok(),
        "Aura controller (P0) must be able to target P1's creature enchanted by P0's Shielding Plax"
    );

    // Pass turn / priority to P1 (creature controller, but opponent of Aura controller)
    runner.state_mut().active_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.state_mut().priority_player = P1;

    // Negative Test: P1 tries to target P1 Bear
    let cast_res = runner.act(GameAction::CastSpell {
        object_id: spitting_earth,
        card_id: runner.state().objects[&spitting_earth].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(
        cast_res.is_ok(),
        "Initiating cast must enter target selection"
    );

    // Verify p1_bear is excluded from legal_targets for P1
    let waiting = runner.state().waiting_for.clone();
    if let WaitingFor::TargetSelection {
        ref target_slots, ..
    } = waiting
    {
        assert!(
            !target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(p1_bear)),
            "P1's creature enchanted by P0's Shielding Plax must NOT be a legal target for P1 (P0's opponent)"
        );
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(p1_unprotected_bear_1)),
            "P1's unprotected creature 1 must be a legal target for P1"
        );
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(p1_unprotected_bear_2)),
            "P1's unprotected creature 2 must be a legal target for P1"
        );
    } else {
        panic!("Expected WaitingFor::TargetSelection, got: {waiting:?}");
    }

    // Attempting to select p1_bear must fail with Illegal target
    let choose_res = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(p1_bear)),
    });
    match choose_res {
        Err(EngineError::InvalidAction(ref msg)) => {
            assert!(
                msg.contains("Illegal target"),
                "Expected illegal target rejection message, got: {msg}"
            );
        }
        Err(other) => panic!("Expected InvalidAction(Illegal target), got: {other:?}"),
        Ok(_) => panic!("P1 targeting creature enchanted by P0's Shielding Plax must fail"),
    }

    // Positive Control 2: Selecting p1_unprotected_bear_1 succeeds
    let choose_valid = runner.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(p1_unprotected_bear_1)),
    });
    assert!(
        choose_valid.is_ok(),
        "P1 selecting their own unprotected creature must succeed"
    );
}

#[test]
fn equipment_attachment_single_trigger_and_same_host_noop() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bear1 = scenario.add_creature(P0, "Grizzly Bears 1", 2, 2).id();
    let bear2 = scenario.add_creature(P0, "Grizzly Bears 2", 2, 2).id();

    let blade = scenario
        .add_artifact_from_oracle(P0, "Enormous Energy Blade", ENORMOUS_ENERGY_BLADE)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], ENORMOUS_ENERGY_BLADE)
        .id();

    let mut runner = scenario.build();

    // Bear 1 and Bear 2 start untapped
    assert!(!runner.state().objects[&bear1].tapped);
    assert!(!runner.state().objects[&bear2].tapped);

    let equip_idx = runner.state().objects[&blade]
        .abilities
        .iter()
        .position(|a| {
            a.description
                .as_deref()
                .is_some_and(|d| d.contains("Equip"))
        })
        .expect("Blade must carry an Equip activated ability");

    // 1. First Equip to Bear 1:
    // Resolves Equip, attaches to Bear 1, fires exactly 1 attached trigger which taps Bear 1.
    runner
        .activate(blade, equip_idx)
        .target_object(bear1)
        .resolve();

    assert_eq!(
        runner.state().objects[&blade].attached_to,
        Some(AttachTarget::Object(bear1)),
        "Blade must be attached to Bear 1"
    );
    assert_eq!(
        runner.state().objects[&bear1].power(Reader::Outside),
        Some(6),
        "Bear 1 must have +4/+0 (power 6)"
    );
    assert!(
        runner.state().objects[&bear1].tapped,
        "Bear 1 must be tapped by the attached trigger"
    );

    // Untap Bear 1 manually to test same-host re-equip
    runner.state_mut().objects.get_mut(&bear1).unwrap().tapped = false;
    assert!(!runner.state().objects[&bear1].tapped);

    // 2. Same-host Equip to Bear 1 (CR 701.3b):
    // Re-equipping to the same host is a no-op that does NOT emit GameEvent::Attached.
    // 0 triggers must fire, so Bear 1 must REMAIN untapped.
    runner
        .activate(blade, equip_idx)
        .target_object(bear1)
        .resolve();

    assert_eq!(
        runner.state().objects[&blade].attached_to,
        Some(AttachTarget::Object(bear1))
    );
    assert!(
        !runner.state().objects[&bear1].tapped,
        "CR 701.3b: Re-equipping to same host is a no-op and must not trigger attached ability"
    );

    // 3. Move Equip to Bear 2:
    // Attaches to Bear 2, Bear 1 loses P/T bonus, Bear 2 gets +4/+0 and becomes tapped by the 1 attached trigger.
    runner
        .activate(blade, equip_idx)
        .target_object(bear2)
        .resolve();

    assert_eq!(
        runner.state().objects[&blade].attached_to,
        Some(AttachTarget::Object(bear2))
    );
    assert_eq!(
        runner.state().objects[&bear1].power(Reader::Outside),
        Some(2),
        "Bear 1 loses P/T bonus after equipment is moved"
    );
    assert_eq!(
        runner.state().objects[&bear2].power(Reader::Outside),
        Some(6),
        "Bear 2 gets +4/+0"
    );
    assert!(
        runner.state().objects[&bear2].tapped,
        "Bear 2 must be tapped by the attached trigger upon moving equipment"
    );
}

#[test]
fn opponent_can_target_shielding_plax_with_naturalize() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest"]);

    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let naturalize = scenario
        .add_spell_to_hand(P1, "Naturalize", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Destroy target artifact or enchantment.")
        .id();

    let mut runner = scenario.build();

    // P0 enchants Bear with Shielding Plax
    runner.cast(plax).target_object(bear).resolve();

    // Give priority to P1 (opponent)
    runner.state_mut().active_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.state_mut().priority_player = P1;

    // Shielding Plax protects the enchanted creature, NOT the Aura itself.
    // P1 (opponent) casts Naturalize targeting Shielding Plax.
    runner.cast(naturalize).target_object(plax).resolve();

    // Shielding Plax is destroyed (put into graveyard)
    assert!(
        runner.state().players[0].graveyard.contains(&plax),
        "Shielding Plax should be destroyed by Naturalize and put into P0's graveyard"
    );
    assert!(
        !runner.state().battlefield.contains(&plax),
        "Shielding Plax should no longer be on the battlefield"
    );
}

/// CR 608.2k + CR 701.3d + CR 701.21a: When Grafted Wargear becomes unattached from a permanent,
/// "sacrifice that permanent" refers to the permanent it became unattached from (the former host),
/// NOT the Equipment itself.
#[test]
fn grafted_wargear_unattached_sacrifices_former_host_not_equipment() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bear1 = scenario.add_creature(P0, "Grizzly Bears 1", 2, 2).id();
    let bear2 = scenario.add_creature(P0, "Grizzly Bears 2", 2, 2).id();

    let wargear = scenario
        .add_artifact_from_oracle(P0, "Grafted Wargear", GRAFTED_WARGEAR)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], GRAFTED_WARGEAR)
        .id();

    let mut runner = scenario.build();

    let equip_idx = runner.state().objects[&wargear]
        .abilities
        .iter()
        .position(|a| {
            a.description
                .as_deref()
                .is_some_and(|d| d.contains("Equip"))
        })
        .expect("Grafted Wargear must carry an Equip activated ability");

    // 1. Equip to Bear 1:
    runner
        .activate(wargear, equip_idx)
        .target_object(bear1)
        .resolve();

    assert_eq!(
        runner.state().objects[&wargear].attached_to,
        Some(AttachTarget::Object(bear1)),
        "Grafted Wargear must be attached to Bear 1"
    );
    assert_eq!(
        runner.state().objects[&bear1].power(Reader::Outside),
        Some(5),
        "Bear 1 gets +3/+2 (power 5)"
    );
    assert_eq!(
        runner.state().objects[&bear1].toughness(Reader::Outside),
        Some(4),
        "Bear 1 gets +3/+2 (toughness 4)"
    );

    // 2. Move Equip to Bear 2:
    // Wargear becomes unattached from Bear 1 and attached to Bear 2.
    // The unattached trigger fires: "sacrifice that permanent" (CR 701.3d, CR 608.2k).
    // The former host (Bear 1) must be sacrificed (CR 701.21a), while Grafted Wargear
    // remains on the battlefield attached to Bear 2!
    runner
        .activate(wargear, equip_idx)
        .target_object(bear2)
        .resolve();

    // Bear 1 was sacrificed: in graveyard, not on battlefield
    assert!(
        runner.state().players[0].graveyard.contains(&bear1),
        "Bear 1 (former host) must be sacrificed and in graveyard"
    );
    assert!(
        !runner.state().battlefield.contains(&bear1),
        "Bear 1 must no longer be on battlefield"
    );

    // Grafted Wargear remains on battlefield and is attached to Bear 2
    assert!(
        runner.state().battlefield.contains(&wargear),
        "Grafted Wargear must remain on the battlefield, NOT be sacrificed"
    );
    assert_eq!(
        runner.state().objects[&wargear].attached_to,
        Some(AttachTarget::Object(bear2)),
        "Grafted Wargear must be attached to Bear 2"
    );

    // Bear 2 is alive on battlefield and gets +3/+2
    assert!(
        runner.state().battlefield.contains(&bear2),
        "Bear 2 must remain on the battlefield"
    );
    assert_eq!(
        runner.state().objects[&bear2].power(Reader::Outside),
        Some(5),
        "Bear 2 gets +3/+2 (power 5)"
    );
    assert_eq!(
        runner.state().objects[&bear2].toughness(Reader::Outside),
        Some(4),
        "Bear 2 gets +3/+2 (toughness 4)"
    );
}

/// CR 603.2e + CR 201.5: An Aura attaching to a player must not trigger creatures
/// with "Whenever an Aura becomes attached to this creature" (Bramble Elemental, Brood Keeper).
/// An object-source SelfRef requires an object host and never matches a player host.
#[test]
fn curse_attaching_to_player_does_not_trigger_bramble_elemental() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest"]);

    let bramble = scenario
        .add_creature_from_oracle(P0, "Bramble Elemental", 4, 4, BRAMBLE_ELEMENTAL)
        .id();

    let curse = scenario
        .add_spell_to_hand(P0, "Curse of Opulence", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura", "Curse"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant player\nWhenever enchanted player is attacked, create a Gold token. Each opponent attacking that player does the same.",
        )
        .id();

    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();

    let mut runner = scenario.build();

    // Cast Curse of Opulence targeting P1 (enchant player)
    runner.cast(curse).target_player(P1).resolve();

    // Verify Curse is attached to P1
    assert_eq!(
        runner.state().objects[&curse].attached_to,
        Some(AttachTarget::Player(P1)),
        "Curse of Opulence must be attached to P1"
    );

    // CR 603.2e + CR 201.5: Bramble Elemental must NOT trigger when an Aura attaches to a player
    assert_eq!(
        saproling_count(&runner, P0),
        0,
        "Curse attaching to a player must not trigger Bramble Elemental"
    );

    // Positive control: Cast Shielding Plax targeting Bramble Elemental
    runner.cast(plax).target_object(bramble).resolve();

    // Shielding Plax attaching to Bramble Elemental triggers it and creates exactly 2 Saprolings
    assert_eq!(
        saproling_count(&runner, P0),
        2,
        "Shielding Plax attaching to Bramble Elemental must trigger and create 2 Saprolings"
    );
}

/// CR 303.4f + CR 701.3a + CR 603.2e: When Copy Enchantment enters copying an Aura
/// with a sole legal host, it must auto-attach to that host, emit GameEvent::Attached,
/// and trigger "Whenever an Aura becomes attached to this creature".
#[test]
fn copy_enchantment_aura_sole_host_emits_attached_and_triggers_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bramble = scenario
        .add_creature_from_oracle(P0, "Bramble Elemental", 4, 4, BRAMBLE_ELEMENTAL)
        .id();

    // Opponent controls a creature with an "Enchant creature you control" Aura
    let opp_bear = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let opp_aura = {
        let mut b = scenario.add_enchantment_from_oracle(
            P1,
            "Friendly Aura",
            "Enchant creature you control\nEnchanted creature gets +1/+1.",
        );
        b.with_subtypes(vec!["Aura"]);
        b.from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature you control\nEnchanted creature gets +1/+1.",
        );
        b.id()
    };

    let copy_ench = scenario
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text(
            "You may have this enchantment enter as a copy of any enchantment on the battlefield.",
        )
        .id();

    let mut runner = scenario.build();
    // Attach opp_aura to opp_bear
    runner
        .state_mut()
        .objects
        .get_mut(&opp_aura)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(opp_bear));

    // P0 casts Copy Enchantment, choosing to copy opp_aura.
    // For P0, "Enchant creature you control" only matches Bramble Elemental (the sole creature P0 controls).
    // Copy Enchantment auto-attaches to Bramble Elemental and emits GameEvent::Attached.
    let outcome = runner
        .cast(copy_ench)
        .replacement_choice(0)
        .copy_target(opp_aura)
        .resolve();

    assert_eq!(
        runner.state().objects[&copy_ench].attached_to,
        Some(AttachTarget::Object(bramble)),
        "Copy Enchantment must auto-attach to Bramble Elemental as the sole legal host"
    );

    assert!(
        outcome.events().iter().any(|e| matches!(
            e,
            engine::types::events::GameEvent::Attached {
                attachment_id,
                target: TargetRef::Object(target_id)
            } if attachment_id == &copy_ench && target_id == &bramble
        )),
        "GameEvent::Attached must be emitted when Copy Enchantment auto-attaches"
    );

    assert_eq!(
        saproling_count(&runner, P0),
        2,
        "Bramble Elemental must create 2 Saprolings when copied Aura becomes attached"
    );
}

/// CR 303.4f + CR 701.3a + CR 603.2e: When Copy Enchantment enters copying an Aura
/// with multiple legal hosts, the game must prompt for a host choice (WaitingFor::ReturnAsAuraTarget),
/// and upon submission, emit GameEvent::Attached and trigger the creature.
#[test]
fn copy_enchantment_aura_multi_host_prompt_and_choice_emits_attached() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let bramble = scenario
        .add_creature_from_oracle(P0, "Bramble Elemental", 4, 4, BRAMBLE_ELEMENTAL)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();

    let opp_bear = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let opp_aura = {
        let mut b = scenario.add_enchantment_from_oracle(
            P1,
            "General Aura",
            "Enchant creature\nEnchanted creature gets +1/+1.",
        );
        b.with_subtypes(vec!["Aura"]);
        b.from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature\nEnchanted creature gets +1/+1.",
        );
        b.id()
    };

    let copy_ench = scenario
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text(
            "You may have this enchantment enter as a copy of any enchantment on the battlefield.",
        )
        .id();

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&opp_aura)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(opp_bear));

    // P0 casts Copy Enchantment copying opp_aura.
    // Both Bramble Elemental and Grizzly Bears (and opp_bear) are legal hosts for "Enchant creature".
    let commit = runner
        .cast(copy_ench)
        .replacement_choice(0)
        .copy_target(opp_aura);
    let _ = commit.try_resolve();

    let WaitingFor::ReturnAsAuraTarget {
        returned_id,
        legal_targets,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Expected WaitingFor::ReturnAsAuraTarget, got {:?}",
            runner.state().waiting_for
        );
    };

    assert!(legal_targets.contains(&TargetRef::Object(bramble)));
    assert!(legal_targets.contains(&TargetRef::Object(bear)));

    // Choose Bramble Elemental as the host
    let res = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bramble)),
        })
        .expect("submit aura host choice");

    assert!(
        res.events.iter().any(|e| matches!(
            e,
            engine::types::events::GameEvent::Attached {
                attachment_id,
                target: TargetRef::Object(target_id)
            } if attachment_id == &returned_id && target_id == &bramble
        )),
        "GameEvent::Attached must be emitted when host choice is submitted"
    );

    // Drive priority until stack is empty so Bramble Elemental's triggered ability resolves
    while !runner.state().stack.is_empty() {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }

    assert_eq!(
        runner.state().objects[&returned_id].attached_to,
        Some(AttachTarget::Object(bramble)),
        "Copy Enchantment must be attached to Bramble Elemental"
    );

    assert_eq!(
        saproling_count(&runner, P0),
        2,
        "Bramble Elemental must create 2 Saprolings when host is chosen and Attached is emitted"
    );
}

/// CR 701.3b: "Attaching an Aura, Equipment, or Fortification in the battlefield to the
/// object or player it's already attached to does nothing." No events are emitted and returns false.
#[test]
fn entering_aura_same_host_does_nothing_cr_701_3b() {
    let mut scenario = GameScenario::new();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let aura = scenario
        .add_enchantment_from_oracle(
            P0,
            "Aura",
            "Enchant creature\nEnchanted creature gets +1/+1.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let curse = scenario
        .add_enchantment_from_oracle(P0, "Curse", "Enchant player")
        .with_subtypes(vec!["Aura", "Curse"])
        .id();

    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.objects.get_mut(&aura).unwrap().attached_to = Some(AttachTarget::Object(bear));
    state.objects.get_mut(&curse).unwrap().attached_to = Some(AttachTarget::Player(P1));

    // 1. Same object host:
    let mut events = Vec::new();
    let attached =
        engine::game::effects::attach::attach_to_with_events(state, aura, bear, &mut events);
    assert!(
        !attached,
        "Attaching to same object host must return false (does nothing)"
    );
    assert!(
        events.is_empty(),
        "CR 701.3b: Attaching to same object host must emit zero events"
    );

    // 2. Same player host:
    let mut player_events = Vec::new();
    let player_attached = engine::game::effects::attach::attach_to_player_with_events(
        state,
        curse,
        P1,
        &mut player_events,
    );
    assert!(
        !player_attached,
        "Attaching to same player host must return false (does nothing)"
    );
    assert!(
        player_events.is_empty(),
        "CR 701.3b: Attaching to same player host must emit zero events"
    );
}

/// CR 701.3a + CR 701.3b: Attaching an Aura to an illegal host does nothing.
/// No events are emitted and returns false.
#[test]
fn entering_aura_rejected_host_control() {
    let mut scenario = GameScenario::new();
    let artifact = scenario
        .add_artifact_from_oracle(P0, "Sol Ring", "{T}: Add {C}{C}.")
        .id();
    let aura = {
        let mut b = scenario.add_enchantment_from_oracle(
            P0,
            "Aura",
            "Enchant creature\nEnchanted creature gets +1/+1.",
        );
        b.with_subtypes(vec!["Aura"]);
        b.from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature\nEnchanted creature gets +1/+1.",
        );
        b.id()
    };

    let mut runner = scenario.build();
    let state = runner.state_mut();

    // 1. "Enchant creature" attempted on non-creature artifact:
    let mut events = Vec::new();
    let attached =
        engine::game::effects::attach::attach_to_with_events(state, aura, artifact, &mut events);
    assert!(
        !attached,
        "Attaching 'Enchant creature' Aura to an artifact must return false"
    );
    assert!(
        events.is_empty(),
        "Illegal object attachment must emit zero events"
    );

    // 2. "Enchant creature" attempted on a player:
    let mut player_events = Vec::new();
    let player_attached = engine::game::effects::attach::attach_to_player_with_events(
        state,
        aura,
        P1,
        &mut player_events,
    );
    assert!(
        !player_attached,
        "Attaching 'Enchant creature' Aura to a player must return false"
    );
    assert!(
        player_events.is_empty(),
        "Illegal player attachment must emit zero events"
    );

    // 3. CR 303.4d: Attaching an Aura to itself must return false
    let mut self_events = Vec::new();
    let self_attached =
        engine::game::effects::attach::attach_to_with_events(state, aura, aura, &mut self_events);
    assert!(
        !self_attached,
        "CR 303.4d: Attaching an Aura to itself must return false"
    );
    assert!(
        self_events.is_empty(),
        "Self attachment must emit zero events"
    );
}

/// CR 303.4g + CR 701.3b: When Copy Enchantment enters copying an Aura but has no legal host,
/// it does not attach and emits zero Attached events.
#[test]
fn copy_enchantment_aura_no_legal_host_does_not_attach() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    // Opponent controls a creature with an "Enchant creature you control" Aura
    let opp_bear = scenario.add_creature(P1, "Opponent Bear", 2, 2).id();
    let opp_aura = {
        let mut b = scenario.add_enchantment_from_oracle(
            P1,
            "Friendly Aura",
            "Enchant creature you control\nEnchanted creature gets +1/+1.",
        );
        b.with_subtypes(vec!["Aura"]);
        b.from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature you control\nEnchanted creature gets +1/+1.",
        );
        b.id()
    };

    // P0 controls NO creatures at all.
    let copy_ench = scenario
        .add_spell_to_hand(P0, "Copy Enchantment", false)
        .as_enchantment()
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text(
            "You may have this enchantment enter as a copy of any enchantment on the battlefield.",
        )
        .id();

    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&opp_aura)
        .unwrap()
        .attached_to = Some(AttachTarget::Object(opp_bear));

    // P0 casts Copy Enchantment copying opp_aura ("Enchant creature you control").
    // P0 has NO creatures, so there are 0 legal hosts (CR 303.4g).
    let outcome = runner
        .cast(copy_ench)
        .replacement_choice(0)
        .copy_target(opp_aura)
        .resolve();

    // CR 303.4g: Aura does not attach to anything
    assert_eq!(
        runner.state().objects[&copy_ench].attached_to,
        None,
        "Copy Enchantment must not attach when there is no legal host"
    );

    // No Attached event is emitted
    assert!(
        !outcome
            .events()
            .iter()
            .any(|e| matches!(e, engine::types::events::GameEvent::Attached { .. })),
        "No Attached event must be emitted when no host is legal"
    );
}

/// CR 611.3a + CR 109.5: synthetic accepted-grammar discriminator, not a
/// printed-card claim. No printed card has a conditional ("as long as ...")
/// opponent-scoped targeting restriction; the nearest printed cards are the
/// unconditional Shielding Plax and Canopy Cover. An attached targeting
/// prohibition follows the Aura controller's live Island condition through
/// production targeting and bounce.
#[test]
fn gated_attached_targeting_allows_after_the_condition_ceases() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Forest", "Forest", "Forest"]);
    scenario.with_library_top(P1, &["Forest", "Forest", "Forest"]);
    let island = scenario.add_basic_land(P0, ManaColor::Blue);
    let protected = scenario.add_creature(P0, "Condition Host", 2, 2).id();
    // Two unprotected siblings: a lone legal assignment is auto-selected before
    // the interactive target prompt, so the exclusion assertions below would
    // never be reached.
    let bystander = scenario.add_creature(P0, "Target Reach Control", 2, 2).id();
    let second_bystander = scenario
        .add_creature(P0, "Second Target Reach Control", 2, 2)
        .id();
    let aura = scenario.add_spell_to_hand(P0, "Conditional Targeting Probe", false)
        .as_enchantment().with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], "Enchant creature\nEnchanted creature can't be the target of spells or abilities your opponents control as long as you control an Island.")
        .id();
    let tap = scenario
        .add_spell_to_hand(P1, "Targeting Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Tap target creature.")
        .id();
    let bounce = scenario
        .add_spell_to_hand(P1, "Condition Removal Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Return target land to its owner's hand.")
        .id();
    let mut runner = scenario.build();
    runner.cast(aura).target_object(protected).resolve();
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(protected))
    );
    assert!(
        runner.state().objects[&aura]
            .static_definitions
            .iter_unchecked()
            .any(|def| matches!(
                def.mode,
                StaticMode::CantBeTargeted {
                    who: ProhibitionScope::Opponents,
                    by: None,
                }
            ) && def.condition.is_some()),
        "the actual cast Aura must carry the conditional scoped restriction"
    );
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .act(GameAction::CastSpell {
            object_id: tap,
            card_id: runner.state().objects[&tap].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!("must reach production target selection")
    };
    for sibling in [bystander, second_bystander] {
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(sibling)),
            "nonempty sibling targets guard the negative"
        );
    }
    assert!(!target_slots[0]
        .legal_targets
        .contains(&TargetRef::Object(protected)));
    assert!(runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(protected))
        })
        .is_err());
    runner.act(GameAction::CancelCast).unwrap();
    runner.cast(bounce).target_object(island).resolve();
    assert_eq!(runner.state().objects[&island].zone, Zone::Hand);
    assert!(!runner.state().objects[&protected].tapped);
    runner.cast(tap).target_object(protected).resolve();
    assert!(
        runner.state().objects[&protected].tapped,
        "the same opponent spell must resolve on the host after the gate ceases"
    );
}

/// Vines of Vastwood (verified Scryfall Oracle): "Target creature can't be the
/// target of spells or abilities your opponents control this turn."
///
/// CR 109.5: "your" refers to the controller of the spell that created the
/// effect. When P0 casts Vines on P1's creature, the restriction is granted onto
/// that creature, but it still prohibits P0's opponents (P1), not the creature
/// controller's opponents (P0): P1 can't target its own creature, while P0 can.
#[test]
fn vines_of_vastwood_scopes_opponents_from_its_caster() {
    const VINES_OF_VASTWOOD: &str = "Kicker {G}
Target creature can't be the target of spells or abilities your opponents control this turn. If this spell was kicked, that creature gets +4/+4 until end of turn.";

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p1_creature = scenario.add_creature(P1, "Opposing Bear", 2, 2).id();
    // Two untouched bystanders keep P1's target prompt interactive (a lone legal
    // assignment is auto-selected before the prompt).
    let bystander = scenario.add_creature(P1, "Bystander Bear", 2, 2).id();
    let second_bystander = scenario.add_creature(P1, "Second Bystander", 2, 2).id();
    let vines = scenario
        .add_spell_to_hand(P0, "Vines of Vastwood", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text(VINES_OF_VASTWOOD)
        .id();
    let p0_tap = scenario
        .add_spell_to_hand(P0, "Caster Tap Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Tap target creature.")
        .id();
    let p1_tap = scenario
        .add_spell_to_hand(P1, "Controller Tap Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Tap target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(vines).target_object(p1_creature).resolve();

    // CR 611.2c + CR 613.11: the prohibition is a resolution-created rule effect
    // read off its transient effect, anchored to the caster (CR 109.5). It is NOT
    // an ability on the creature.
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|tce| tce.controller == P0
                && tce.modifications.iter().any(|m| matches!(
                    m,
                    engine::types::ability::ContinuousModification::AddStaticMode {
                        mode: StaticMode::CantBeTargeted {
                            who: ProhibitionScope::Opponents,
                            by: None,
                        }
                    }
                ))),
        "Vines must install an opponent-scoped CantBeTargeted transient effect controlled by its caster"
    );
    assert!(
        !runner.state().objects[&p1_creature]
            .static_definitions
            .iter_unchecked()
            .any(|def| matches!(def.mode, StaticMode::CantBeTargeted { .. })),
        "the restriction must not be an ability on the creature"
    );

    // P1, the creature's controller and Vines' caster's opponent, can't target it.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner
        .act(GameAction::CastSpell {
            object_id: p1_tap,
            card_id: runner.state().objects[&p1_tap].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!("P1's spell must reach production target selection")
    };
    for sibling in [bystander, second_bystander] {
        assert!(
            target_slots[0]
                .legal_targets
                .contains(&TargetRef::Object(sibling)),
            "nonempty sibling targets guard the negative"
        );
    }
    assert!(
        !target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(p1_creature)),
        "P1 is an opponent of Vines' caster and must not be able to target the creature"
    );
    runner.act(GameAction::CancelCast).unwrap();

    // P0, Vines' caster, is not prohibited and can target the opposing creature.
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    runner.cast(p0_tap).target_object(p1_creature).resolve();
    assert!(
        runner.state().objects[&p1_creature].tapped,
        "Vines' caster must be able to target the creature it protected"
    );
}

// ---------------------------------------------------------------------------
// Source-kind qualifiers fail closed; temporary restrictions are transient rules
// ---------------------------------------------------------------------------

const SPECTRAL_SHIELD: &str =
    "Enchant creature\nEnchanted creature gets +0/+2 and can't be the target of spells.";
const VINES: &str = "Kicker {G}
Target creature can't be the target of spells or abilities your opponents control this turn. If this spell was kicked, that creature gets +4/+4 until end of turn.";
const VEILSTONE_AMULET: &str = "Whenever you cast a spell, creatures you control can't be the targets of spells or abilities your opponents control this turn.";

/// Production target announcement: `player` begins `action`, the prompt's legal
/// targets are read, and the cast/activation is cancelled.
fn announced_legal_targets(
    runner: &mut GameRunner,
    player: PlayerId,
    action: GameAction,
) -> Vec<ObjectId> {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
    runner.act(action).expect("announcement must start");
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected production target selection, got {:?}",
            runner.state().waiting_for
        )
    };
    let legal = target_slots[0]
        .legal_targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    runner.act(GameAction::CancelCast).unwrap();
    legal
}

fn cast_action(runner: &GameRunner, object_id: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id,
        card_id: runner.state().objects[&object_id].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn tap_object(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

/// Spectral Shield (verified Scryfall Oracle): "Enchanted creature gets +0/+2 and
/// can't be the target of spells." Royal Assassin: "{T}: Destroy target tapped
/// creature." CR 115.1a / CR 115.1c: only SPELLS are prohibited, so an activated
/// ability may still target the enchanted creature. The unqualified Shielding Plax
/// ("spells or abilities your opponents control") control still blocks it.
#[test]
fn royal_assassin_can_target_creature_enchanted_by_spectral_shield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Shielding Plax's ETB draw must not deck P0.
    scenario.with_library_top(P0, &["Forest"]);
    let shielded = scenario.add_creature(P0, "Shield Host", 2, 2).id();
    let plaxed = scenario.add_creature(P0, "Plax Host", 2, 2).id();
    let decoy = scenario.add_creature(P0, "Tapped Decoy", 2, 2).id();
    let assassin = scenario
        .add_creature(P1, "Royal Assassin", 1, 1)
        .from_oracle_text("{T}: Destroy target tapped creature.")
        .id();
    let shield = scenario
        .add_spell_to_hand(P0, "Spectral Shield", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SPECTRAL_SHIELD)
        .id();
    let plax = scenario
        .add_spell_to_hand(P0, "Shielding Plax", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], SHIELDING_PLAX)
        .id();
    let mut runner = scenario.build();
    runner.cast(shield).target_object(shielded).resolve();
    runner.cast(plax).target_object(plaxed).resolve();
    for id in [shielded, plaxed, decoy] {
        tap_object(&mut runner, id);
    }

    let legal = announced_legal_targets(
        &mut runner,
        P1,
        GameAction::ActivateAbility {
            source_id: assassin,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        },
    );
    assert!(legal.contains(&decoy), "nonempty control: {legal:?}");
    assert!(
        legal.contains(&shielded),
        "a spells-only Aura must not stop an activated ability from targeting: {legal:?}"
    );
    assert!(
        !legal.contains(&plaxed),
        "the unqualified restriction must still block an opponent's targeted ability: {legal:?}"
    );
}

/// Veilstone Amulet (verified Scryfall Oracle): "Whenever you cast a spell,
/// creatures you control can't be the targets of spells or abilities your
/// opponents control this turn."
///
/// CR 611.2c + CR 613.11: the effect modifies the rules, so a creature that
/// enters AFTER the trigger resolves is protected too. It expires at end of turn;
/// P0's own spells are unaffected (CR 109.5).
#[test]
fn veilstone_amulet_protects_creatures_entering_later_and_expires() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let existing = scenario.add_creature(P0, "Existing Bear", 2, 2).id();
    let enemy_a = scenario.add_creature(P1, "Enemy A", 2, 2).id();
    let enemy_b = scenario.add_creature(P1, "Enemy B", 2, 2).id();
    scenario.add_artifact_from_oracle(P0, "Veilstone Amulet", VEILSTONE_AMULET);
    let maker = scenario
        .add_artifact_from_oracle(
            P0,
            "Token Maker",
            "{0}: Create a 2/2 green Bear creature token.",
        )
        .id();
    let trigger_spell = scenario
        .add_spell_to_hand(P0, "Trigger Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("You gain 1 life.")
        .id();
    let p0_tap = scenario
        .add_spell_to_hand(P0, "Own Tap Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Tap target creature.")
        .id();
    let p1_tap = scenario
        .add_spell_to_hand(P1, "Opposing Tap Probe", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Tap target creature.")
        .id();
    let mut runner = scenario.build();

    runner.cast(trigger_spell).resolve();
    // The token enters AFTER the Amulet's trigger resolved, via an ability (no cast).
    let before: Vec<_> = runner.state().battlefield.iter().copied().collect();
    runner.activate(maker, 0).resolve();
    let token = *runner
        .state()
        .battlefield
        .iter()
        .find(|id| !before.contains(id))
        .expect("the token must have entered");

    let action = cast_action(&runner, p1_tap);
    let legal = announced_legal_targets(&mut runner, P1, action);
    assert!(
        legal.contains(&enemy_a) && legal.contains(&enemy_b),
        "{legal:?}"
    );
    assert!(
        !legal.contains(&existing),
        "creature already present: {legal:?}"
    );
    assert!(
        !legal.contains(&token),
        "a creature entering after the trigger resolved must be protected (CR 611.2c): {legal:?}"
    );

    // P0's own spell is unaffected.
    let action = cast_action(&runner, p0_tap);
    let own = announced_legal_targets(&mut runner, P0, action);
    assert!(own.contains(&existing) && own.contains(&token), "{own:?}");

    // CR 514.2: the effect ends with the turn. P0 controls creatures, so the walk
    // to the next upkeep declares no attackers when asked.
    for _ in 0..4 {
        runner.advance_to_upkeep();
        if runner.state().phase == Phase::Upkeep {
            break;
        }
        runner
            .declare_attackers(&[])
            .expect("declaring no attackers must be legal");
    }
    assert_eq!(
        runner.state().phase,
        Phase::Upkeep,
        "must reach next upkeep"
    );
    let action = cast_action(&runner, p1_tap);
    let legal = announced_legal_targets(&mut runner, P1, action);
    assert!(
        legal.contains(&existing) && legal.contains(&token),
        "the Amulet's effect must expire: {legal:?}"
    );
}

/// CR 109.2 + CR 109.2b: "creatures you control" in Veilstone Amulet's effect is
/// an unzoned card-type description, so it means creatures on the battlefield. A
/// creature SPELL on the stack is not one, even while the Amulet trigger that
/// cast it resolves: an opponent's "Counter target creature spell" may still
/// target it, and the spell is countered.
#[test]
fn veilstone_amulet_does_not_protect_the_triggering_creature_spell_on_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_basic_land(P1, ManaColor::Blue);
    scenario.add_artifact_from_oracle(P0, "Veilstone Amulet", VEILSTONE_AMULET);
    let bear = scenario
        .add_creature_to_hand(P0, "Grizzly Probe", 2, 2)
        .id();
    let essence_scatter = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Essence Scatter",
            true,
            "Counter target creature spell.",
        )
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![engine::types::mana::ManaCostShard::Blue],
        })
        .id();
    let mut runner = scenario.build();

    // P0 casts the creature spell; the Amulet trigger goes on top of it.
    let bear_card = runner.state().objects[&bear].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: bear,
            card_id: bear_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the creature spell");
    // Resolve the Amulet trigger only; the creature spell stays on the stack.
    for _ in 0..4 {
        if runner.state().stack.len() == 1 {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only the creature spell remains"
    );
    assert_eq!(runner.state().objects[&bear].zone, Zone::Stack);

    // The Amulet's effect is live, but P1 may still target the creature spell.
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority, got {:?}",
        runner.state().waiting_for
    );
    // Production cast: the sole legal target is auto-selected.
    runner
        .act(cast_action(&runner, essence_scatter))
        .expect("Essence Scatter must be castable at the creature spell");
    assert_eq!(
        runner.state().stack.len(),
        2,
        "Essence Scatter is on the stack above the creature spell"
    );
    let scatter_targets = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == essence_scatter)
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone())
        .unwrap_or_default();
    assert_eq!(
        scatter_targets,
        vec![TargetRef::Object(bear)],
        "a creature spell is not a battlefield creature (CR 109.2), so the Amulet's          effect does not make it an illegal target"
    );
    for _ in 0..8 {
        if runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().objects[&bear].zone, Zone::Graveyard);
    assert!(!runner.state().battlefield.contains(&bear));
}

/// Vines of Vastwood: the restriction is bound to the recipient's incarnation and
/// is not an ability. Turn to Frog ("loses all abilities", cast later) does not
/// clear it; a blink makes a new object (CR 400.7) and ends it; it expires at end
/// of turn.
#[test]
fn vines_survives_ability_removal_ends_on_blink_and_expires() {
    for scenario_kind in ["ability_removal", "blink", "expiry"] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let protected = scenario.add_creature(P1, "Opposing Bear", 2, 2).id();
        let bystander = scenario.add_creature(P1, "Bystander A", 2, 2).id();
        let second = scenario.add_creature(P1, "Bystander B", 2, 2).id();
        let vines = scenario
            .add_spell_to_hand(P0, "Vines of Vastwood", true)
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text(VINES)
            .id();
        let frog = scenario
            .add_spell_to_hand(P0, "Turn to Frog", true)
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text("Until end of turn, target creature loses all abilities and becomes a blue Frog with base power and toughness 1/1.")
            .id();
        let blink = scenario
            .add_spell_to_hand(P0, "Flicker Probe", true)
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text("Exile target creature, then return it to the battlefield under its owner's control.")
            .id();
        let p1_tap = scenario
            .add_spell_to_hand(P1, "Opposing Tap Probe", true)
            .with_mana_cost(ManaCost::generic(0))
            .from_oracle_text("Tap target creature.")
            .id();
        let mut runner = scenario.build();

        runner.cast(vines).target_object(protected).resolve();
        let action = cast_action(&runner, p1_tap);
        let legal = announced_legal_targets(&mut runner, P1, action);
        assert!(
            legal.contains(&bystander) && legal.contains(&second),
            "{legal:?}"
        );
        assert!(
            !legal.contains(&protected),
            "{scenario_kind}: Vines protects: {legal:?}"
        );

        runner.state_mut().active_player = P0;
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        match scenario_kind {
            "ability_removal" => {
                runner.cast(frog).target_object(protected).resolve();
                assert!(
                    runner.state().objects[&protected]
                        .card_types
                        .subtypes
                        .iter()
                        .any(|t| t == "Frog"),
                    "the ability-removal effect must have applied"
                );
                let action = cast_action(&runner, p1_tap);
                let legal = announced_legal_targets(&mut runner, P1, action);
                assert!(
                    !legal.contains(&protected),
                    "later ability removal must not clear Vines' rule effect: {legal:?}"
                );
            }
            "blink" => {
                runner.cast(blink).target_object(protected).resolve();
                let action = cast_action(&runner, p1_tap);
                let legal = announced_legal_targets(&mut runner, P1, action);
                assert!(
                    legal.contains(&protected),
                    "CR 400.7: the blinked creature is a new object, no longer protected: {legal:?}"
                );
            }
            _ => {
                runner.advance_to_upkeep();
                let action = cast_action(&runner, p1_tap);
                let legal = announced_legal_targets(&mut runner, P1, action);
                assert!(legal.contains(&protected), "Vines must expire: {legal:?}");
            }
        }
    }
}

/// Tomik, Distinguished Advokist's targeting clause protects lands (CR 109.2a),
/// not Tomik itself: an opponent can legally target Tomik with removal.
/// Oracle text confirmed against the card database.
const TOMIK: &str = "Flying
Lands on the battlefield and land cards in graveyards can't be the targets of spells or abilities your opponents control.
Your opponents can't play land cards from graveyards.";

#[test]
fn opponent_can_target_tomik_with_removal() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let tomik = scenario
        .add_creature_from_oracle(P0, "Tomik, Distinguished Advokist", 3, 3, TOMIK)
        .id();

    let shock = scenario
        .add_spell_to_hand(P1, "Shock", false)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text("Shock deals 2 damage to any target.")
        .id();

    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.state_mut().priority_player = P1;

    runner
        .act(GameAction::CastSpell {
            object_id: shock,
            card_id: runner.state().objects[&shock].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting must reach target selection");

    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected target selection, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(tomik)),
        "Tomik itself is targetable by an opponent: {:?}",
        target_slots[0].legal_targets
    );
}

const GROUND_SEAL: &str = "Cards in graveyards can't be the targets of spells or abilities.\nWhen this enchantment enters, draw a card.";
const GRAVEYARD_RETURN: &str = "Return target creature card from a graveyard to its owner's hand.";
/// Murder (verified against card-data.json): unqualified creature removal.
const MURDER: &str = "Destroy target creature.";
const CREATURE_SHIELD: &str =
    "Creatures you control can't be the targets of spells or abilities your opponents control.";

/// Production cast by `player`: the objects the spell may legally target. Exactly
/// the refusal "No legal targets available" yields none (any other error
/// panics); a sole legal
/// target is auto-selected and read back off the stack entry.
fn cast_legal_targets(runner: &mut GameRunner, player: PlayerId, spell: ObjectId) -> Vec<ObjectId> {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
    let action = cast_action(runner, spell);
    match runner.act(action) {
        Ok(_) => {}
        // The announcement itself is refused: no legal target exists.
        Err(EngineError::ActionNotAllowed(message)) if message == "No legal targets available" => {
            return vec![];
        }
        Err(other) => panic!("unexpected cast failure: {other:?}"),
    }
    let objects = |targets: &[TargetRef]| -> Vec<ObjectId> {
        targets
            .iter()
            .filter_map(|t| match t {
                TargetRef::Object(id) => Some(*id),
                TargetRef::Player(_) => None,
            })
            .collect()
    };
    // Completion boundary: target selection was reached (its candidates), or a
    // sole legal target was auto-selected and the spell is on the stack. Any
    // other wait state is a test failure, never an empty answer.
    if let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone() {
        return objects(&target_slots[0].legal_targets);
    }
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == spell)
        .unwrap_or_else(|| {
            panic!(
                "cast neither reached target selection nor put the spell on the stack: {:?}",
                runner.state().waiting_for
            )
        });
    objects(&entry.ability().expect("spell ability").targets)
}

/// P1 announces a graveyard-targeting spell with P0's creature card in P0's
/// graveyard and `battlefield_static` (if any) on P0's battlefield; returns the
/// announced legal targets, with the creature card's id.
fn graveyard_return_targets(
    battlefield_static: Option<(&str, &str)>,
) -> (Vec<ObjectId>, ObjectId, ObjectId) {
    spell_targets(battlefield_static, "Graveyard Return", GRAVEYARD_RETURN)
}

/// P1 casts the instant `spell_name` (`spell_oracle`) with P0's creature card in
/// P0's graveyard, P0's creature on the battlefield, and `battlefield_static`
/// (if any) on P0's battlefield; returns the legal targets, the graveyard
/// card's id and the battlefield creature's id.
fn spell_targets(
    battlefield_static: Option<(&str, &str)>,
    spell_name: &str,
    spell_oracle: &str,
) -> (Vec<ObjectId>, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario
        .add_creature_to_graveyard(P0, "Dead Bear", 2, 2)
        .id();
    let on_battlefield = scenario.add_creature(P0, "Live Bear", 2, 2).id();
    if let Some((name, text)) = battlefield_static {
        scenario.add_enchantment_from_oracle(P0, name, text);
    }
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, spell_name, true, spell_oracle)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut runner = scenario.build();
    let legal = cast_legal_targets(&mut runner, P1, spell);
    (legal, card, on_battlefield)
}

/// Ground Seal (CR 113.6: the battlefield source functions; the candidate is in
/// the graveyard): a graveyard card is not a legal target.
#[test]
fn ground_seal_stops_targeting_cards_in_graveyards() {
    let (legal, card, _) = graveyard_return_targets(Some(("Ground Seal", GROUND_SEAL)));
    assert!(!legal.contains(&card), "sealed graveyard card: {legal:?}");
}

#[test]
fn graveyard_card_is_targetable_without_ground_seal() {
    let (legal, card, _) = graveyard_return_targets(None);
    assert!(legal.contains(&card), "positive control: {legal:?}");
}

/// CR 109.2: "creatures you control" describes permanents. The static really
/// protects a battlefield creature from Murder (control), yet does not protect a
/// creature card in a graveyard from a graveyard-targeting spell.
#[test]
fn zoneless_creature_static_does_not_protect_graveyard_card() {
    let shield = Some(("Creature Shield", CREATURE_SHIELD));
    let (murder_legal, _, on_battlefield) = spell_targets(shield, "Murder", MURDER);
    assert!(
        !murder_legal.contains(&on_battlefield),
        "control: the static must protect the battlefield creature: {murder_legal:?}"
    );
    let (legal, card, _) = graveyard_return_targets(shield);
    assert!(legal.contains(&card), "graveyard card: {legal:?}");
}

/// Ground Seal names graveyards only; battlefield creatures stay targetable.
#[test]
fn ground_seal_does_not_protect_battlefield_creatures() {
    let (legal, _, on_battlefield) =
        spell_targets(Some(("Ground Seal", GROUND_SEAL)), "Murder", MURDER);
    assert!(
        legal.contains(&on_battlefield),
        "battlefield creature: {legal:?}"
    );
}

/// Rewrites every serialized `CantBeTargeted` static to the shape a v0.125.0
/// writer persisted: the bare unit string for the mode and the historical
/// `SelfRef` subject its parser bound for "Cards in graveyards can't be the
/// targets of spells or abilities." (Ground Seal was a recorded
/// `wrong_object` misparse when that writer shipped). Returns how many
/// statics were rewritten.
fn downgrade_cant_be_targeted_to_released_form(value: &mut serde_json::Value) -> usize {
    match value {
        serde_json::Value::Object(map) => {
            let mut rewritten = 0;
            if map.get("mode").is_some_and(|mode| {
                mode.as_object()
                    .is_some_and(|inner| inner.len() == 1 && inner.contains_key("CantBeTargeted"))
            }) {
                map.insert("mode".into(), "CantBeTargeted".into());
                map.insert("affected".into(), serde_json::json!({"type": "SelfRef"}));
                rewritten += 1;
            }
            rewritten
                + map
                    .values_mut()
                    .map(downgrade_cant_be_targeted_to_released_form)
                    .sum::<usize>()
        }
        serde_json::Value::Array(items) => items
            .iter_mut()
            .map(downgrade_cant_be_targeted_to_released_form)
            .sum(),
        _ => 0,
    }
}

/// Drive the prompts until the stack is empty, paying the optional {2} of
/// Mirrorworks, with production actions only.
fn settle_mirrorworks_copy(runner: &mut GameRunner) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0, "Mirrorworks's controller decides");
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("pay for the copy");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("resolve the stack");
            }
            other => panic!("unexpected prompt while copying: {other:?}"),
        }
    }
    panic!(
        "the Mirrorworks copy never settled: {:?}",
        runner.state().waiting_for
    );
}

/// CR 702.18a + CR 707.2: a save written by v0.125.0 after Mirrorworks copied
/// Silent Gravestone persists the token's characteristics with the bare
/// unit-form `CantBeTargeted` and the subject the released parser bound (the
/// copy itself). The copy token is restored through the production save path
/// (`PersistedGameState` decode, `prepare_for_restore`, card-database
/// rehydration), which preserves a token's serialized characteristics rather
/// than re-deriving them from the printed card. With the original gone, the
/// token keeps an executable blanket prohibition: Naturalize cannot target it.
///
/// Historical-filter treatment (chosen, asserted here): the persisted `affected`
/// filter is NOT re-derived, so the restored rule binds exactly what the
/// released engine bound (the copy itself); cards in graveyards stay
/// targetable by Raise Dead, as they were in the saved game. Keeping that
/// subject is an application save-compatibility decision (the decoder in
/// `phase-ast` `deserialize_static_mode_fwd`): the migration repairs only the
/// mode the released writer could not round-trip and leaves the rest of the
/// saved game as it was. No CR rule requires keeping the released parser's
/// erroneous `SelfRef` subject; Silent Gravestone's Oracle text protects
/// "Cards in graveyards".
#[test]
fn released_save_of_mirrorworks_copy_restores_executable_restriction() {
    let db = crate::support::shared_card_db().expect("the checked-in fixture contains the cards");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mirrorworks = scenario.add_real_card(P0, "Mirrorworks", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    let gravestone = scenario.add_real_card(P0, "Silent Gravestone", Zone::Hand, db);
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario.add_basic_land(P1, ManaColor::Black);
    let naturalize = scenario.add_real_card(P1, "Naturalize", Zone::Hand, db);
    let raise_dead = scenario.add_real_card(P1, "Raise Dead", Zone::Hand, db);
    let dead_bear = scenario
        .add_creature_to_graveyard(P1, "Dead Bear", 2, 2)
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    // Production actions: cast Silent Gravestone; Mirrorworks's entry trigger
    // offers the {2} payment, which creates the token copy.
    let action = cast_action(&runner, gravestone);
    runner.act(action).expect("cast Silent Gravestone");
    settle_mirrorworks_copy(&mut runner);
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].is_token)
        .expect("Mirrorworks created a token copy");
    assert_eq!(runner.state().objects[&token].name, "Silent Gravestone");
    assert!(runner.state().objects[&token].printed_ref.is_some());

    // Remove the original so only the copy can supply the restriction.
    let mut events = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), gravestone, Zone::Exile, &mut events);
    assert!(!runner.state().battlefield.contains(&gravestone));

    let live = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the board serializes");
    let mut saved: serde_json::Value = serde_json::from_str(&live).expect("save is JSON");
    assert!(
        downgrade_cant_be_targeted_to_released_form(&mut saved) > 0,
        "the board must carry the token's CantBeTargeted static it downgrades"
    );
    let json = serde_json::to_string(&saved).expect("released-form save serializes");

    let restored = serde_json::from_str::<PersistedGameState>(&json)
        .expect("the released save decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("the released save is admissible")
        .finalize_after_rehydration(|state| {
            engine::game::rehydrate_game_from_card_db(state, db);
            Ok(())
        })
        .expect("the rehydrated save is publishable");

    let token_obj = &restored.objects[&token];
    assert!(token_obj.is_token, "the copy is still a token");
    assert!(
        token_obj
            .static_definitions
            .iter_unchecked()
            .any(|def| matches!(
                def.mode,
                StaticMode::CantBeTargeted {
                    who: ProhibitionScope::AllPlayers,
                    by: None,
                }
            ) && def.affected == Some(TargetFilter::SelfRef)),
        "unit-form mode restores executable; historical subject preserved: {:?}",
        token_obj.static_definitions
    );

    // Each probe starts from the restored state: a sole legal target is
    // auto-selected and would leave the spell on the stack.
    let mut runner = GameRunner::from_state(restored.clone());
    let legal = cast_legal_targets(&mut runner, P1, naturalize);
    assert!(
        legal.contains(&mirrorworks),
        "positive control: Naturalize can target Mirrorworks: {legal:?}"
    );
    assert!(
        !legal.contains(&token),
        "the restored copy keeps its executable restriction: {legal:?}"
    );
    let mut runner = GameRunner::from_state(restored);
    let graveyard_legal = cast_legal_targets(&mut runner, P1, raise_dead);
    assert!(
        graveyard_legal.contains(&dead_bear),
        "historical filter is not re-derived: graveyard cards stay targetable: {graveyard_legal:?}"
    );
}

const SPECIES_8472: &str = "Strange new worlds — When this creature enters, you gain life equal to the number of differently named lands you control.\nThis creature can't be blocked by artifact creatures.\nThis creature can't be the target of abilities from artifact sources your opponents control.";
const ARTIFACT_WARD: &str = "Enchant creature\nEnchanted creature can't be blocked by artifact creatures.\nPrevent all damage that would be dealt to enchanted creature by artifact sources.\nEnchanted creature can't be the target of abilities from artifact sources.";
const MERCENARY_INFORMER: &str = "This creature can't be the target of black spells or abilities from black sources.\n{2}{W}: Put target nontoken Mercenary on the bottom of its owner's library.";
const REBEL_INFORMER: &str = "This creature can't be the target of white spells or abilities from white sources.\n{3}: Put target nontoken Rebel on the bottom of its owner's library.";
const SUQATA_FIREWALKER: &str = "This creature can't be the target of red spells or abilities from red sources.\n{T}: This creature deals 1 damage to any target.";
const GAEAS_REVENGE: &str = "This spell can't be countered.\nHaste\nThis creature can't be the target of nongreen spells or abilities from nongreen sources.";
const SPELLBANE_CENTAUR: &str =
    "Creatures you control can't be the targets of blue spells or abilities from blue sources.";
const THRUN_BREAKER: &str = "This spell can't be countered.\nTrample\nThrun can't be the target of nongreen spells your opponents control or abilities from nongreen sources your opponents control.\nDuring your turn, Thrun has indestructible.";

const ICY_MANIPULATOR: &str = "{1}, {T}: Tap target artifact, creature, or land.";
const PINGER: &str = "{T}: This creature deals 1 damage to any target.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const SHORT_SWORD: &str = "Equipped creature gets +1/+1.\nEquip {1} ({1}: Attach to target creature you control. Equip only as a sorcery.)";
const LOCUTUS: &str = "Artifact creatures you control get +1/+1.\n{W}{B}, Discard this card: It deals 2 damage to target creature. You gain 2 life.";
const WORD_OF_SEIZING: &str = "Split second (As long as this spell is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nUntap target permanent and gain control of it until end of turn. It gains haste until end of turn.";

fn fund(scenario: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        mana.iter()
            .map(|&ty| ManaUnit::new(ty, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn free_instant(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    color: ManaColor,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(ManaCost::generic(0))
        .with_color(vec![color])
        .id()
}

fn word_of_seizing(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand(player, "Word of Seizing", true)
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Split second"], WORD_OF_SEIZING)
        .with_color(vec![ManaColor::Red])
        .id()
}

fn free_aura(scenario: &mut GameScenario, player: PlayerId, name: &str, text: &str) -> ObjectId {
    scenario
        .add_spell_to_hand(player, name, false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(ManaCost::generic(0))
        .from_oracle_text_with_keywords(&["Enchant"], text)
        .with_color(vec![ManaColor::White])
        .id()
}

fn species(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Species 8472", 7, 5, SPECIES_8472)
        .with_color(vec![ManaColor::Green])
        .id()
}

fn short_sword(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_artifact_from_oracle(player, "Short Sword", SHORT_SWORD)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text_with_keywords(&["Equip"], SHORT_SWORD)
        .id()
}

fn activate_action(source_id: ObjectId, ability_index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    }
}

fn equip_action(runner: &GameRunner, equipment: ObjectId) -> GameAction {
    let index = runner.state().objects[&equipment]
        .abilities
        .iter()
        .position(|a| {
            a.description
                .as_deref()
                .is_some_and(|d| d.contains("Equip"))
        })
        .expect("the Equipment has an equip ability");
    activate_action(equipment, index)
}

/// `player` activates `source`'s first ability targeting `target` and passes, so
/// the other player holds priority with the ability on the stack.
fn activate_and_pass(
    runner: &mut GameRunner,
    player: PlayerId,
    source: ObjectId,
    target: ObjectId,
) {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
    runner
        .act(activate_action(source, 0))
        .expect("the ability can be activated");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(target)),
        })
        .expect("the target is legal on announcement");
    assert_eq!(runner.state().stack.len(), 1);
    runner.act(GameAction::PassPriority).unwrap();
}

/// CR 113.7 + CR 115.1: Species 8472 stops only abilities, only from artifact
/// sources, and only those an opponent controls.
#[test]
fn species_8472_stops_abilities_of_opponents_artifacts() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P0, &[ManaType::Colorless]);
    fund(&mut scenario, P1, &[ManaType::Colorless]);
    let species = species(&mut scenario, P0);
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let own_icy = scenario
        .add_artifact_from_oracle(P0, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let icy = scenario
        .add_artifact_from_oracle(P1, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let sorcerer = scenario
        .add_creature_from_oracle(P1, "Prodigal Sorcerer", 1, 1, PINGER)
        .with_color(vec![ManaColor::Blue])
        .id();
    let bolt = free_instant(
        &mut scenario,
        P1,
        "Lightning Bolt",
        ManaColor::Red,
        LIGHTNING_BOLT,
    );
    let mut runner = scenario.build();

    let legal = announced_legal_targets(&mut runner, P1, activate_action(icy, 0));
    assert!(legal.contains(&decoy), "{legal:?}");
    assert!(!legal.contains(&species), "{legal:?}");

    let bolt = cast_action(&runner, bolt);
    for (player, action) in [
        (P0, activate_action(own_icy, 0)),
        (P1, activate_action(sorcerer, 0)),
        (P1, bolt),
    ] {
        let legal = announced_legal_targets(&mut runner, player, action.clone());
        assert!(legal.contains(&species), "{action:?}: {legal:?}");
    }
}

fn add_locutus(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P1, "Locutus, the One Who Speaks", 1, 1, LOCUTUS)
        .as_artifact_creature()
        .with_color(vec![ManaColor::White, ManaColor::Black])
        .id()
}

/// CR 113.7a: Locutus's ability is activated by discarding it, so an artifact
/// card that was never a permanent is the source.
#[test]
fn species_8472_stops_an_ability_of_a_discarded_artifact_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P1, &[ManaType::White, ManaType::Black]);
    let species = species(&mut scenario, P0);
    let decoys = [
        scenario.add_creature(P0, "Decoy", 2, 2).id(),
        scenario.add_creature(P0, "Decoy", 2, 2).id(),
    ];
    let locutus = add_locutus(&mut scenario);
    let mut runner = scenario.build();

    let legal = announced_legal_targets(&mut runner, P1, activate_action(locutus, 0));
    assert!(decoys.iter().all(|d| legal.contains(d)), "{legal:?}");
    assert!(!legal.contains(&species), "{legal:?}");
}

/// P1 targets their own Species 8472 with Locutus's discard ability; P0 may take
/// Species with Word of Seizing in response. Returns the damage dealt to Species.
fn locutus_damage_to_species(respond: bool) -> u32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P1, &[ManaType::White, ManaType::Black]);
    let species = species(&mut scenario, P1);
    scenario.add_creature(P0, "Decoy", 2, 2);
    let locutus = add_locutus(&mut scenario);
    let word = word_of_seizing(&mut scenario, P0);
    let mut runner = scenario.build();

    activate_and_pass(&mut runner, P1, locutus, species);
    assert_eq!(runner.state().objects[&locutus].zone, Zone::Graveyard);
    if respond {
        runner.cast(word).target_object(species).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&species].controller, P0);
    }
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    runner.state().objects[&species].damage_marked(Reader::Outside)
}

/// CR 608.2b: the prohibition is checked again as the ability resolves.
#[test]
fn species_8472_is_rechecked_when_a_discard_ability_resolves() {
    assert_eq!(locutus_damage_to_species(false), 2);
    assert_eq!(locutus_damage_to_species(true), 0);
}

/// P1 sacrifices Mogg Fanatic targeting their own Species 8472, and P0 takes
/// Species with Word of Seizing. Returns the damage dealt to Species.
fn fanatic_damage_to_species(fanatic_is_an_artifact: bool) -> u32 {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let species = species(&mut scenario, P1);
    let fanatic = scenario
        .add_creature_from_oracle(
            P1,
            "Mogg Fanatic",
            1,
            1,
            "Sacrifice this creature: It deals 1 damage to any target.",
        )
        .with_color(vec![ManaColor::Red])
        .id();
    let coating = scenario
        .add_artifact_from_oracle(
            P1,
            "Liquimetal Coating",
            "{T}: Target permanent becomes an artifact in addition to its other types until end of turn.",
        )
        .id();
    let word = word_of_seizing(&mut scenario, P0);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    if fanatic_is_an_artifact {
        runner.activate(coating, 0).target_object(fanatic).resolve();
        assert!(runner.state().objects[&fanatic]
            .card_types
            .core_types
            .contains(&CoreType::Artifact));
    }
    activate_and_pass(&mut runner, P1, fanatic, species);
    assert_eq!(runner.state().objects[&fanatic].zone, Zone::Graveyard);
    runner.cast(word).target_object(species).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&species].controller, P0);
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    runner.state().objects[&species].damage_marked(Reader::Outside)
}

/// CR 113.7a: a source that left the battlefield is read as it last existed there,
/// not as the card now in the graveyard.
#[test]
fn species_8472_reads_a_sacrificed_source_as_it_last_existed() {
    assert_eq!(fanatic_damage_to_species(false), 1);
    assert_eq!(fanatic_damage_to_species(true), 0);
}

/// The objects P1's dies trigger may target after P1 destroys its source, with
/// Species 8472 and a decoy on P0's side: `(legal, species, decoy)`.
fn dies_trigger_targets(
    name: &str,
    text: &str,
    is_artifact: bool,
) -> (Vec<ObjectId>, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let species = species(&mut scenario, P0);
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let mut builder = scenario.add_creature_from_oracle(P1, name, 1, 1, text);
    if is_artifact {
        builder.as_artifact_creature();
    }
    let dying = builder.id();
    let murder = free_instant(&mut scenario, P1, "Murder", ManaColor::Black, MURDER);
    let mut runner = scenario.build();
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };

    runner.cast(murder).target_object(dying).commit();
    runner.resolve_top();
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &runner.state().waiting_for
    else {
        panic!(
            "expected {name}'s target prompt, got {:?}",
            runner.state().waiting_for
        )
    };
    let legal = target_slots[0]
        .legal_targets
        .iter()
        .filter_map(|t| match t {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect();
    (legal, species, decoy)
}

/// CR 113.3c: a triggered ability of an artifact is an ability from an artifact source.
#[test]
fn species_8472_stops_an_artifact_dies_trigger() {
    let (legal, species, decoy) = dies_trigger_targets(
        "Perilous Myr",
        "When this creature dies, it deals 2 damage to any target.",
        true,
    );
    assert!(legal.contains(&decoy), "{legal:?}");
    assert!(!legal.contains(&species), "{legal:?}");

    let (legal, species, _) = dies_trigger_targets(
        "Mudbutton Torchrunner",
        "When this creature dies, it deals 3 damage to any target.",
        false,
    );
    assert!(legal.contains(&species), "{legal:?}");
}

/// Artifact Ward names no controller, so it also stops its controller's own
/// artifacts, including an equip ability.
#[test]
fn artifact_ward_stops_every_players_artifact_abilities() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P0, &[ManaType::Colorless]);
    fund(&mut scenario, P1, &[ManaType::Colorless]);
    let warded = scenario.add_creature(P0, "Warded", 2, 2).id();
    // Two decoys, so equip still prompts.
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    scenario.add_creature(P0, "Decoy", 2, 2);
    let own_icy = scenario
        .add_artifact_from_oracle(P0, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let sword = short_sword(&mut scenario, P0);
    let icy = scenario
        .add_artifact_from_oracle(P1, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let sorcerer = scenario
        .add_creature_from_oracle(P1, "Prodigal Sorcerer", 1, 1, PINGER)
        .with_color(vec![ManaColor::Blue])
        .id();
    let ward = free_aura(&mut scenario, P0, "Artifact Ward", ARTIFACT_WARD);
    let mut runner = scenario.build();
    runner.cast(ward).target_object(warded).resolve();

    let equip = equip_action(&runner, sword);
    for (player, action) in [
        (P0, activate_action(own_icy, 0)),
        (P0, equip),
        (P1, activate_action(icy, 0)),
    ] {
        let legal = announced_legal_targets(&mut runner, player, action.clone());
        assert!(legal.contains(&decoy), "{action:?}: {legal:?}");
        assert!(!legal.contains(&warded), "{action:?}: {legal:?}");
    }
    let legal = announced_legal_targets(&mut runner, P1, activate_action(sorcerer, 0));
    assert!(legal.contains(&warded), "{legal:?}");
}

/// CR 112.1: an artifact spell is not an ability from an artifact source. Under
/// Encroaching Mycosynth, P1's Pacifism is an artifact Aura spell.
#[test]
fn species_8472_can_be_targeted_by_an_artifact_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P1, &[ManaType::Colorless]);
    let species = species(&mut scenario, P0);
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    scenario.add_artifact_from_oracle(
        P1,
        "Encroaching Mycosynth",
        "Nonland permanents you control are artifacts in addition to their other types. The same is true for permanent spells you control and nonland permanent cards you own that aren't on the battlefield.",
    );
    let icy = scenario
        .add_artifact_from_oracle(P1, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let pacifism = free_aura(
        &mut scenario,
        P1,
        "Pacifism",
        "Enchant creature\nEnchanted creature can't attack or block.",
    );
    let mut runner = scenario.build();

    let legal = announced_legal_targets(&mut runner, P1, activate_action(icy, 0));
    assert!(legal.contains(&decoy), "{legal:?}");
    assert!(!legal.contains(&species), "{legal:?}");

    runner.cast(pacifism).target_object(species).commit();
    let spell = &runner.state().objects[&pacifism];
    assert_eq!(spell.zone, Zone::Stack);
    assert!(
        spell.card_types.core_types.contains(&CoreType::Artifact),
        "Pacifism must be an artifact spell: {:?}",
        spell.card_types
    );
    runner.resolve_top();
    assert_eq!(
        runner.state().objects[&pacifism].attached_to,
        Some(AttachTarget::Object(species))
    );
}

/// "[color] spells or abilities from [color] sources", for the printed cards with it
/// except Raiding Party, whose clause only the parser test reads: P1 announces one
/// spell and one creature ability of each color.
#[test]
fn color_limited_targeting_prohibitions_cover_both_spells_and_abilities() {
    use ManaColor::{Black, Blue, Green, Red, White};
    let nongreen = [White, Blue, Black, Red];
    let cards: [(&str, &str, &[ManaColor]); 6] = [
        ("Mercenary Informer", MERCENARY_INFORMER, &[Black]),
        ("Rebel Informer", REBEL_INFORMER, &[White]),
        ("Suq'Ata Firewalker", SUQATA_FIREWALKER, &[Red]),
        ("Gaea's Revenge", GAEAS_REVENGE, &nongreen),
        ("Spellbane Centaur", SPELLBANE_CENTAUR, &[Blue]),
        ("Thrun, Breaker of Silence", THRUN_BREAKER, &nongreen),
    ];
    for (name, text, stopped) in cards {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        fund(
            &mut scenario,
            P1,
            &[ManaType::Colorless, ManaType::Colorless, ManaType::Green],
        );
        let protected = scenario.add_creature_from_oracle(P0, name, 3, 5, text).id();
        let ally = scenario.add_creature(P0, "Ally", 2, 2).id();
        let decoys = [
            scenario.add_creature(P1, "Decoy", 2, 2).id(),
            scenario.add_creature(P1, "Decoy", 2, 2).id(),
        ];
        let mut sources = Vec::new();
        for (color, spell, spell_text, creature, ability) in [
            (
                White,
                "Swords to Plowshares",
                "Exile target creature. Its controller gains life equal to its power.",
                "Samite Healer",
                "{T}: Prevent the next 1 damage that would be dealt to any target this turn.",
            ),
            (Blue, "Unsummon", UNSUMMON, "Prodigal Sorcerer", PINGER),
            (
                Black,
                "Murder",
                MURDER,
                "Royal Assassin",
                "{T}: Destroy target tapped creature.",
            ),
            (
                Red,
                "Lightning Bolt",
                LIGHTNING_BOLT,
                "Prodigal Pyromancer",
                PINGER,
            ),
            (
                Green,
                "Giant Growth",
                "Target creature gets +3/+3 until end of turn.",
                "Nantuko Mentor",
                "{2}{G}, {T}: Target creature gets +X/+X until end of turn, where X is that creature's power.",
            ),
        ] {
            let spell = free_instant(&mut scenario, P1, spell, color, spell_text);
            let creature = scenario
                .add_creature_from_oracle(P1, creature, 1, 1, ability)
                .with_color(vec![color])
                .id();
            sources.push((color, spell, creature));
        }
        let mut runner = scenario.build();
        // Royal Assassin targets only tapped creatures.
        for id in [protected, ally, decoys[0], decoys[1]] {
            tap_object(&mut runner, id);
        }

        for (color, spell, creature) in sources {
            let stopped = stopped.contains(&color);
            let spell = cast_action(&runner, spell);
            for action in [spell, activate_action(creature, 0)] {
                let legal = announced_legal_targets(&mut runner, P1, action.clone());
                let context = format!("{name} vs {color:?} {action:?}: {legal:?}");
                assert!(legal.contains(&decoys[0]), "{context}");
                assert_eq!(legal.contains(&protected), !stopped, "{context}");
                // Only Spellbane Centaur protects its controller's other creatures.
                let ally_stopped = stopped && name == "Spellbane Centaur";
                assert_eq!(legal.contains(&ally), !ally_stopped, "{context}");
            }
        }
    }
}

/// Gaea's Revenge limits every player, a green multicolored spell is not nongreen,
/// and "this creature" doesn't protect the spell on the stack.
#[test]
fn gaeas_revenge_stops_its_controllers_nongreen_sources() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P0, &[ManaType::Colorless]);
    let revenge = scenario
        .add_creature_from_oracle(P0, "Gaea's Revenge", 8, 5, GAEAS_REVENGE)
        .with_color(vec![ManaColor::Green])
        .id();
    // Two decoys, so equip still prompts.
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    scenario.add_creature(P0, "Decoy", 2, 2);
    let sword = short_sword(&mut scenario, P0);
    let charm = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Selesnya Charm",
            true,
            "Choose one —\n• Target creature gets +2/+2 and gains trample until end of turn.\n• Exile target creature with power 5 or greater.\n• Create a 2/2 white Knight creature token with vigilance.",
        )
        .with_mana_cost(ManaCost::generic(0))
        .with_color(vec![ManaColor::Green, ManaColor::White])
        .id();
    let second_revenge = scenario
        .add_creature_to_hand_from_oracle(P0, "Gaea's Revenge", 8, 5, GAEAS_REVENGE)
        .with_mana_cost(ManaCost::generic(0))
        .with_color(vec![ManaColor::Green])
        .id();
    let counterspell = free_instant(
        &mut scenario,
        P1,
        "Counterspell",
        ManaColor::Blue,
        "Counter target spell.",
    );
    let mut runner = scenario.build();

    let equip = equip_action(&runner, sword);
    let legal = announced_legal_targets(&mut runner, P0, equip);
    assert!(legal.contains(&decoy), "{legal:?}");
    assert!(!legal.contains(&revenge), "{legal:?}");

    let outcome = runner
        .cast(charm)
        .modes(&[0])
        .target_object(revenge)
        .resolve();
    outcome.assert_power_toughness(revenge, 10, 7);

    runner.cast(second_revenge).commit();
    let legal = cast_legal_targets(&mut runner, P1, counterspell);
    assert_eq!(legal, vec![second_revenge]);
}

/// Thrun limits only opponents' spells and sources.
#[test]
fn thrun_can_be_targeted_by_its_controllers_nongreen_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thrun = scenario
        .add_creature_from_oracle(P0, "Thrun, Breaker of Silence", 5, 5, THRUN_BREAKER)
        .with_color(vec![ManaColor::Green])
        .id();
    scenario.add_creature(P0, "Decoy", 2, 2);
    let unsummon = free_instant(&mut scenario, P0, "Unsummon", ManaColor::Blue, UNSUMMON);
    let mut runner = scenario.build();
    let action = cast_action(&runner, unsummon);
    let legal = announced_legal_targets(&mut runner, P0, action);
    assert!(legal.contains(&thrun), "{legal:?}");
}

/// P0 activates their own Icy Manipulator on their own Species 8472; P1 may take
/// the Icy with Word of Seizing in response. Returns whether Species got tapped.
fn icy_taps_species(respond: bool) -> bool {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P0, &[ManaType::Colorless]);
    let species = species(&mut scenario, P0);
    let icy = scenario
        .add_artifact_from_oracle(P0, "Icy Manipulator", ICY_MANIPULATOR)
        .id();
    let word = word_of_seizing(&mut scenario, P1);
    let mut runner = scenario.build();

    activate_and_pass(&mut runner, P0, icy, species);
    if respond {
        runner.cast(word).target_object(icy).commit();
        runner.resolve_top();
        assert_eq!(runner.state().objects[&icy].controller, P1);
    }
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    runner.state().objects[&species].tapped
}

/// CR 113.8 + CR 608.2b: "sources your opponents control" reads the source's
/// controller, not the ability's, and reads it again on resolution.
#[test]
fn species_8472_rereads_the_sources_controller_on_resolution() {
    assert!(icy_taps_species(false));
    assert!(!icy_taps_species(true));
}

const LEYLINE_OF_ANTICIPATION: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nYou may cast spells as though they had flash.";
const DISENCHANT: &str = "Destroy target artifact or enchantment.";
const HYPOTHESIZZLE: &str = "Draw two cards. Then you may discard a nonland card. When you do, Hypothesizzle deals 4 damage to target creature.";
const AETHERSNATCH: &str = "Gain control of target spell. You may choose new targets for it. (If that spell becomes a permanent, it enters under your control.)";

fn objects_in(targets: &[TargetRef]) -> Vec<ObjectId> {
    targets
        .iter()
        .filter_map(|target| match target {
            TargetRef::Object(id) => Some(*id),
            TargetRef::Player(_) => None,
        })
        .collect()
}

/// P0 equips Grizzly Bears with Short Sword and may answer with Artifact Ward on the
/// Bears; P1 then destroys the Sword with Disenchant. Returns how the equip ability
/// left the stack.
fn equip_outcome_after_disenchant(ward_in_response: bool) -> StackResolutionOutcome {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P0, &[ManaType::Colorless]);
    scenario
        .add_creature(P0, "Leyline of Anticipation", 0, 0)
        .as_enchantment()
        .from_oracle_text(LEYLINE_OF_ANTICIPATION);
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    // A second creature, so equip still prompts.
    scenario.add_creature(P0, "Decoy", 2, 2);
    let sword = short_sword(&mut scenario, P0);
    let ward = free_aura(&mut scenario, P0, "Artifact Ward", ARTIFACT_WARD);
    let disenchant = free_instant(
        &mut scenario,
        P1,
        "Disenchant",
        ManaColor::White,
        DISENCHANT,
    );
    let mut runner = scenario.build();

    let equip = GameAction::Equip {
        equipment_id: sword,
        target_id: bears,
    };
    runner.act(equip.clone()).expect("equip can be activated");
    let WaitingFor::EquipTarget { valid_targets, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the equip target: {:?}",
            runner.state().waiting_for
        )
    };
    assert!(valid_targets.contains(&bears), "{valid_targets:?}");
    runner
        .act(equip)
        .expect("Grizzly Bears is a legal target on announcement");
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().stack[0].kind,
        StackEntryKind::KeywordAction {
            action: KeywordAction::Equip { .. }
        }
    ));
    let ability = runner.state().stack[0].id;

    if ward_in_response {
        runner.cast(ward).target_object(bears).commit();
        runner.resolve_top();
        assert_eq!(
            runner.state().objects[&ward].attached_to,
            Some(AttachTarget::Object(bears))
        );
    }
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(disenchant).target_object(sword).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&sword].zone, Zone::Graveyard);
    assert_eq!(runner.state().stack.len(), 1);

    let mut events = runner.pass_holding_team().unwrap();
    events.extend(runner.pass_holding_team().unwrap());
    assert!(runner.state().stack.is_empty());
    events
        .into_iter()
        .find_map(|event| match event {
            GameEvent::StackResolved { object_id, outcome } if object_id == ability => {
                Some(outcome)
            }
            _ => None,
        })
        .expect("the equip ability left the stack")
}

/// CR 702.6a + CR 113.7a + CR 608.2b: equip is still an ability from an artifact
/// source after its Equipment left the battlefield.
#[test]
fn artifact_ward_stops_an_equip_ability_whose_equipment_is_gone() {
    assert_eq!(
        equip_outcome_after_disenchant(false),
        StackResolutionOutcome::Resolved
    );
    assert_eq!(
        equip_outcome_after_disenchant(true),
        StackResolutionOutcome::AllTargetsIllegal
    );
}

/// Hypothesizzle in `player`'s hand, with nonland cards for both players to discard
/// and draw.
fn hypothesizzle(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    for player in [P0, P1] {
        for _ in 0..2 {
            scenario.add_creature_to_hand(player, "Hill Giant", 3, 3);
            scenario.add_card_to_library_top(player, "Hill Giant");
        }
    }
    scenario
        .add_spell_to_hand_from_oracle(player, "Hypothesizzle", true, HYPOTHESIZZLE)
        .with_mana_cost(ManaCost::generic(0))
        .with_color(vec![ManaColor::Blue, ManaColor::Red])
        .id()
}

/// Resolves the Hypothesizzle on top of the stack for `player`, who discards a card.
/// Returns the creatures its "when you do" trigger is offered and leaves that prompt
/// open.
fn hypothesizzle_trigger_targets(runner: &mut GameRunner, player: PlayerId) -> Vec<ObjectId> {
    runner.resolve_top();
    let WaitingFor::OptionalEffectChoice { player: asked, .. } = runner.state().waiting_for else {
        panic!(
            "expected the discard offer: {:?}",
            runner.state().waiting_for
        )
    };
    assert_eq!(asked, player);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .unwrap();
    let WaitingFor::DiscardChoice { cards, .. } = runner.state().waiting_for.clone() else {
        panic!("expected the discard: {:?}", runner.state().waiting_for)
    };
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[1]],
        })
        .unwrap();
    let WaitingFor::TriggerTargetSelection {
        player: asked,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected a target: {:?}", runner.state().waiting_for)
    };
    assert_eq!(asked, player);
    objects_in(&target_slots[0].legal_targets)
}

/// CR 603.12 + CR 603.7d + CR 707.10b: a "when you do" trigger is an ability, and its
/// source is the spell that made it, for a copy too. P1's Hypothesizzle targets P0's
/// Grizzly Bears, and P0 copies the trigger with Return the Favor. P0's Thrun can't be
/// the copy's target, though P0 controls the copy; P1's Thrun can.
#[test]
fn thrun_reads_the_source_of_a_copied_reflexive_trigger() {
    let db = crate::support::shared_card_db().expect("the checked-in fixture contains the cards");
    for thrun_controller in [P0, P1] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        fund(&mut scenario, P0, &[ManaType::Red; 3]);
        let thrun = scenario
            .add_creature_from_oracle(
                thrun_controller,
                "Thrun, Breaker of Silence",
                5,
                5,
                THRUN_BREAKER,
            )
            .with_color(vec![ManaColor::Green])
            .id();
        let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let decoy = scenario.add_creature(P1, "Decoy", 5, 5).id();
        let favor = scenario.add_real_card(P0, "Return the Favor", Zone::Hand, db);
        let spell = hypothesizzle(&mut scenario, P1);
        let mut runner = scenario.build();
        let thrun_is_legal = thrun_controller == P1;

        runner.act(GameAction::PassPriority).unwrap();
        runner.cast(spell).commit();
        let offered = hypothesizzle_trigger_targets(&mut runner, P1);
        assert!(offered.contains(&decoy), "{offered:?}");
        assert_eq!(offered.contains(&thrun), thrun_is_legal, "{offered:?}");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            })
            .unwrap();
        assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
        assert_eq!(runner.state().stack.len(), 1);
        let trigger = runner.state().stack[0].id;

        if runner.state().priority_player == P1 {
            runner.act(GameAction::PassPriority).unwrap();
        }
        runner
            .cast(favor)
            .modes(&[0])
            .target_object(trigger)
            .commit();
        runner.resolve_top();
        let WaitingFor::CopyRetarget {
            player,
            target_slots,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!(
                "expected new targets for the copy: {:?}",
                runner.state().waiting_for
            )
        };
        assert_eq!(player, P0);
        let offered = objects_in(&target_slots[0].legal_alternatives);
        assert!(offered.contains(&decoy), "{offered:?}");
        assert_eq!(offered.contains(&thrun), thrun_is_legal, "{offered:?}");

        // The copy's target is checked again as it resolves.
        let chosen = if thrun_is_legal { thrun } else { decoy };
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(chosen)),
            })
            .unwrap();
        let copy = runner.state().stack.back().unwrap();
        assert_eq!((copy.source_id, copy.controller), (spell, P0));
        runner.resolve_top();
        assert_eq!(runner.state().stack.len(), 1);
        assert_eq!(
            runner.state().objects[&chosen].damage_marked(Reader::Ability),
            4
        );
    }
}

/// CR 603.7d + CR 608.2b: Hypothesizzle is still the source of its trigger after it
/// left the stack, so the game log names it when the trigger's only target is gone.
#[test]
fn the_log_names_a_departed_spell_whose_reflexive_trigger_has_no_legal_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // A second creature, so the trigger still prompts.
    scenario.add_creature(P1, "Decoy", 2, 2);
    let spell = hypothesizzle(&mut scenario, P0);
    let unsummon = free_instant(&mut scenario, P1, "Unsummon", ManaColor::Blue, UNSUMMON);
    let mut runner = scenario.build();

    runner.cast(spell).commit();
    let offered = hypothesizzle_trigger_targets(&mut runner, P0);
    assert!(offered.contains(&bears), "{offered:?}");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(unsummon).target_object(bears).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_eq!(runner.state().stack.len(), 1);

    let mut log = runner.act(GameAction::PassPriority).unwrap().log_entries;
    log.extend(runner.act(GameAction::PassPriority).unwrap().log_entries);
    assert!(runner.state().stack.is_empty());
    let row = [
        LogSegment::CardName {
            name: "Hypothesizzle".to_string(),
            object_id: spell,
        },
        LogSegment::Text("'s ability doesn't resolve: all its targets are illegal".to_string()),
    ];
    assert!(log.iter().any(|entry| entry.segments == row), "{log:?}");
}

/// CR 608.2h + CR 603.7d: the source's controller is the player who last controlled
/// the spell, not the player whose graveyard it went to. P1 takes P0's Hypothesizzle
/// with Aethersnatch, so its trigger can't target P0's Thrun.
#[test]
fn thrun_reads_the_last_controller_of_a_departed_spell() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let thrun = scenario
        .add_creature_from_oracle(P0, "Thrun, Breaker of Silence", 5, 5, THRUN_BREAKER)
        .with_color(vec![ManaColor::Green])
        .id();
    let decoy = scenario.add_creature(P0, "Decoy", 2, 2).id();
    let spell = hypothesizzle(&mut scenario, P0);
    let aethersnatch = free_instant(
        &mut scenario,
        P1,
        "Aethersnatch",
        ManaColor::Blue,
        AETHERSNATCH,
    );
    let mut runner = scenario.build();

    runner.cast(spell).commit();
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(aethersnatch).target_object(spell).commit();
    runner.resolve_top();
    // Hypothesizzle has no targets to change.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P1, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .unwrap();
    let offered = hypothesizzle_trigger_targets(&mut runner, P1);
    assert!(runner.state().players[0].graveyard.contains(&spell));
    assert!(offered.contains(&decoy), "{offered:?}");
    assert!(!offered.contains(&thrun), "{offered:?}");
}

/// CR 702.154a + CR 115.10a: enlist chooses a creature without targeting it, so a
/// targeting prohibition or shroud doesn't stop the choice.
#[test]
fn enlist_can_choose_a_creature_that_cant_be_targeted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let skyknight = scenario
        .add_creature_from_oracle(
            P0,
            "Coalition Skyknight",
            2,
            2,
            "Flying\nEnlist (As this creature attacks, you may tap a nonattacking creature you control without summoning sickness. When you do, add its power to this creature's until end of turn.)",
        )
        .with_color(vec![ManaColor::White])
        .id();
    let revenge = scenario
        .add_creature_from_oracle(P0, "Gaea's Revenge", 8, 5, GAEAS_REVENGE)
        .with_color(vec![ManaColor::Green])
        .id();
    let insect = scenario
        .add_creature_from_oracle(
            P0,
            "Deadly Insect",
            6,
            1,
            "Shroud (This creature can't be the target of spells or abilities.)",
        )
        .with_color(vec![ManaColor::Green])
        .id();
    let opposing = scenario.add_creature(P1, "Opposing Creature", 2, 2).id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(skyknight, AttackTarget::Player(P1))])
        .expect("Coalition Skyknight attacks");
    let WaitingFor::EnlistChoice { eligible, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the enlist choice, got {:?}",
            runner.state().waiting_for
        )
    };
    assert!(eligible.contains(&revenge), "{eligible:?}");
    assert!(eligible.contains(&insect), "{eligible:?}");
    assert!(!eligible.contains(&opposing), "{eligible:?}");
    runner
        .act(GameAction::ChooseEnlist {
            target: Some(insect),
        })
        .expect("Deadly Insect can be enlisted");
    assert!(runner.state().objects[&insect].tapped);
}

const PAINTERS_SERVANT: &str = "As this creature enters, choose a color.\nAll cards that aren't on the battlefield, spells, and permanents are the chosen color in addition to their other colors.";
const SHATTER: &str = "Destroy target artifact.";
const PLUMES_OF_PEACE: &str = "Enchant creature\nEnchanted creature doesn't untap during its controller's untap step.\nForecast — {W}{U}, Reveal this card from your hand: Tap target creature. (Activate only during your upkeep and only once each turn.)";
const FUNERAL_CHARM: &str = "Choose one —\n• Target player discards a card.\n• Target creature gets +2/-1 until end of turn.\n• Target creature gains swampwalk until end of turn. (It can't be blocked as long as defending player controls a Swamp.)";
const ACERERAK: &str = "When Acererak enters, if you haven't completed Tomb of Annihilation, return Acererak to its owner's hand and venture into the dungeon.\nWhenever Acererak attacks, for each opponent, you create a 2/2 black Zombie creature token unless that player sacrifices a creature of their choice.";

const BOLT_BEND: &str = "This spell costs {3} less to cast if you control a creature with power 4 or greater.\nChange the target of target spell or ability with a single target.";
const MASKED_BANDITS: &str = "Vigilance\nMenace (This creature can't be blocked except by two or more creatures.)\n{2}, Exile this card from your hand: Target land gains \"{T}: Add {B}, {R}, or {G}\" until this card is cast from exile. You may cast this card for as long as it remains exiled.";

fn is_green(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id]
        .effective_colors()
        .contains(&ManaColor::Green)
}

fn painters_servant(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(player, "Painter's Servant", 1, 3, PAINTERS_SERVANT)
        .as_artifact_creature()
        .with_mana_cost(ManaCost::generic(0))
        .id()
}

/// `player` casts Painter's Servant on their own turn and names green.
fn cast_painter_naming_green(runner: &mut GameRunner, player: PlayerId, painter: ObjectId) {
    runner.state_mut().active_player = player;
    runner.state_mut().priority_player = player;
    runner.state_mut().waiting_for = WaitingFor::Priority { player };
    cast_painter(runner, player, painter, "green");
}

/// `player`, who has priority, casts Painter's Servant and names `color`.
fn cast_painter(runner: &mut GameRunner, player: PlayerId, painter: ObjectId, color: &str) {
    runner.cast(painter).commit();
    runner.resolve_top();
    let WaitingFor::NamedChoice {
        player: chooser,
        options,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a color, got {:?}", runner.state().waiting_for)
    };
    assert_eq!(*chooser, player);
    let choice = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case(color))
        .expect("the color is offered")
        .clone();
    runner.act(GameAction::ChooseOption { choice }).unwrap();
    assert_eq!(runner.state().objects[&painter].zone, Zone::Battlefield);
}

/// CR 608.2b + CR 113.7a: P1 discards Locutus while Painter's Servant makes it green, so
/// it can target P0's Thrun. The source is still that green card after Shatter destroys
/// Painter's Servant, though the card now in the graveyard is only white and black.
#[test]
fn thrun_reads_a_discarded_source_as_it_last_existed_in_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P1, &[ManaType::White, ManaType::Black]);
    let thrun = scenario
        .add_creature_from_oracle(P0, "Thrun, Breaker of Silence", 5, 5, THRUN_BREAKER)
        .with_color(vec![ManaColor::Green])
        .id();
    let decoys = [
        scenario.add_creature(P0, "Decoy", 2, 2).id(),
        scenario.add_creature(P0, "Decoy", 2, 2).id(),
    ];
    let locutus = add_locutus(&mut scenario);
    let painter = painters_servant(&mut scenario, P1);
    let shatter = free_instant(&mut scenario, P0, "Shatter", ManaColor::Red, SHATTER);
    let mut runner = scenario.build();

    // Without Painter's Servant the source isn't green, so Thrun can't be announced.
    let legal = announced_legal_targets(&mut runner, P1, activate_action(locutus, 0));
    assert!(decoys.iter().all(|d| legal.contains(d)), "{legal:?}");
    assert!(!legal.contains(&thrun), "{legal:?}");

    cast_painter_naming_green(&mut runner, P1, painter);
    assert!(is_green(&runner, locutus));
    let life = runner.state().players[P1.0 as usize].life;
    activate_and_pass(&mut runner, P1, locutus, thrun);
    assert_eq!(runner.state().objects[&locutus].zone, Zone::Graveyard);

    runner.cast(shatter).target_object(painter).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(!is_green(&runner, locutus));

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner.state().objects[&thrun].damage_marked(Reader::Outside),
        2
    );
    assert_eq!(runner.state().players[P1.0 as usize].life, life + 2);
}

/// P1 activates Plumes of Peace's forecast targeting P0's Thrun while Painter's Servant
/// makes Plumes green. P0 then makes P1 discard Plumes and destroys Painter's Servant,
/// in the order given. Returns whether the forecast taps Thrun.
fn forecast_taps_thrun(discard_first: bool) -> bool {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    fund(&mut scenario, P1, &[ManaType::White, ManaType::Blue]);
    scenario
        .add_creature(P1, "Leyline of Anticipation", 0, 0)
        .as_enchantment()
        .from_oracle_text(LEYLINE_OF_ANTICIPATION);
    let thrun = scenario
        .add_creature_from_oracle(P0, "Thrun, Breaker of Silence", 5, 5, THRUN_BREAKER)
        .with_color(vec![ManaColor::Green])
        .id();
    let plumes = scenario
        .add_spell_to_hand(P1, "Plumes of Peace", false)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant", "Forecast"], PLUMES_OF_PEACE)
        .with_color(vec![ManaColor::White, ManaColor::Blue])
        .id();
    let painter = painters_servant(&mut scenario, P1);
    let shatter = free_instant(&mut scenario, P0, "Shatter", ManaColor::Red, SHATTER);
    let charm = free_instant(
        &mut scenario,
        P0,
        "Funeral Charm",
        ManaColor::Black,
        FUNERAL_CHARM,
    );
    let mut runner = scenario.build();

    cast_painter_naming_green(&mut runner, P1, painter);
    activate_and_pass(&mut runner, P1, plumes, thrun);
    assert_eq!(runner.state().objects[&plumes].zone, Zone::Hand);

    // The last spell cast resolves first.
    for is_charm in [!discard_first, discard_first] {
        if is_charm {
            runner.cast(charm).modes(&[0]).target_player(P1).commit();
        } else {
            runner.cast(shatter).target_object(painter).commit();
        }
    }
    assert_eq!(runner.state().stack.len(), 3);
    runner.resolve_top();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&plumes].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(!is_green(&runner, plumes));

    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    runner.state().objects[&thrun].tapped
}

/// CR 608.2b + CR 702.57a: a forecast card discarded in response is read as it last
/// existed in the hand: green if Painter's Servant was still there, and not otherwise.
#[test]
fn thrun_reads_a_forecast_source_as_it_last_existed_in_hand() {
    assert!(forecast_taps_thrun(true));
    assert!(!forecast_taps_thrun(false));
}

/// CR 608.2b + CR 601.2h: P1 exiles Masked Bandits from their hand to give P0's Dryad Arbor
/// a mana ability. The source left the hand as a black, red and green card, so Spellbane
/// Centaur doesn't stop it once Painter's Servant makes the card now in exile blue.
#[test]
fn spellbane_centaur_reads_an_exiled_source_as_it_last_existed_in_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund(&mut scenario, P1, &[ManaType::Colorless; 4]);
    let swamps = [0, 1].map(|_| scenario.add_land(P1, "Swamp").id());
    scenario.add_creature_from_oracle(P0, "Spellbane Centaur", 3, 2, SPELLBANE_CENTAUR);
    scenario
        .add_creature(P0, "Leyline of Anticipation", 0, 0)
        .as_enchantment()
        .from_oracle_text(LEYLINE_OF_ANTICIPATION);
    let arbor = scenario
        .add_creature(P0, "Dryad Arbor", 1, 1)
        .as_land()
        .as_creature()
        .with_color(vec![ManaColor::Green])
        .id();
    let bandits = [0, 1].map(|_| {
        scenario
            .add_creature_to_hand_from_oracle(P1, "Masked Bandits", 5, 5, MASKED_BANDITS)
            .with_color(vec![ManaColor::Black, ManaColor::Red, ManaColor::Green])
            .id()
    });
    let painter = painters_servant(&mut scenario, P0);
    let mut runner = scenario.build();
    let is_blue = |runner: &GameRunner, id: ObjectId| {
        runner.state().objects[&id]
            .effective_colors()
            .contains(&ManaColor::Blue)
    };
    let abilities = |runner: &GameRunner| runner.state().objects[&arbor].abilities.len();
    let printed = abilities(&runner);

    activate_and_pass(&mut runner, P1, bandits[0], arbor);
    assert_eq!(runner.state().objects[&bandits[0]].zone, Zone::Exile);
    cast_painter(&mut runner, P0, painter, "blue");
    assert!(is_blue(&runner, bandits[0]));
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert_eq!(abilities(&runner), printed + 1);

    // The other one is blue before it is exiled, so it can't target Dryad Arbor.
    let legal = announced_legal_targets(&mut runner, P1, activate_action(bandits[1], 0));
    assert!(swamps.iter().all(|s| legal.contains(s)), "{legal:?}");
    assert!(!legal.contains(&arbor), "{legal:?}");
}

/// P0 ventures into Lost Mine of Phandelver three times with Acererak, up to Storeroom
/// ("Put a +1/+1 counter on target creature"), whose target is then to be chosen.
struct Storeroom {
    runner: GameRunner,
    /// P1's Gaea's Revenge.
    revenge: ObjectId,
    /// P1's Grizzly Bears.
    bears: ObjectId,
    /// The Goblin that Goblin Lair made for P0.
    goblin: ObjectId,
    /// P0's Acererak the Archlich, in hand after each venture.
    acererak: ObjectId,
    /// Painter's Servant, P0's unless another player paints.
    painter: ObjectId,
    /// P0's Shatter.
    shatter: ObjectId,
    /// P0's Bolt Bend.
    bolt_bend: ObjectId,
}

fn venture_to_storeroom(paint_green: bool) -> Storeroom {
    venture_to_storeroom_in(GameScenario::new(), paint_green.then_some(P0))
}

/// The same with the other cards of `scenario`, after `painted_by` names green with their
/// Painter's Servant.
fn venture_to_storeroom_in(mut scenario: GameScenario, painted_by: Option<PlayerId>) -> Storeroom {
    scenario.at_phase(Phase::PreCombatMain);
    let revenge = scenario
        .add_creature_from_oracle(P1, "Gaea's Revenge", 8, 5, GAEAS_REVENGE)
        .with_color(vec![ManaColor::Green])
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let acererak = scenario
        .add_creature_to_hand_from_oracle(P0, "Acererak the Archlich", 5, 5, ACERERAK)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let painted_by_another = painted_by.filter(|player| ![P0, P1].contains(player));
    for player in [P0, P1].into_iter().chain(painted_by_another) {
        scenario
            .add_creature(player, "Leyline of Anticipation", 0, 0)
            .as_enchantment()
            .from_oracle_text(LEYLINE_OF_ANTICIPATION);
    }
    let painter = painters_servant(&mut scenario, painted_by.unwrap_or(P0));
    let shatter = free_instant(&mut scenario, P0, "Shatter", ManaColor::Red, SHATTER);
    let bolt_bend = free_instant(&mut scenario, P0, "Bolt Bend", ManaColor::Red, BOLT_BEND);
    let mut runner = scenario.build();
    if let Some(player) = painted_by {
        while runner.state().priority_player != player {
            runner.act(GameAction::PassPriority).unwrap();
        }
        cast_painter(&mut runner, player, painter, "green");
    }

    // Cave Entrance, then Goblin Lair, then Storeroom.
    enter_lost_mine(&mut runner, acererak);
    runner.resolve_top();
    for room_index in [1, 3] {
        assert!(runner.state().stack.is_empty());
        venture(&mut runner, acererak);
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseDungeonRoom { .. }
            ),
            "{:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::ChooseDungeonRoom { room_index })
            .unwrap();
        if room_index == 1 {
            runner.resolve_top();
        }
    }
    let goblin = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            runner.state().objects[id]
                .card_types
                .subtypes
                .iter()
                .any(|subtype| subtype == "Goblin")
        })
        .expect("Goblin Lair made a Goblin");

    Storeroom {
        runner,
        revenge,
        bears,
        goblin,
        acererak,
        painter,
        shatter,
        bolt_bend,
    }
}

/// Each player passes once, so the top of the stack resolves.
fn pass_around(runner: &mut GameRunner) {
    for _ in 0..runner.state().players.len() {
        runner.act(GameAction::PassPriority).unwrap();
    }
}

/// P0 casts Acererak and every player passes once, so it enters and its ability triggers.
fn cast_acererak(runner: &mut GameRunner, acererak: ObjectId) {
    let waiting = runner.state().stack.len();
    runner.cast(acererak).commit();
    pass_around(runner);
    assert_eq!(runner.state().objects[&acererak].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), waiting + 1);
}

/// P0 ventures into the dungeon: Acererak enters and returns to P0's hand.
fn venture(runner: &mut GameRunner, acererak: ObjectId) {
    cast_acererak(runner, acererak);
    pass_around(runner);
    assert_eq!(runner.state().objects[&acererak].zone, Zone::Hand);
}

/// P0 ventures without a dungeon, or from a last room, and takes Lost Mine of Phandelver.
fn enter_lost_mine(runner: &mut GameRunner, acererak: ObjectId) {
    venture(runner, acererak);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ChooseDungeon { .. }),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseDungeon {
            dungeon: DungeonId::LostMineOfPhandelver,
        })
        .unwrap();
}

impl Storeroom {
    fn offered(&self) -> Vec<ObjectId> {
        let WaitingFor::TriggerTargetSelection { target_slots, .. } =
            &self.runner.state().waiting_for
        else {
            panic!(
                "expected Storeroom's target, got {:?}",
                self.runner.state().waiting_for
            )
        };
        objects_in(&target_slots[0].legal_targets)
    }

    fn choose(&mut self, target: ObjectId) -> Result<(), EngineError> {
        self.runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(target)),
            })
            .map(|_| ())
    }

    /// Resolves the rest of the stack and returns `id`'s +1/+1 counters.
    fn counters_after_resolving(&mut self, id: ObjectId) -> u32 {
        while !self.runner.state().stack.is_empty() {
            self.runner.resolve_top();
        }
        self.runner.state().objects[&id]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
            .unwrap_or(0)
    }
}

/// CR 309.4c + CR 202.2b: the source of a room ability is the colorless dungeon card, so
/// Storeroom can't target Gaea's Revenge.
#[test]
fn gaeas_revenge_cant_be_the_target_of_a_dungeon_room() {
    let mut room = venture_to_storeroom(false);
    let offered = room.offered();
    assert!(offered.contains(&room.goblin), "{offered:?}");
    assert!(offered.contains(&room.bears), "{offered:?}");
    assert!(!offered.contains(&room.revenge), "{offered:?}");
    assert!(room.choose(room.revenge).is_err());
    room.choose(room.goblin).unwrap();
    assert_eq!(room.counters_after_resolving(room.goblin), 1);
}

/// CR 309.2b + CR 613.1: the dungeon card is a card that isn't on the battlefield, so
/// Painter's Servant makes it green and Storeroom can target Gaea's Revenge.
#[test]
fn gaeas_revenge_can_be_the_target_of_a_green_dungeon_card() {
    let mut room = venture_to_storeroom(true);
    let offered = room.offered();
    assert!(offered.contains(&room.revenge), "{offered:?}");
    room.choose(room.revenge).unwrap();
    assert_eq!(room.counters_after_resolving(room.revenge), 1);
}

/// CR 608.2b: the dungeon card is still in the command zone when Storeroom resolves, so it
/// is read as it is then: colorless again once Painter's Servant is gone.
#[test]
fn a_dungeon_room_reads_its_card_again_on_resolution() {
    let mut room = venture_to_storeroom(true);
    room.choose(room.revenge).unwrap();
    let (painter, shatter) = (room.painter, room.shatter);
    room.runner.cast(shatter).target_object(painter).commit();
    assert_eq!(room.runner.state().stack.len(), 2);
    assert_eq!(room.counters_after_resolving(room.revenge), 0);
    assert_eq!(room.runner.state().objects[&painter].zone, Zone::Graveyard);
}

/// CR 113.7a + CR 115.7a: the same holds while Storeroom waits on the stack. Once Painter's
/// Servant is gone, Bolt Bend can't change its target to Gaea's Revenge.
#[test]
fn a_waiting_dungeon_room_reads_its_card_as_it_is() {
    let mut room = venture_to_storeroom(true);
    room.choose(room.goblin).unwrap();
    let ability = room.runner.state().stack[0].id;
    room.runner
        .cast(room.shatter)
        .target_object(room.painter)
        .commit();
    room.runner.resolve_top();
    assert_eq!(
        room.runner.state().objects[&room.painter].zone,
        Zone::Graveyard
    );
    room.runner
        .cast(room.bolt_bend)
        .target_object(ability)
        .commit();
    room.runner.resolve_top();
    let WaitingFor::RetargetChoice {
        legal_new_targets, ..
    } = &room.runner.state().waiting_for
    else {
        panic!(
            "expected Bolt Bend's new target, got {:?}",
            room.runner.state().waiting_for
        )
    };
    let offered = objects_in(legal_new_targets);
    assert!(offered.contains(&room.bears), "{offered:?}");
    assert!(!offered.contains(&room.revenge), "{offered:?}");

    room.runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Object(room.bears))],
        })
        .unwrap();
    assert_eq!(room.counters_after_resolving(room.bears), 1);
}

/// CR 113.7a + CR 400.7: while Storeroom waits, P0 completes Lost Mine and takes it again.
/// Storeroom's source is still the first card, green as it last existed, and not the new
/// card, which is colorless once Painter's Servant is gone.
#[test]
fn a_waiting_dungeon_room_keeps_its_own_card_when_the_dungeon_is_entered_again() {
    let mut room = venture_to_storeroom(true);
    room.choose(room.revenge).unwrap();
    create_object(
        room.runner.state_mut(),
        CardId(900),
        P0,
        "Forest".to_string(),
        Zone::Library,
    );
    let completed = |room: &Storeroom| {
        room.runner.state().dungeon_progress[&P0]
            .completed
            .contains(&DungeonId::LostMineOfPhandelver)
    };

    // Temple of Dumathoin, the last room, draws the only card.
    venture(&mut room.runner, room.acererak);
    assert_eq!(room.runner.state().stack.len(), 2);
    room.runner.resolve_top();
    assert!(!completed(&room), "Storeroom still waits");
    enter_lost_mine(&mut room.runner, room.acererak);
    assert!(completed(&room));
    room.runner.resolve_top();
    assert_eq!(room.runner.state().stack.len(), 1);

    room.runner
        .cast(room.shatter)
        .target_object(room.painter)
        .commit();
    room.runner.resolve_top();
    assert_eq!(
        room.runner.state().objects[&room.painter].zone,
        Zone::Graveyard
    );
    assert_eq!(room.counters_after_resolving(room.revenge), 1);
}

/// CR 800.4a + CR 608.2b: P0 leaves the game with the dungeon card, which P1's Painter's
/// Servant made green. P2's copy of Storeroom stays on the stack, and its source is still that
/// green card once Painter's Servant is gone, so Gaea's Revenge is still a legal target.
#[test]
fn a_copied_dungeon_room_keeps_its_green_card_when_the_owner_leaves() {
    let db = crate::support::shared_card_db().expect("the checked-in fixture contains the cards");
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    fund(&mut scenario, p2, &[ManaType::Red; 3]);
    let favor = scenario.add_real_card(p2, "Return the Favor", Zone::Hand, db);
    let shatter = free_instant(&mut scenario, P1, "Shatter", ManaColor::Red, SHATTER);
    let mut room = venture_to_storeroom_in(scenario, Some(P1));
    room.choose(room.revenge).unwrap();
    let ability = room.runner.state().stack[0].id;

    while room.runner.state().priority_player != p2 {
        room.runner.act(GameAction::PassPriority).unwrap();
    }
    room.runner
        .cast(favor)
        .modes(&[0])
        .target_object(ability)
        .commit();
    room.runner.resolve_top();
    let WaitingFor::CopyRetarget { player, .. } = room.runner.state().waiting_for else {
        panic!(
            "expected the copy's target, got {:?}",
            room.runner.state().waiting_for
        )
    };
    assert_eq!(player, p2);
    room.choose(room.revenge).unwrap();

    room.runner
        .act(GameAction::Concede { player_id: P0 })
        .unwrap();
    assert!(room.runner.state().players[0].is_eliminated);
    let stack = &room.runner.state().stack;
    assert_eq!(stack.len(), 1, "only P2's copy is left");
    assert_eq!(stack[0].controller, p2);

    while room.runner.state().priority_player != P1 {
        room.runner.act(GameAction::PassPriority).unwrap();
    }
    room.runner
        .cast(shatter)
        .target_object(room.painter)
        .commit();
    room.runner.resolve_top();
    assert_eq!(
        room.runner.state().objects[&room.painter].zone,
        Zone::Graveyard
    );
    assert_eq!(room.runner.state().stack.len(), 1);
    assert_eq!(room.counters_after_resolving(room.revenge), 1);
}

/// CR 800.4a + CR 608.2b: P2's Painter's Servant leaves the game with P2, and the dungeon card
/// is still in the command zone, so Storeroom's source is colorless again.
#[test]
fn a_waiting_dungeon_room_reads_its_card_again_when_the_painter_leaves() {
    let p2 = PlayerId(2);
    let mut room = venture_to_storeroom_in(GameScenario::new_n_player(3, 42), Some(p2));
    assert!(room.offered().contains(&room.revenge));
    room.choose(room.revenge).unwrap();
    room.runner
        .act(GameAction::Concede { player_id: p2 })
        .unwrap();
    assert!(room.runner.state().players[2].is_eliminated);
    assert_eq!(room.runner.state().stack.len(), 1);
    assert_eq!(room.counters_after_resolving(room.revenge), 0);
}

/// CR 309.3: each player owns a dungeon card. Storeroom reads its card again while a room
/// ability of P1's own dungeon waits too.
#[test]
fn the_dungeon_cards_of_two_players_are_read_in_one_pass() {
    let assert_room_source_colors = |runner: &GameRunner, expected: &[ManaColor]| {
        for player in [P0, P1] {
            let source = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.controller == player)
                .and_then(|entry| entry.ability())
                .and_then(|ability| ability.trigger_source.as_ref())
                .expect("each player has a waiting room with a dungeon source");
            assert_eq!(
                source.lki.colors.as_slice(),
                expected,
                "room controlled by {player:?}"
            );
        }
    };
    let mut scenario = GameScenario::new();
    let acererak = scenario
        .add_creature_to_hand_from_oracle(P1, "Acererak the Archlich", 5, 5, ACERERAK)
        .with_mana_cost(ManaCost::generic(0))
        .id();
    let mut room = venture_to_storeroom_in(scenario, Some(P0));
    room.choose(room.revenge).unwrap();
    room.runner.act(GameAction::PassPriority).unwrap();
    enter_lost_mine(&mut room.runner, acererak);
    let progress = &room.runner.state().dungeon_progress;
    assert!([P0, P1].iter().all(|player| {
        progress[player].current_dungeon == Some(DungeonId::LostMineOfPhandelver)
    }));
    assert_eq!(room.runner.state().stack.len(), 2);
    assert_room_source_colors(&room.runner, &[ManaColor::Green]);
    while room.runner.state().priority_player != P0 {
        room.runner.act(GameAction::PassPriority).unwrap();
    }
    room.runner
        .cast(room.shatter)
        .target_object(room.painter)
        .commit();
    room.runner.resolve_top();
    assert_eq!(room.runner.state().stack.len(), 2);
    assert!(room.runner.state().command_zone.is_empty());
    assert_room_source_colors(&room.runner, &[]);
    assert_eq!(room.counters_after_resolving(room.revenge), 0);
}

/// What applying continuous effects costs each time one of three Shatters destroys an
/// Ornithopter while `waiting` of P0's room abilities are on the stack: the full and
/// incremental passes, in the game or a copy of it, and the copies of the game.
fn layer_work_with_waiting_rooms(waiting: usize, paint_green: bool) -> [(u64, u64, u64); 3] {
    let mut scenario = GameScenario::new();
    let pairs = [(); 3].map(|()| {
        let ornithopter = scenario
            .add_creature(P1, "Ornithopter", 0, 2)
            .as_artifact_creature()
            .id();
        let shatter = free_instant(&mut scenario, P0, "Shatter", ManaColor::Red, SHATTER);
        (shatter, ornithopter)
    });
    let mut room = venture_to_storeroom_in(scenario, paint_green.then_some(P0));
    room.choose(room.goblin).unwrap();
    match waiting {
        0 => pass_around(&mut room.runner),
        1 => {}
        _ => venture(&mut room.runner, room.acererak),
    }
    pairs.map(|(shatter, ornithopter)| {
        assert_eq!(room.runner.state().stack.len(), waiting);
        room.runner
            .cast(shatter)
            .target_object(ornithopter)
            .commit();
        perf_counters::reset();
        perf_counters::reset_take_cost();
        pass_around(&mut room.runner);
        let passes = perf_counters::snapshot();
        let copies = perf_counters::take_cost_snapshot().state_copies;
        let state = room.runner.state();
        assert_eq!(state.objects[&ornithopter].zone, Zone::Graveyard);
        assert!(state.command_zone.is_empty());
        (passes.layers_full_eval, passes.layers_incremental, copies)
    })
}

/// CR 613.1: waiting room abilities read their dungeon card in the pass the game makes
/// anyway. However many wait and however often continuous effects are applied again, they
/// cost no pass and no copy of the game, with Painter's Servant reaching the card too.
#[test]
fn waiting_dungeon_rooms_cost_no_layer_pass_and_no_copy() {
    for paint_green in [false, true] {
        let none = layer_work_with_waiting_rooms(0, paint_green);
        assert!(none.iter().all(|(full, ..)| *full > 0), "{none:?}");
        for waiting in [1, 2] {
            let work = layer_work_with_waiting_rooms(waiting, paint_green);
            assert_eq!(work, none, "{waiting} waiting, painted {paint_green}");
        }
    }
}

use engine::game::object_reads::Reader;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use engine::game::combat::{
    AttackTarget, AttackedPermanentKinds, AttackerInfo, BlockHistoryPair, BlockRequirement,
    CombatRequirement, CombatState, DamageAssignment, DamageTarget,
};
use engine::game::dungeon::DungeonProgress;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::game_object::{
    BackFaceData, GameObject, ProtectionStartKey, ProtectionStartSnapshot,
};
use engine::game::printed_cards::intrinsic_copiable_values;
use engine::types::ability::{
    AbilityCost, ControllerRef, CopyTargetPurpose, Effect, KeywordAction, ReplacementCondition,
    ResolvedAbility, ThisWayCause,
};
use engine::types::attribution::ObjectAttribution;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::definitions::Definitions;
use engine::types::events::{BoundActivationCost, GameEvent, PlayerActionKind};
use engine::types::game_state::{
    AbilityActivationRecord, ActivationTargetFact, AutoPassMode, CyclingRecord, DepartedStackSpell,
    LandPlayRecord, LiminalEntrant, LiminalEntry, LinkedExileLki, LinkedExileSnapshot,
    PendingConniveReentry, PersistedGameState, PriorityPassingMode, SpellCastRecord, StackEntry,
    StackEntryKind, StackPaidSnapshot, StackResolutionAutoPassOverlay, StackResolutionBudget,
    StackResolutionEntryFence, StackResolutionPolicy, StackResolutionSession,
    StagedAttackDeclaration, TokenProjection, TrackedMemberOrigin, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef, TrackedSetId};
use engine::types::keywords::ProtectionTarget;
use engine::types::mana::{ManaColor, ManaCost};
use engine::types::phase::{PhaseStop, PhaseStopScope};
use engine::types::proposed_event::AppliedReplacementKey;
use engine::types::zones::EtbTapState;
use engine::types::{FormatConfig, GameState, Phase, PlayerId, Zone};
use syn::{Fields, GenericArgument, Item, PathArguments, Type};

const HASH_SET: &str = "serialize_with=\"crate::types::deterministic_serde::hash_set\"";
const OPTION_HASH_SET: &str =
    "serialize_with=\"crate::types::deterministic_serde::option_hash_set\"";
const HASH_MAP: &str = "serialize_with=\"crate::types::deterministic_serde::hash_map\"";
const HASH_MAP_ENTRIES: &str = "with=\"crate::types::deterministic_serde::hash_map_entries\"";
const OPTION_HASH_MAP: &str =
    "serialize_with=\"crate::types::deterministic_serde::option_hash_map\"";
const VEC_HASH_MAP: &str = "serialize_with=\"crate::types::deterministic_serde::vec_hash_map\"";
const HASH_MAP_OF_HASH_SET: &str =
    "serialize_with=\"crate::types::deterministic_serde::hash_map_of_hash_set\"";
const IM_HASH_SET: &str = "serialize_with=\"crate::types::deterministic_serde::im_hash_set\"";
const IM_HASH_MAP: &str = "serialize_with=\"crate::types::deterministic_serde::im_hash_map\"";
const OBJECT_MAP: &str = "serialize_with=\"crate::types::object_map::serialize_sorted\"";
const IM_HASH_MAP_OF_IM_HASH_MAP: &str =
    "serialize_with=\"crate::types::deterministic_serde::im_hash_map_of_im_hash_map\"";
const NUMERIC_HASH_MAP_DESERIALIZER: &str =
    "deserialize_with=\"crate::types::deterministic_serde::deserialize_numeric_hash_map\"";
const OPTION_NUMERIC_HASH_MAP_DESERIALIZER: &str =
    "deserialize_with=\"crate::types::deterministic_serde::deserialize_option_numeric_hash_map\"";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Classification {
    Canonical(&'static str),
    SerdeSkip,
    DeserializeOnlyOrRuntime,
}

#[derive(Debug, Clone, Copy)]
struct OwnerSpec {
    shape: &'static str,
    classification: Classification,
    map_key_types: &'static [&'static str],
    numeric_deserializer: Option<&'static str>,
}

#[derive(Debug)]
struct DiscoveredOwner {
    shape: String,
    serde: String,
    map_key_types: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundTripGroup {
    DirectGameState,
    CombatState,
    DeclareAttackers,
    DeclareBlockers,
}

#[derive(Debug, Clone, Copy)]
struct NumericRoundTripOwner {
    id: &'static str,
    map_key_types: &'static [&'static str],
    group: RoundTripGroup,
    numeric_deserializer: Option<&'static str>,
}

const NUMERIC_MAP_ROUND_TRIP_OWNERS: &[NumericRoundTripOwner] = &[
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::objects", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::stack_paid_facts", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::liminal_entries", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::attribution", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::tracked_object_sets", map_key_types: &["TrackedSetId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::tracked_set_member_causes", map_key_types: &["TrackedSetId", "ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::tracked_set_member_origins", map_key_types: &["TrackedSetId", "ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::tracked_set_participants", map_key_types: &["TrackedSetId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::commander_cast_count", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::commander_cast_owners", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::auto_pass", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::staged_attack_declarations", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::phase_stops", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::priority_passing_modes", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lands_tapped_for_mana", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::prepaid_mulligan_bottoms", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::loyalty_abilities_activated_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::extra_loyalty_activations_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::object_counter_placement_count_this_turn", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::cards_exiled_with_source_this_turn", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::first_card_drawn_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::cards_drawn_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::spells_cast_this_game", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::spells_cast_this_game_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::cycles_completed_this_game_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::spells_cast_this_turn_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::abilities_activated_this_turn_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lands_played_this_turn_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::attacking_creatures_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::attacked_defenders_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::attacked_players_directly_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::attacked_defenders_last_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::creature_attacked_defenders_this_turn", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::cards_discarded_this_turn_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::mana_spent_on_spells_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::last_effect_counts_by_player", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::scoped_reveal_sets", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::stack_trigger_event_batches", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::stack_trigger_firings", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lki_cache", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lki_copiable_values", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lki_by_incarnation", map_key_types: &["ObjectId", "u64"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::lki_copiable_values_by_incarnation", map_key_types: &["ObjectId", "u64"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::departed_stack_spells", map_key_types: &["ObjectId", "u64"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::departed_activated_abilities", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::departed_triggered_abilities", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::linked_exile_lki", map_key_types: &["ObjectId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::ring_level", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::ring_tempt_count", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::ring_bearer", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::dungeon_progress", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::GameState::planar_die_actions_this_turn", map_key_types: &["PlayerId"], group: RoundTripGroup::DirectGameState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::attacked_permanents", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::attacked_permanent_kinds", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::blocker_assignments", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::blocker_to_attacker", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::attacked_defenders_this_combat", map_key_types: &["PlayerId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::creature_attacked_defenders_this_combat", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/game/combat.rs::CombatState::damage_assignments", map_key_types: &["ObjectId"], group: RoundTripGroup::CombatState, numeric_deserializer: None },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareAttackers::valid_attack_targets_by_attacker", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareAttackers, numeric_deserializer: Some(OPTION_NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareAttackers::attacker_constraints", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareAttackers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareAttackers::valid_attacker_ids_by_owner", map_key_types: &["PlayerId"], group: RoundTripGroup::DeclareAttackers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::valid_block_targets", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::block_requirements", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::blocker_constraints", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::must_be_blocked_targets", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::block_capacities", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
    NumericRoundTripOwner { id: "src/types/game_state.rs::WaitingFor::DeclareBlockers::block_draft_rooms", map_key_types: &["ObjectId"], group: RoundTripGroup::DeclareBlockers, numeric_deserializer: Some(NUMERIC_HASH_MAP_DESERIALIZER) },
];

fn owner_id(file: &str, owner: &str, variant: Option<&str>, field: &str) -> String {
    match variant {
        Some(variant) => format!("{file}::{owner}::{variant}::{field}"),
        None => format!("{file}::{owner}::{field}"),
    }
}

fn add_spec(
    specs: &mut BTreeMap<String, OwnerSpec>,
    file: &str,
    owner: &str,
    variant: Option<&str>,
    field: &'static str,
    shape: &'static str,
    classification: Classification,
) {
    let id = owner_id(file, owner, variant, field);
    assert!(
        specs
            .insert(
                id.clone(),
                OwnerSpec {
                    shape,
                    classification,
                    map_key_types: &[],
                    numeric_deserializer: None,
                },
            )
            .is_none(),
        "duplicate owner spec: {id}"
    );
}

/// The hand-maintained census of every serialized hash-backed owner and the
/// adapter each one must name; the census test compares it against the owners
/// discovered in the source files.
fn expected_manifest() -> BTreeMap<String, OwnerSpec> {
    let mut specs = BTreeMap::new();
    let game_state = "src/types/game_state.rs";

    for field in [
        "commander_declined_zone_return",
        "objects_that_dealt_damage",
        "triggers_fired_this_turn",
        "triggers_fired_this_turn_per_opponent",
        "triggers_fired_this_game",
        "triggered_abilities_added_mana_this_turn",
        "crew_activated_this_turn",
        "crew_resolved_this_turn",
        "crew_history_this_turn",
        "creatures_fought_this_turn",
        "exerted_this_turn",
        "graveyard_cast_permissions_used",
        "graveyard_cast_permissions_used_per_type",
        "hand_cast_free_permissions_used",
        "alt_cost_grant_permissions_used",
        "exile_play_permissions_used",
        "exile_play_single_use_consumed",
        "exile_cast_permissions_used",
        "top_of_library_cast_permissions_used",
        "players_who_searched_library_this_turn",
        "players_attacked_this_step",
        "players_attacked_this_turn",
        "creatures_attacked_this_turn",
        "creatures_blocked_this_turn",
        "creature_blocked_attackers_this_turn",
        "players_who_created_token_this_turn",
        "players_who_flipped_coins_this_turn",
        "players_who_discarded_card_this_turn",
        "players_who_sacrificed_artifact_this_turn",
        "assassin_or_commander_dealt_combat_damage_this_turn",
        "modal_modes_chosen_this_turn",
        "modal_modes_chosen_this_game",
        "revealed_cards",
        "player_actions_this_way",
        "city_blessing",
    ] {
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            "HashSet",
            Classification::Canonical(HASH_SET),
        );
    }
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "public_revealed_cards",
        "Box<HashSet>",
        Classification::Canonical(HASH_SET),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "enduring_story",
        "Box<HashSet>",
        Classification::Canonical(HASH_SET),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "trigger_indicated_actions_this_turn",
        "Box<HashSet>",
        Classification::Canonical(HASH_SET),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "creature_types_dealt_combat_damage_this_turn",
        "im::HashSet",
        Classification::Canonical(IM_HASH_SET),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "batched_zone_change_trigger_fired",
        "im::HashSet",
        Classification::Canonical(IM_HASH_SET),
    );

    for field in [
        "stack_paid_facts",
        "liminal_entries",
        "tracked_set_participants",
        "commander_cast_count",
        "commander_cast_owners",
        "auto_pass",
        "phase_stops",
        "priority_passing_modes",
        "lands_tapped_for_mana",
        "prepaid_mulligan_bottoms",
        "loyalty_abilities_activated_this_turn",
        "extra_loyalty_activations_this_turn",
        "object_counter_placement_count_this_turn",
        "cards_exiled_with_source_this_turn",
        "first_card_drawn_this_turn",
        "cards_drawn_this_turn",
        "spells_cast_this_game",
        "spells_cast_this_game_by_player",
        "cycles_completed_this_game_by_player",
        "spells_cast_this_turn_by_player",
        "lands_played_this_turn_by_player",
        "attacking_creatures_this_turn",
        "cards_discarded_this_turn_by_player",
        "mana_spent_on_spells_this_turn",
        "last_effect_counts_by_player",
        "scoped_reveal_sets",
        "stack_trigger_event_batches",
        "stack_trigger_firings",
        "linked_exile_lki",
        "ring_level",
        "ring_tempt_count",
        "ring_bearer",
        "dungeon_progress",
        "planar_die_actions_this_turn",
    ] {
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            "HashMap",
            Classification::Canonical(HASH_MAP),
        );
    }
    // Boxed since the stack-budget fix: the map rides in every GameState by
    // value but is populated only mid-declaration.
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "staged_attack_declarations",
        "Box<HashMap>",
        Classification::Canonical(HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "abilities_activated_this_turn_by_player",
        "Box<HashMap>",
        Classification::Canonical(HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "tracked_set_member_causes",
        "im::HashMap<im::HashMap>",
        Classification::Canonical(IM_HASH_MAP_OF_IM_HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "tracked_set_member_origins",
        "im::HashMap<im::HashMap>",
        Classification::Canonical(IM_HASH_MAP_OF_IM_HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "steps_to_skip",
        "Vec<HashMap>",
        Classification::Canonical(VEC_HASH_MAP),
    );
    for field in [
        "attacked_defenders_this_turn",
        "attacked_players_directly_this_turn",
        "creature_attacked_defenders_this_turn",
    ] {
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            "HashMap<HashSet>",
            Classification::Canonical(HASH_MAP_OF_HASH_SET),
        );
    }
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "attacked_defenders_last_turn",
        "Box<HashMap<HashSet>>",
        Classification::Canonical(HASH_MAP_OF_HASH_SET),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "objects",
        "ObjectMap",
        Classification::Canonical(OBJECT_MAP),
    );
    for field in [
        "attribution",
        "lki_cache",
        "lki_copiable_values",
        "tracked_object_sets",
        "departed_activated_abilities",
        "departed_triggered_abilities",
    ] {
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            "im::HashMap",
            Classification::Canonical(IM_HASH_MAP),
        );
    }
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "lki_by_incarnation",
        "im::HashMap<im::HashMap>",
        Classification::Canonical(IM_HASH_MAP_OF_IM_HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "lki_copiable_values_by_incarnation",
        "im::HashMap<im::HashMap>",
        Classification::Canonical(IM_HASH_MAP_OF_IM_HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "departed_stack_spells",
        "im::HashMap<im::HashMap>",
        Classification::Canonical(IM_HASH_MAP_OF_IM_HASH_MAP),
    );
    add_spec(
        &mut specs,
        game_state,
        "GameState",
        None,
        "trigger_fire_counts_this_turn",
        "HashMap",
        Classification::Canonical(HASH_MAP_ENTRIES),
    );
    // CR 602.5c: the activation counters are keyed by the per-acquisition
    // `AbilityUsageKey`, so they name the dedicated adapter. The resolution
    // tally names its own adapter, which reuses the usage-key encoding for
    // activated keys and keeps `{source}_{index}` for slot keys. The
    // departed-incarnation twins name their own adapter, which reuses the
    // usage-key encoding under a leading incarnation segment.
    for (field, shape, adapter) in [
        (
            "activated_abilities_this_turn",
            "im::HashMap",
            "with=\"ability_usage_key_map\"",
        ),
        (
            "activated_abilities_this_game",
            "im::HashMap",
            "with=\"ability_usage_key_map\"",
        ),
        (
            "departed_activated_abilities_this_turn",
            "im::HashMap",
            "with=\"departed_tally_map\"",
        ),
        (
            "departed_activated_abilities_this_game",
            "im::HashMap",
            "with=\"departed_tally_map\"",
        ),
        (
            "departed_ability_resolutions_this_turn",
            "im::HashMap",
            "with=\"departed_tally_map\"",
        ),
        (
            "ability_resolutions_this_turn",
            "im::HashMap",
            "with=\"ability_resolution_key_map\"",
        ),
        // CR 400.7: the tap tally is keyed by object incarnation and names its
        // own `"<id>#<incarnation>"` string-key adapter.
        (
            "object_tap_count_this_turn",
            "HashMap",
            "with=\"object_incarnation_tally_map\"",
        ),
    ] {
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            shape,
            Classification::Canonical(adapter),
        );
    }

    for field in [
        "static_gate_truth",
        "remote_type_layer_recipients",
        "remote_ability_layer_recipients",
        "started_static_effects",
        "card_face_registry",
        "meld_pair_registry",
        "pending_taps_for_mana_overrides",
        "combat_prevention_tally",
    ] {
        let shape = match field {
            "remote_type_layer_recipients"
            | "remote_ability_layer_recipients"
            | "started_static_effects" => "im::HashSet",
            "card_face_registry" | "meld_pair_registry" => "Arc<HashMap>",
            "combat_prevention_tally" => "Option<HashMap>",
            "static_gate_truth" => "im::HashMap",
            _ => "HashMap",
        };
        add_spec(
            &mut specs,
            game_state,
            "GameState",
            None,
            field,
            shape,
            Classification::SerdeSkip,
        );
    }

    add_spec(
        &mut specs,
        game_state,
        "StagedBatchDelivery",
        None,
        "destruction_member_index",
        "Option<HashMap>",
        Classification::SerdeSkip,
    );

    add_spec(
        &mut specs,
        game_state,
        "CounterAddedLedger",
        None,
        "index",
        "Option<im::HashMap>",
        Classification::SerdeSkip,
    );

    for (owner, field, shape) in [
        ("PublicStateDirty", "dirty_objects", "HashSet"),
        ("PublicStateDirty", "dirty_players", "HashSet"),
        ("TriggerIndex", "by_key", "im::HashMap"),
        ("ReplacementIndex", "by_event", "im::HashMap"),
        // A lexical capture held only while one staged member delivers.
        ("StagedLibraryShuffleCapture", "rider_applied", "HashSet"),
    ] {
        add_spec(
            &mut specs,
            game_state,
            owner,
            None,
            field,
            shape,
            Classification::DeserializeOnlyOrRuntime,
        );
    }

    for (owner, variant, field, shape, adapter) in [
        (
            "WaitingFor",
            Some("DeclareAttackers"),
            "valid_attack_targets_by_attacker",
            "Option<HashMap>",
            OPTION_HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareAttackers"),
            "attacker_constraints",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareAttackers"),
            "valid_attacker_ids_by_owner",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "valid_block_targets",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "block_requirements",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "blocker_constraints",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "must_be_blocked_targets",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "block_capacities",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("DeclareBlockers"),
            "block_draft_rooms",
            "HashMap",
            HASH_MAP,
        ),
        (
            "WaitingFor",
            Some("ChooseOneOfBranch"),
            "replacement_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "PendingChooseOneOf",
            None,
            "replacement_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "PendingBatchDeliveries",
            None,
            "replacement_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "PendingBatchDeliveries",
            None,
            "pre_entry_battlefield",
            "Option<HashSet>",
            OPTION_HASH_SET,
        ),
        (
            "PendingBatchZoneChangeCause",
            Some("Draw"),
            "seed_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "PendingBatchZoneMoveRequest",
            None,
            "replacement_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "LiminalEntry",
            None,
            "replacement_applied",
            "HashSet",
            HASH_SET,
        ),
        (
            "PendingConniveReentry",
            None,
            "applied",
            "HashSet",
            HASH_SET,
        ),
        ("PostReplacementDrain", None, "applied", "HashSet", HASH_SET),
        ("PendingDrawDelivery", None, "applied", "HashSet", HASH_SET),
        ("DrawSequenceFrame", None, "applied", "HashSet", HASH_SET),
        ("DrawDealerSeat", None, "applied", "HashSet", HASH_SET),
        (
            "PendingHordeReveal",
            Some("TokenCreation"),
            "before",
            "HashSet",
            HASH_SET,
        ),
    ] {
        add_spec(
            &mut specs,
            game_state,
            owner,
            variant,
            field,
            shape,
            Classification::Canonical(adapter),
        );
    }

    for (file, owner, variant, field, shape, classification) in [
        (
            "src/types/player.rs",
            "Player",
            None,
            "bending_types_this_turn",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/types/player.rs",
            "Player",
            None,
            "player_counters",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/object_reads.rs",
            "SnapshotCounters",
            None,
            "map",
            "HashMap",
            Classification::Canonical("with=\"counter_map_serde\""),
        ),
        (
            "src/types/ability.rs",
            "ResolvedAbility",
            None,
            "replacement_applied",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/types/resolution.rs",
            "ChangeZoneFrame",
            None,
            "devour_eligible_snapshot",
            "Option<HashSet>",
            Classification::Canonical(OPTION_HASH_SET),
        ),
        (
            "src/types/resolution.rs",
            "LegacyChangeZoneWire",
            None,
            "devour_eligible_snapshot",
            "Option<HashSet>",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/types/resolution.rs",
            "LegacyReplacementTailsWire",
            None,
            "post_replacement_applied",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "protection_start_snapshots",
            "HashMap",
            Classification::Canonical(HASH_MAP_ENTRIES),
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "legacy_protection_start_exempt_attachments",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "counters",
            "HashMap",
            Classification::Canonical("with=\"counter_map_serde\""),
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "specialize_faces",
            "Option<HashMap>",
            Classification::Canonical(OPTION_HASH_MAP),
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "goaded_by",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/game_object.rs",
            "GameObject",
            None,
            "detained_by",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "attacked_permanents",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "attacked_permanent_kinds",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "blocker_assignments",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "blocker_to_attacker",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "attacked_defenders_this_combat",
            "HashMap<HashSet>",
            Classification::Canonical(HASH_MAP_OF_HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "creature_attacked_defenders_this_combat",
            "HashMap<HashSet>",
            Classification::Canonical(HASH_MAP_OF_HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "attacking_incarnations_this_combat",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "required_attacker_incarnations_this_combat",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "creature_blocked_attackers_this_combat",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "removed_attackers_this_combat",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "damage_assignments",
            "HashMap",
            Classification::Canonical(HASH_MAP),
        ),
        (
            "src/game/combat.rs",
            "CombatState",
            None,
            "first_strike_participants",
            "Option<HashSet>",
            Classification::Canonical(OPTION_HASH_SET),
        ),
        (
            "src/types/game_state.rs",
            "CachedAttackTargetSupport",
            None,
            "valid_attack_targets_by_attacker",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/types/game_state.rs",
            "CachedAttackTargetSupport",
            None,
            "attacker_constraints",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "AttackDeclarationConstraints",
            None,
            "legal_targets",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "AttackDeclarationConstraints",
            None,
            "needs_companion",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "AttackDeclarationConstraints",
            None,
            "must_be_sole",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "SearchPruneBounds",
            None,
            "committed_per_attacker",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "SearchPruneBounds",
            None,
            "committed_blockers",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "SearchPruneBounds",
            None,
            "max_per_attacker",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "ProbeSkipCache",
            None,
            "limits",
            "HashMap",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/combat.rs",
            "ProbeSkipCache",
            None,
            "maxed",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/types/game_state.rs",
            "BlockDeclarationBackup",
            None,
            "blocked_attackers_this_turn",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/types/game_state.rs",
            "BlockDeclarationBackup",
            None,
            "blocked_this_turn",
            "HashSet",
            Classification::Canonical(HASH_SET),
        ),
        (
            "src/game/zone_pipeline.rs",
            "IndividuallyNamedCards",
            None,
            "ids",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/zone_pipeline.rs",
            "ZoneChangeCause",
            Some("Draw"),
            "seed_applied",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/zone_pipeline.rs",
            "ZoneMoveRequest",
            None,
            "replacement_applied",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/zone_pipeline.rs",
            "MemberDeliveryOwner",
            None,
            "population_devour_snapshot",
            "Option<HashSet>",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/types/game_state.rs",
            "StagedBatchDelivery",
            None,
            "population_devour_snapshot",
            "Option<HashSet>",
            Classification::Canonical(OPTION_HASH_SET),
        ),
        (
            "src/types/game_state.rs",
            "DetachedStagedEntry",
            None,
            "pre_entry_battlefield",
            "Option<HashSet>",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/effects/choose_one_of.rs",
            "PromptRequest",
            None,
            "replacement_applied",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
        (
            "src/game/effects/choose_one_of.rs",
            "BranchSelection",
            None,
            "replacement_applied",
            "HashSet",
            Classification::DeserializeOnlyOrRuntime,
        ),
    ] {
        add_spec(
            &mut specs,
            file,
            owner,
            variant,
            field,
            shape,
            classification,
        );
    }

    for variant in [
        "ZoneChange",
        "Damage",
        "Draw",
        "SearchFound",
        "Scry",
        "Mill",
        "CoinFlip",
        "RollDice",
        "Explore",
        "Connive",
        "Proliferate",
        "LifeGain",
        "LifeLoss",
        "AddCounter",
        "RemoveCounter",
        "MoveCounter",
        "CreateToken",
        "TokenEntry",
        "OutsideGameCardEntry",
        "Discard",
        "Tap",
        "Untap",
        "TurnFaceUp",
        "Destroy",
        "Sacrifice",
        "BeginTurn",
        "BeginPhase",
        "ProduceMana",
        "EmptyManaPool",
        "Planeswalk",
        "Attach",
    ] {
        add_spec(
            &mut specs,
            "src/types/proposed_event.rs",
            "ProposedEvent",
            Some(variant),
            "applied",
            "HashSet",
            Classification::Canonical(HASH_SET),
        );
    }
    add_spec(
        &mut specs,
        "src/types/proposed_event.rs",
        "TokenBatch",
        None,
        "applied",
        "HashSet",
        Classification::Canonical(HASH_SET),
    );

    let id = owner_id(
        "src/game/combat.rs",
        "BattlefieldGoadSources",
        None,
        "transients",
    );
    assert!(
        specs
            .insert(
                id.clone(),
                OwnerSpec {
                    shape: "HashMap",
                    classification: Classification::DeserializeOnlyOrRuntime,
                    map_key_types: &["ObjectId"],
                    numeric_deserializer: None,
                },
            )
            .is_none(),
        "duplicate owner spec: {id}"
    );

    for owner in NUMERIC_MAP_ROUND_TRIP_OWNERS {
        let spec = specs.get_mut(owner.id).unwrap_or_else(|| {
            panic!(
                "numeric round-trip owner missing from manifest: {}",
                owner.id
            )
        });
        spec.map_key_types = owner.map_key_types;
        spec.numeric_deserializer = owner.numeric_deserializer;
    }

    specs
}

fn first_type_argument(segment: &syn::PathSegment) -> Option<&Type> {
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return None;
    };
    arguments.args.iter().find_map(|argument| match argument {
        GenericArgument::Type(ty) => Some(ty),
        _ => None,
    })
}

fn nth_type_argument(segment: &syn::PathSegment, index: usize) -> Option<&Type> {
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return None;
    };
    arguments
        .args
        .iter()
        .filter_map(|argument| match argument {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })
        .nth(index)
}

fn type_label(ty: &Type) -> String {
    match ty {
        Type::Path(path) => path.path.segments.last().map_or_else(
            || "<empty-path>".to_string(),
            |segment| segment.ident.to_string(),
        ),
        Type::Tuple(tuple) => format!(
            "({})",
            tuple
                .elems
                .iter()
                .map(type_label)
                .collect::<Vec<_>>()
                .join(",")
        ),
        _ => "<complex-type>".to_string(),
    }
}

/// The key type labels of every unordered map nested in `ty`, outermost first,
/// looking through `Option`, `Vec`, `Arc` and `Box` and into map values.
fn unordered_map_key_types(ty: &Type) -> Vec<String> {
    let Type::Path(path) = ty else {
        return Vec::new();
    };
    let Some(segment) = path.path.segments.last() else {
        return Vec::new();
    };
    match segment.ident.to_string().as_str() {
        "Option" | "Vec" | "Arc" | "Box" => first_type_argument(segment)
            .map(unordered_map_key_types)
            .unwrap_or_default(),
        "HashMap" => {
            let mut keys = nth_type_argument(segment, 0)
                .map(type_label)
                .into_iter()
                .collect::<Vec<_>>();
            if let Some(value) = nth_type_argument(segment, 1) {
                keys.extend(unordered_map_key_types(value));
            }
            keys
        }
        "SpecializeFaceMap" => vec!["ManaColor".to_string()],
        "ObjectMap" => vec!["ObjectId".to_string()],
        _ => Vec::new(),
    }
}

/// The hash-backed container shape of `ty` as the census labels it, or `None`
/// when `ty` holds no hash-backed container (such fields are not census owners).
fn hash_shape(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else {
        return None;
    };
    let segment = path.path.segments.last()?;
    let name = segment.ident.to_string();
    match name.as_str() {
        "Option" | "Vec" | "Arc" | "Box" => {
            hash_shape(first_type_argument(segment)?).map(|inner| format!("{name}<{inner}>"))
        }
        "HashSet" => Some(
            if path.path.segments.iter().any(|part| part.ident == "im") {
                "im::HashSet".to_string()
            } else {
                "HashSet".to_string()
            },
        ),
        "HashMap" => {
            let prefix = if path.path.segments.iter().any(|part| part.ident == "im") {
                "im::HashMap"
            } else {
                "HashMap"
            };
            Some(match nth_type_argument(segment, 1).and_then(hash_shape) {
                Some(inner) => format!("{prefix}<{inner}>"),
                None => prefix.to_string(),
            })
        }
        "SpecializeFaceMap" => Some("HashMap".to_string()),
        "ObjectMap" => Some("ObjectMap".to_string()),
        _ => None,
    }
}

fn serde_metadata(attributes: &[syn::Attribute]) -> String {
    attributes
        .iter()
        .filter(|attribute| attribute.path().is_ident("serde"))
        .filter_map(|attribute| match &attribute.meta {
            syn::Meta::List(list) => Some(list.tokens.to_string().replace(' ', "")),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn discover_fields(
    discovered: &mut BTreeMap<String, DiscoveredOwner>,
    file: &str,
    owner: &str,
    variant: Option<&str>,
    fields: &Fields,
) {
    let Fields::Named(fields) = fields else {
        return;
    };
    for field in &fields.named {
        let Some(shape) = hash_shape(&field.ty) else {
            continue;
        };
        let field_name = field.ident.as_ref().expect("named field").to_string();
        let id = owner_id(file, owner, variant, &field_name);
        let serde = serde_metadata(&field.attrs);
        let map_key_types = unordered_map_key_types(&field.ty);
        assert!(
            discovered
                .insert(
                    id.clone(),
                    DiscoveredOwner {
                        shape,
                        serde,
                        map_key_types,
                    },
                )
                .is_none(),
            "duplicate discovered owner: {id}"
        );
    }
}

fn discover_file(discovered: &mut BTreeMap<String, DiscoveredOwner>, file: &str, source: &str) {
    let syntax = syn::parse_file(source).unwrap_or_else(|error| panic!("parse {file}: {error}"));
    for item in syntax.items {
        match item {
            Item::Struct(item) => discover_fields(
                discovered,
                file,
                &item.ident.to_string(),
                None,
                &item.fields,
            ),
            Item::Enum(item) => {
                let owner = item.ident.to_string();
                for variant in item.variants {
                    discover_fields(
                        discovered,
                        file,
                        &owner,
                        Some(&variant.ident.to_string()),
                        &variant.fields,
                    );
                }
            }
            Item::Macro(item) => {
                if let Some(game_state) = declared_game_state(&item) {
                    discover_fields(discovered, file, "GameState", None, &game_state.fields);
                }
            }
            _ => {}
        }
    }
}

fn declared_game_state(item: &syn::ItemMacro) -> Option<syn::ItemStruct> {
    item.mac
        .path
        .segments
        .last()
        .is_some_and(|segment| segment.ident == "declare_game_state")
        .then(|| {
            let synthetic = format!("struct GameState {{ {} }}", item.mac.tokens);
            syn::parse_str(&synthetic)
                .unwrap_or_else(|error| panic!("parse declare_game_state fields: {error}"))
        })
}

fn discovered_manifest() -> BTreeMap<String, DiscoveredOwner> {
    let mut discovered = BTreeMap::new();
    for (file, source) in [
        (
            "src/types/game_state.rs",
            include_str!("../../src/types/game_state.rs"),
        ),
        (
            "src/types/player.rs",
            include_str!("../../src/types/player.rs"),
        ),
        (
            "src/types/events.rs",
            include_str!("../../src/types/events.rs"),
        ),
        (
            "src/types/ability.rs",
            include_str!("../../src/types/ability.rs"),
        ),
        (
            "src/types/proposed_event.rs",
            include_str!("../../src/types/proposed_event.rs"),
        ),
        (
            "src/types/resolution.rs",
            include_str!("../../src/types/resolution.rs"),
        ),
        (
            "src/game/game_object.rs",
            include_str!("../../src/game/game_object.rs"),
        ),
        (
            "src/game/object_reads.rs",
            include_str!("../../src/game/object_reads.rs"),
        ),
        (
            "src/game/combat.rs",
            include_str!("../../src/game/combat.rs"),
        ),
        (
            "src/game/zone_pipeline.rs",
            include_str!("../../src/game/zone_pipeline.rs"),
        ),
        (
            "src/game/effects/choose_one_of.rs",
            include_str!("../../src/game/effects/choose_one_of.rs"),
        ),
        (
            "../phase-ast/src/types/ability.rs",
            include_str!("../../../phase-ast/src/types/ability.rs"),
        ),
        (
            "../phase-ast/src/types/player.rs",
            include_str!("../../../phase-ast/src/types/player.rs"),
        ),
        (
            "../phase-ast/src/types/game_state_kinds.rs",
            include_str!("../../../phase-ast/src/types/game_state_kinds.rs"),
        ),
        (
            "../phase-ast/src/types/event_kinds.rs",
            include_str!("../../../phase-ast/src/types/event_kinds.rs"),
        ),
        (
            "../phase-ast/src/types/object_data.rs",
            include_str!("../../../phase-ast/src/types/object_data.rs"),
        ),
        (
            "../phase-ast/src/types/attack_target.rs",
            include_str!("../../../phase-ast/src/types/attack_target.rs"),
        ),
        (
            "../phase-ast/src/types/token_spec.rs",
            include_str!("../../../phase-ast/src/types/token_spec.rs"),
        ),
    ] {
        discover_file(&mut discovered, file, source);
    }
    discovered
}

#[test]
fn serde_hash_owner_census_is_exhaustive_and_every_canonical_owner_names_its_adapter() {
    let expected = expected_manifest();
    let discovered = discovered_manifest();
    let expected_ids: BTreeSet<_> = expected.keys().cloned().collect();
    let discovered_ids: BTreeSet<_> = discovered.keys().cloned().collect();

    let missing = expected_ids.difference(&discovered_ids).collect::<Vec<_>>();
    let unexpected = discovered_ids
        .difference(&expected_ids)
        .map(|id| {
            let owner = &discovered[id];
            format!("{id} shape={} serde={}", owner.shape, owner.serde)
        })
        .collect::<Vec<_>>();
    assert!(
        missing.is_empty() && unexpected.is_empty(),
        "serde hash owner census mismatch\nmissing expected owners: {missing:#?}\nunclassified discovered owners: {unexpected:#?}"
    );

    let numeric_key_types = ["ObjectId", "PlayerId", "TrackedSetId", "u64"];
    let discovered_numeric_ids: BTreeSet<_> = discovered
        .iter()
        .filter(|(_, owner)| {
            !owner.map_key_types.is_empty()
                && owner
                    .map_key_types
                    .iter()
                    .all(|key| numeric_key_types.contains(&key.as_str()))
        })
        .filter(|(id, _)| {
            matches!(
                expected[id.as_str()].classification,
                Classification::Canonical(_)
            )
        })
        .map(|(id, _)| id.clone())
        .collect();
    let expected_numeric_ids: BTreeSet<_> = NUMERIC_MAP_ROUND_TRIP_OWNERS
        .iter()
        .map(|owner| owner.id.to_string())
        .collect();
    assert_eq!(
        discovered_numeric_ids, expected_numeric_ids,
        "numeric map owners and explicit populated round-trip assignments diverged"
    );

    for (id, spec) in expected {
        let actual = &discovered[&id];
        assert_eq!(
            actual.shape, spec.shape,
            "{id}: discovered hash shape changed; classification={:?}, serde={}",
            spec.classification, actual.serde
        );
        if !spec.map_key_types.is_empty() {
            assert_eq!(
                actual.map_key_types, spec.map_key_types,
                "{id}: numeric map key type path changed"
            );
            match spec.numeric_deserializer {
                Some(adapter) => assert!(
                    actual.serde.contains(adapter),
                    "{id}: missing numeric map-key deserializer {adapter}; actual serde={}",
                    actual.serde
                ),
                None => assert!(
                    !actual.serde.contains(NUMERIC_HASH_MAP_DESERIALIZER)
                        && !actual.serde.contains(OPTION_NUMERIC_HASH_MAP_DESERIALIZER),
                    "{id}: field-local numeric deserializer is not justified here; actual serde={}",
                    actual.serde
                ),
            }
        }
        match spec.classification {
            Classification::Canonical(adapter) => assert!(
                actual.serde.contains(adapter),
                "{id}: shape={} classification={:?}; missing serde adapter {adapter}; actual serde={}",
                actual.shape,
                spec.classification,
                actual.serde
            ),
            Classification::SerdeSkip => assert!(
                actual.serde.split(';').any(|attribute| {
                    attribute == "skip"
                        || attribute.split(',').any(|part| part == "skip")
                }),
                "{id}: shape={} classification={:?}; expected serde(skip); actual serde={}",
                actual.shape,
                spec.classification,
                actual.serde
            ),
            Classification::DeserializeOnlyOrRuntime => {}
        }
    }

    assert_eq!(
        NUMERIC_MAP_ROUND_TRIP_OWNERS.len(),
        68,
        "the reviewed numeric-map owner matrix must remain exact"
    );
    for group in [
        RoundTripGroup::DirectGameState,
        RoundTripGroup::CombatState,
        RoundTripGroup::DeclareAttackers,
        RoundTripGroup::DeclareBlockers,
    ] {
        assert!(
            NUMERIC_MAP_ROUND_TRIP_OWNERS
                .iter()
                .any(|owner| owner.group == group),
            "numeric round-trip group {group:?} has no assigned owner"
        );
    }
}

/// Kept: the client names it.
const KEPT_CLIENT_READ: &[&str] = &[
    "turn_number",
    "active_player",
    "phase",
    "players",
    "card_back_seats",
    "priority_player",
    "turn_decision_controller",
    "active_library_searches",
    "active_search_decision_controls",
    "objects",
    "next_object_id",
    "next_pip_id",
    "ability_onset_record",
    "battlefield",
    "stack",
    "stack_paid_facts",
    "exile",
    "command_zone",
    "rng_seed",
    "rng",
    "combat",
    "waiting_for",
    "resolve_all_consent_run",
    "interaction_session_id",
    "interaction_generation",
    "has_pending_cast",
    "allows_cancel_cast",
    "lands_played_this_turn",
    "max_lands_per_turn",
    "priority_pass_count",
    "pending_replacement",
    "next_timestamp",
    "transient_continuous_effects",
    "next_continuous_effect_id",
    "next_end_effect_group_id",
    "attribution",
    "day_night",
    "pending_trigger",
    "exile_links",
    "commander_cast_count",
    "extra_turns",
    "scheduled_turn_controls",
    "seat_order",
    "format_config",
    "eliminated_players",
    "commander_damage",
    "priority_passes",
    "auto_pass",
    "phase_stops",
    "priority_passing_modes",
    "priority_passing_returns",
    "priority_passing_interrupted",
    "pass_turn_shortcuts",
    "lands_tapped_for_mana",
    "debug_mode",
    "debug_permitted",
    "unbounded_resources",
    "unimplemented_oracle_ids",
    "pending_trigger_abandons",
    "loop_detection",
    "loop_keys_held",
    "match_config",
    "match_phase",
    "match_score",
    "match_forfeit_result",
    "game_record",
    "damage_tally",
    "game_number",
    "current_starting_player",
    "next_game_chooser",
    "deck_pools",
    "outside_game_cards_brought_in",
    "sideboard_submitted",
    "steps_started_this_turn",
    "pending_next_spell_modifiers",
    "revealed_cards",
    "public_revealed_cards",
    "pending_player_scope_unless_punishment",
    "may_trigger_auto_choices",
    "un_actions",
    "say_payment",
    "replacement_auto_choices",
    "priority_yields",
    "booster_pack_pool",
    "private_look_ids",
    "private_look_player",
    "monarch",
    "city_blessing",
    "enduring_story",
    "epic_effects",
    "restrictions",
    "resolving_stack_entry",
    "pending_cast",
    "ring_level",
    "ring_tempt_count",
    "ring_bearer",
    "dungeon_progress",
    "planar_deck",
    "planar_controller",
    "scheme_deck",
    "scheme_history",
    "archenemy",
    "horde_seats",
    "boss_stage",
    "initiative",
];

/// Kept: `filter_state_for_scope` clears it, so a projection serializes it empty.
const KEPT_CLEARED_BY_PROJECTION: &[&str] = &[
    "liminal_entries",
    "pending_activations",
    "return_result_frames",
    "activated_abilities_this_turn",
    "activated_abilities_this_game",
    "departed_activated_abilities_this_turn",
    "departed_activated_abilities_this_game",
    "abilities_activated_this_turn_by_player",
    "stack_bound_reveals",
    "product_knowledge_state",
    "completed_hidden_search_audiences",
    "unindexed_library_pile_reveals",
    "control_change_captures",
    "control_change_observations",
    "loss_notes", // Saved for loss attribution on resume; viewer projections clear and omit it.
];

/// Kept: bounded by player count, commander count, type or name.
const KEPT_BOUNDED_BY_PLAYERS_OR_TYPES: &[&str] = &[
    "paradigm_primed",
    "commander_cast_owners",
    "commander_declined_zone_return",
    "prepaid_mulligan_bottoms",
    "debug_infinite_mana",
    "unbounded_rising",
    "loyalty_abilities_activated_this_turn",
    "extra_loyalty_activations_this_turn",
    "first_card_drawn_this_turn",
    "spells_cast_this_game",
    "players_who_searched_library_this_turn",
    "players_attacked_this_step",
    "players_attacked_this_turn",
    "attacking_creatures_this_turn",
    "attacked_defenders_this_turn",
    "attacked_players_directly_this_turn",
    "attacked_defenders_last_turn",
    "players_who_created_token_this_turn",
    "players_who_flipped_coins_this_turn",
    "players_who_discarded_card_this_turn",
    "cards_discarded_this_turn_by_player",
    "players_who_sacrificed_artifact_this_turn",
    "assassin_or_commander_dealt_combat_damage_this_turn",
    "creature_types_dealt_combat_damage_this_turn",
    "mana_spent_on_spells_this_turn",
    "decision_templates",
    "scoped_reveal_sets",
    "last_vote_ballots",
    "last_effect_counts_by_player",
    "planar_die_actions_this_turn",
];

/// Kept: live state whose entries leave with their subject, fire, or are recomputed.
const KEPT_LIVE_STATE: &[&str] = &[
    "active_interaction_slots",
    "staged_attack_declarations",
    "deferred_triggers",
    "delayed_triggers",
    "turns_to_skip",
    "steps_to_skip",
    "pending_combat_phase_skips",
    "combat_phase_skip_next_turn",
    "extra_phases",
    "extra_phase_resume",
    "unbounded_loop_pile",
    "unbounded_counter_targets",
    "pending_miracle_offers",
    "pending_spell_cost_reductions",
    "pending_etb_counters",
    "resolution_stack",
    "pending_begin_game_abilities",
    "all_creature_types",
    "replacement_continuations",
    "pending_damage_replacements",
    "pending_step_end_mana_handlers",
    "pending_team_draw_step",
    "pending_draw_step_teams",
    "pending_untap_declines",
    "stack_trigger_event_batches",
    "stack_trigger_firings",
    "horde_postcombat_activation_queue",
    "boss_deck",
    "baxter_set_aside",
];

/// Kept: cleared within a resolution or priority window.
const KEPT_RESOLUTION_SCOPED: &[&str] = &[
    "deferred_entry_events",
    "unsettled_entry_batch_events",
    "cancelled_casts",
    "pending_trigger_event_batch",
    "consumed_before_priority_trigger_events",
    "last_added_phase_ids",
    "last_granted_extra_turn_ids",
    "pending_attack_trigger_events",
    "noted_numbers_this_resolution",
    "arranged_libraries_this_resolution",
    "last_created_token_ids",
    "last_revealed_ids",
    "last_zone_changed_ids",
    "exile_rider_countered_ids",
    "die_results_this_resolution",
    "votes_received_this_resolution",
    "coin_flips_this_resolution",
    "player_actions_this_way",
    "current_trigger_events",
];

/// Kept: a scalar, an option or an id allocator.
const KEPT_SCALAR_OPTION_OR_ALLOCATOR: &[&str] = &[
    "turn_decision_control_timestamp",
    "active_full_turn_control",
    "active_combat_phase_control",
    "next_delayed_trigger_token",
    "next_delayed_trigger_instance",
    "next_resolution_cast_offer_id",
    "next_damage_delivery_owner_id",
    "next_attach_operation_id",
    "next_logical_zone_change_group_id",
    "next_spell_announcement",
    "block_declaration_backup",
    "next_resolve_all_consent_epoch",
    "viewer_projection",
    "stack_resolution_session",
    "next_interaction_serial",
    "foreign_library_look_snapshot",
    "pending_simultaneous_token_clause",
    "pending_combat_lifelink",
    "pending_liminal_entry_resume",
    "entering_aura_authority",
    "replacement_may_cost_paused",
    "pending_token_battlefield_entry",
    "spells_cast_this_turn",
    "most_spells_cast_by_one_previous_active_player",
    "pending_trigger_firing",
    "pending_trigger_entry",
    "pending_trigger_order",
    "next_tracked_set_id",
    "chain_tracked_set_id",
    "active_return_result_occurrence",
    "next_return_result_occurrence_id",
    "resolving_modal_instruction",
    "extra_turn_sequence_anchor",
    "next_extra_phase_id",
    "next_extra_turn_id",
    "current_extra_turn",
    "turn_direction",
    "current_added_combat",
    "current_combat_attacker_restriction",
    "current_combat_attacker_restriction_source",
    "fixed_team_seed_remainder",
    "pending_permanent_type_slot",
    "pending_paradigm_remaining_offers",
    "payment_transaction",
    "spell_cast_reversal",
    "activation_reversal",
    "merged_card_component_route",
    "leaving_game_departure",
    "resolution_coin_flip",
    "repeat_process_requested",
    "pending_player_scope_sacrifice_choice",
    "pending_player_scope_choice",
    "pending_cleanup_discards",
    "pending_player_scope_unless_payment",
    "pending_simultaneous_unless",
    "pending_discard_batch",
    "pending_hero_event",
    "pending_horde_reveal",
    "pending_damage_post_loss",
    "pending_damage_post_counter",
    "pending_single_discard",
    "pending_exile_from_top_until",
    "pending_mass_library_order_choice",
    "pending_scoped_library_search",
    "pending_player_scope_reveal",
    "pending_library_search_delivery",
    "pending_search_found_batch",
    "pending_die_roll_instruction",
    "replacement_auto_choice_tail",
    "resolving_begin_game_abilities",
    "last_named_choice",
    "chosen_counter_kind_this_resolution",
    "named_color_this_resolution",
    "named_label_this_resolution",
    "named_card_name_this_resolution",
    "placed_sticker_this_resolution",
    "last_chosen_damage_source",
    "tracked_set_publication_generation",
    "private_library_piles",
    "last_put_at_library_position_arrived",
    "settled_discards_this_way",
    "last_effect_amount",
    "last_effect_excess_amount",
    "die_result_this_resolution",
    "last_effect_count",
    "clause_minimum_snapshot",
    "next_control_change_capture_id",
    "next_control_change_observation_id",
    "exiled_from_hand_this_resolution",
    "pending_phase_transition_progress",
    "deferred_step_trigger_resume",
    "step_entry_resume",
    "current_trigger_event",
    "current_trigger_match_count",
    "current_trigger_damage_total",
    "resolving_trigger_firing",
    "resolving_spell_final_part",
    "resolving_stack_outcome",
    "resolving_stack_object",
    "resolving_stack_metadata",
    "pending_resolution_completion",
    "announced_source_x",
    "turn_up_paid_cost_source",
    "resolution_source_relatch",
    "last_discover_value",
    "pending_cost_move_resume",
    "pending_deferred_life_cost_resume",
    "pending_triggered_mana_resume",
    "pending_trigger_construction_priority_recipient",
    "horde_wave_remaining",
    "horde_wave_nontokens_remaining",
    "horde_turn_index",
    "active_horde_index",
    "loop_decision_tally",
];

/// Every serialized `GameState` field with its serde metadata, and the member list of the
/// viewer-projection test in `types/game_state.rs`.
fn game_state_serialized_fields_and_tested_members() -> (BTreeMap<String, String>, BTreeSet<String>)
{
    let syntax = syn::parse_file(include_str!("../../src/types/game_state.rs"))
        .expect("parse src/types/game_state.rs");
    let mut serialized = BTreeMap::new();
    let mut tested = BTreeSet::new();
    for item in &syntax.items {
        match item {
            Item::Macro(item) => {
                let Some(game_state) = declared_game_state(item) else {
                    continue;
                };
                let Fields::Named(fields) = &game_state.fields else {
                    panic!("GameState fields are named");
                };
                for field in &fields.named {
                    let serde = serde_metadata(&field.attrs);
                    let skipped = serde.split(';').any(|attribute| {
                        attribute
                            .split(',')
                            .any(|part| part == "skip" || part == "skip_serializing")
                    });
                    if !skipped {
                        let name = field.ident.as_ref().expect("named field").to_string();
                        serialized.insert(name, serde);
                    }
                }
            }
            Item::Mod(module) if module.ident == "client_unread_journal_tests" => {
                let (_, items) = module.content.as_ref().expect("inline test module");
                for item in items {
                    let Item::Const(constant) = item else {
                        continue;
                    };
                    if constant.ident != "MEMBERS" {
                        continue;
                    }
                    let syn::Expr::Reference(reference) = &*constant.expr else {
                        panic!("MEMBERS is a slice literal");
                    };
                    let syn::Expr::Array(array) = &*reference.expr else {
                        panic!("MEMBERS is an array literal");
                    };
                    for element in &array.elems {
                        let syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(name),
                            ..
                        }) = element
                        else {
                            panic!("MEMBERS holds string literals");
                        };
                        tested.insert(name.value());
                    }
                }
            }
            _ => {}
        }
    }
    (serialized, tested)
}

#[test]
fn every_serialized_game_state_field_is_trimmed_from_projections_or_kept_for_a_reason() {
    let (serialized, tested) = game_state_serialized_fields_and_tested_members();
    let trimmed: BTreeSet<String> = serialized
        .iter()
        .filter(|(_, serde)| serde.contains("skip_serializing_if=\"omit_client_unread"))
        .map(|(name, _)| name.clone())
        .collect();
    assert!(trimmed.contains("zone_changes_this_turn") && serialized.contains_key("objects"));

    let mut kept = BTreeSet::new();
    let mut overlapping = Vec::new();
    for reason in [
        KEPT_CLIENT_READ,
        KEPT_CLEARED_BY_PROJECTION,
        KEPT_BOUNDED_BY_PLAYERS_OR_TYPES,
        KEPT_LIVE_STATE,
        KEPT_RESOLUTION_SCOPED,
        KEPT_SCALAR_OPTION_OR_ALLOCATOR,
    ] {
        for name in reason {
            if !kept.insert(name.to_string()) || trimmed.contains(*name) {
                overlapping.push(*name);
            }
        }
    }
    assert!(overlapping.is_empty(), "classified twice: {overlapping:?}");

    let classified: BTreeSet<String> = trimmed.union(&kept).cloned().collect();
    let fields: BTreeSet<String> = serialized.keys().cloned().collect();
    let unclassified: Vec<_> = fields.difference(&classified).collect();
    let stale: Vec<_> = classified.difference(&fields).collect();
    assert!(
        unclassified.is_empty() && stale.is_empty(),
        "unclassified serialized fields: {unclassified:?}\nstale names: {stale:?}"
    );
    assert_eq!(
        tested, trimmed,
        "the viewer-projection test's MEMBERS must be the trimmed set"
    );
}

fn back_face(name: &str) -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: name.to_string(),
        power: None,
        toughness: None,
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType::default(),
        mana_cost: ManaCost::default(),
        keywords: Vec::new(),
        abilities: Vec::new(),
        trigger_definitions: Definitions::default(),
        replacement_definitions: Definitions::default(),
        static_definitions: Definitions::default(),
        color: Vec::new(),
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: Vec::new(),
        casting_options: Vec::new(),
        layout_kind: None,
        parse_warnings: vec![],
    }
}

fn field_fragment<'a>(serialized: &'a str, field: &str, next_field: &str) -> &'a str {
    let start_marker = format!("\"{field}\":");
    let next_marker = format!(",\"{next_field}\":");
    let start = serialized
        .find(&start_marker)
        .unwrap_or_else(|| panic!("serialized state lacks {field}"));
    let remainder = &serialized[start..];
    let end = remainder
        .find(&next_marker)
        .unwrap_or_else(|| panic!("serialized state lacks field after {field}: {next_field}"));
    &remainder[..end]
}

fn build_populated_state(reverse: bool) -> GameState {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let player_order = if reverse {
        [PlayerId(1), PlayerId(0)]
    } else {
        [PlayerId(0), PlayerId(1)]
    };
    let mut token_creator_order = (0_u8..32).map(PlayerId).collect::<Vec<_>>();
    if reverse {
        token_creator_order.reverse();
    }
    state.players_who_created_token_this_turn = token_creator_order.into_iter().collect();
    state.enduring_story = Box::new(player_order.iter().copied().collect());
    state.ring_level = player_order
        .into_iter()
        .map(|player| (player, player.0 + 1))
        .collect();

    state.ring_tempt_count = player_order
        .into_iter()
        .map(|player| (player, u32::from(player.0) + 5))
        .collect();

    let inner_order = if reverse {
        [PlayerId(1), PlayerId(0)]
    } else {
        [PlayerId(0), PlayerId(1)]
    };
    let outer_order = if reverse {
        [PlayerId(1), PlayerId(0)]
    } else {
        [PlayerId(0), PlayerId(1)]
    };
    state.attacked_defenders_this_turn = outer_order
        .into_iter()
        .map(|player| (player, inner_order.into_iter().collect()))
        .collect();
    state.attacked_players_directly_this_turn = outer_order
        .into_iter()
        .map(|player| (player, inner_order.into_iter().collect()))
        .collect();
    state.attacked_defenders_last_turn = Box::new(
        outer_order
            .into_iter()
            .map(|player| (player, inner_order.into_iter().collect()))
            .collect(),
    );
    state.steps_to_skip = vec![
        [
            (engine::types::Phase::PostCombatMain, 2),
            (engine::types::Phase::PreCombatMain, 1),
        ]
        .into_iter()
        .collect(),
        [(engine::types::Phase::End, 3)].into_iter().collect(),
    ];
    state.player_actions_this_turn = vec![
        (PlayerId(1), PlayerActionKind::Scry),
        (PlayerId(0), PlayerActionKind::SearchedLibrary),
    ];

    let mut first = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "First Deterministic Object".to_string(),
        Zone::Battlefield,
    );
    first.goaded_by = inner_order.into_iter().collect();
    let mut specialize_faces = HashMap::new();
    if reverse {
        specialize_faces.insert(ManaColor::Blue, back_face("Blue Face"));
        specialize_faces.insert(ManaColor::White, back_face("White Face"));
    } else {
        specialize_faces.insert(ManaColor::White, back_face("White Face"));
        specialize_faces.insert(ManaColor::Blue, back_face("Blue Face"));
    }
    first.specialize_faces = Some(specialize_faces);
    let second = GameObject::new(
        ObjectId(2),
        CardId(2),
        PlayerId(1),
        "Second Deterministic Object".to_string(),
        Zone::Battlefield,
    );
    // Dedicated combat objects preserve the original objects and their snapshot data.
    let mut objects = vec![first, second];
    for id in [ObjectId(3), ObjectId(4)] {
        let mut attacker = GameObject::new(
            id,
            CardId(id.0),
            PlayerId(0),
            format!("Persistence Attacker {}", id.0),
            Zone::Battlefield,
        );
        attacker.card_types.core_types.push(CoreType::Creature);
        attacker.base_card_types = attacker.card_types.clone();
        attacker.set_power(Some(2));
        attacker.set_toughness(Some(3));
        attacker.set_copiable_base_power(Some(2));
        attacker.set_copiable_base_toughness(Some(3));
        attacker.base_characteristics_initialized = true;
        objects.push(attacker);
    }
    for (id, incarnation) in [(ObjectId(5), 7), (ObjectId(6), 9)] {
        let mut walker = GameObject::new(
            id,
            CardId(id.0),
            PlayerId(1),
            format!("Persistence Walker {}", id.0),
            Zone::Battlefield,
        );
        walker.card_types.core_types.push(CoreType::Planeswalker);
        walker.base_card_types = walker.card_types.clone();
        walker.set_loyalty(Some(5));
        walker.base_loyalty = Some(5);
        walker
            .counters_mut(Reader::Outside)
            .insert(CounterType::Loyalty, 5);
        walker.base_characteristics_initialized = true;
        walker.incarnation = incarnation;
        objects.push(walker);
    }
    if reverse {
        objects.reverse();
    }
    for object in objects {
        state.objects.insert(object.id, object);
    }

    let mut combat = CombatState {
        attackers: vec![
            AttackerInfo::new(
                ObjectId(3),
                AttackTarget::Planeswalker(ObjectId(5)),
                PlayerId(1),
            ),
            AttackerInfo::new(
                ObjectId(4),
                AttackTarget::Planeswalker(ObjectId(6)),
                PlayerId(1),
            ),
        ],
        ..Default::default()
    };
    let mut pins =
        [(ObjectId(3), ObjectId(5)), (ObjectId(4), ObjectId(6))].map(|(attacker, destination)| {
            let pin = ObjectIncarnationRef::from_object(&state.objects[&destination]);
            assert_eq!(
                engine::game::combat::bind_attack_target(
                    &state,
                    AttackTarget::Planeswalker(destination)
                ),
                Some(pin)
            );
            (attacker, pin)
        });
    if reverse {
        pins.reverse();
    }
    // CR 506.4: each pin's stored kinds, as its declaration records them.
    combat.attacked_permanent_kinds = pins
        .iter()
        .map(|(attacker, _)| (*attacker, AttackedPermanentKinds::Planeswalker))
        .collect();
    combat.attacked_permanents = pins.into_iter().collect();
    let assignments = [
        (
            ObjectId(1),
            vec![DamageAssignment {
                target: DamageTarget::Player(PlayerId(1)),
                amount: 1,
            }],
        ),
        (
            ObjectId(2),
            vec![DamageAssignment {
                target: DamageTarget::Player(PlayerId(0)),
                amount: 2,
            }],
        ),
    ];
    for (key, value) in if reverse {
        assignments.into_iter().rev().collect::<Vec<_>>()
    } else {
        assignments.into_iter().collect()
    } {
        combat.damage_assignments.insert(key, value);
    }
    state.combat = Some(combat);

    let constraints = [
        (
            ObjectId(1),
            CombatRequirement::CantAttack {
                sources: Vec::new(),
            },
        ),
        (
            ObjectId(2),
            CombatRequirement::CantAttack {
                sources: Vec::new(),
            },
        ),
    ];
    state.waiting_for = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![ObjectId(2), ObjectId(1)],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: Default::default(),
        reopened_reason: None,
        valid_attack_targets: Vec::new(),
        valid_attack_targets_by_attacker: None,
        attacker_constraints: if reverse {
            constraints.into_iter().rev().collect()
        } else {
            constraints.into_iter().collect()
        },
    };

    let conniver = state
        .capture_connive_subject(ObjectId(1))
        .expect("fixture object should produce a connive snapshot");
    let applied_order = if reverse { [2, 1] } else { [1, 2] };
    state.push_connive_reentry(PendingConniveReentry {
        conniver,
        count: 2,
        applied: applied_order
            .into_iter()
            .map(AppliedReplacementKey::floating)
            .collect(),
    });

    state
}

fn assert_representative_membership(state: &GameState) {
    assert_eq!(state.players_who_created_token_this_turn.len(), 32);
    for player in (0_u8..32).map(PlayerId) {
        assert!(state.players_who_created_token_this_turn.contains(&player));
    }
    assert_eq!(state.ring_level.len(), 2);
    assert_eq!(state.ring_tempt_count.len(), 2);
    assert_eq!(state.enduring_story.len(), 2);
    assert_eq!(state.attacked_defenders_this_turn.len(), 2);
    assert_eq!(state.attacked_players_directly_this_turn.len(), 2);
    assert_eq!(state.steps_to_skip.len(), 2);
    assert_eq!(state.objects.len(), 6);
    assert_eq!(
        state.objects.keys().copied().collect::<BTreeSet<_>>(),
        [1, 2, 3, 4, 5, 6]
            .map(ObjectId)
            .into_iter()
            .collect::<BTreeSet<_>>()
    );
    let combat = state.combat.as_ref().expect("populated exact combat graph");
    assert_eq!(
        combat.attackers,
        vec![
            AttackerInfo::new(
                ObjectId(3),
                AttackTarget::Planeswalker(ObjectId(5)),
                PlayerId(1)
            ),
            AttackerInfo::new(
                ObjectId(4),
                AttackTarget::Planeswalker(ObjectId(6)),
                PlayerId(1)
            ),
        ]
    );
    assert_eq!(combat.attacked_permanents.len(), 2);
    assert_eq!(
        combat
            .attacked_permanents
            .keys()
            .copied()
            .collect::<BTreeSet<_>>(),
        [ObjectId(3), ObjectId(4)]
            .into_iter()
            .collect::<BTreeSet<_>>()
    );
    for (index, (attacker, destination, incarnation)) in
        [(ObjectId(3), ObjectId(5), 7), (ObjectId(4), ObjectId(6), 9)]
            .into_iter()
            .enumerate()
    {
        let source = &state.objects[&attacker];
        assert_eq!(source.zone, Zone::Battlefield);
        assert!(!source.is_phased_out());
        assert_eq!(
            (source.owner, source.controller),
            (PlayerId(0), PlayerId(0))
        );
        assert_eq!(source.card_types.core_types, vec![CoreType::Creature]);
        assert_eq!(source.base_card_types, source.card_types);
        assert_eq!(
            (
                source.power(Reader::Outside),
                source.toughness(Reader::Outside)
            ),
            (Some(2), Some(3))
        );
        assert_eq!(
            (
                source.copiable_base_power(Reader::Outside),
                source.copiable_base_toughness(Reader::Outside)
            ),
            (Some(2), Some(3))
        );
        let object = &state.objects[&destination];
        assert_eq!(object.zone, Zone::Battlefield);
        assert!(!object.is_phased_out());
        assert_eq!(
            (object.owner, object.controller),
            (PlayerId(1), PlayerId(1))
        );
        assert_eq!(object.card_types.core_types, vec![CoreType::Planeswalker]);
        assert_eq!(object.base_card_types, object.card_types);
        assert_eq!(object.incarnation, incarnation);
        assert_eq!(
            (object.base_loyalty, object.loyalty(Reader::Outside)),
            (Some(5), Some(5))
        );
        assert_eq!(object.counters(Reader::Outside)[&CounterType::Loyalty], 5);
        let expected = ObjectIncarnationRef {
            object_id: destination,
            incarnation,
        };
        assert_eq!(combat.attacked_permanents[&attacker], expected);
        assert_eq!(
            combat.attacked_permanent_kinds[&attacker],
            AttackedPermanentKinds::Planeswalker
        );
        assert_eq!(ObjectIncarnationRef::from_object(object), expected);
        assert_eq!(
            engine::game::combat::bind_attack_target(
                state,
                AttackTarget::Planeswalker(destination)
            ),
            Some(expected)
        );
        assert_eq!(
            combat.attackers[index].resolve_damage_target(state, false),
            Some(DamageTarget::Object(destination))
        );
    }
    assert_eq!(
        state
            .objects
            .get(&ObjectId(1))
            .and_then(|object| object.specialize_faces.as_ref())
            .map(HashMap::len),
        Some(2)
    );
    assert_eq!(
        state
            .combat
            .as_ref()
            .map(|combat| combat.damage_assignments.len()),
        Some(2)
    );
    assert_eq!(
        state
            .active_connive_reentry()
            .map(|pending| pending.applied.len()),
        Some(2)
    );
}

fn build_all_direct_numeric_maps_state() -> GameState {
    let mut state = build_populated_state(false);
    let first = state.objects[&ObjectId(1)].clone();
    let second = state.objects[&ObjectId(2)].clone();

    state.stack_paid_facts = HashMap::from([
        (
            ObjectId(1),
            StackPaidSnapshot {
                actual_mana_spent: 1,
                ..Default::default()
            },
        ),
        (
            ObjectId(2),
            StackPaidSnapshot {
                actual_mana_spent: 2,
                ..Default::default()
            },
        ),
    ]);
    state.liminal_entries = HashMap::from([
        (
            ObjectId(1),
            LiminalEntry {
                required_attack: None,
                blocking_attacker: None,
                copy_settlement: None,
                object: LiminalEntrant::Token(TokenProjection::materialize(first.clone())),
                name: "First liminal".to_string(),
                source_id: ObjectId(11),
                controller: PlayerId(0),
                enters_attacking: false,
                attack_destination: engine::types::ability::EntryAttackDestination::AnyDefender,
                attach_to: None,
                sacrifice_at: None,
                remaining_count: 1,
                created_ids: vec![ObjectId(101)],
                copy_resume: None,
                spec_resume: None,
                enter_tapped: EtbTapState::Unspecified,
                enter_with_counters: Vec::new(),
                kind: Default::default(),
                replacement_applied: Default::default(),
            },
        ),
        (
            ObjectId(2),
            LiminalEntry {
                required_attack: None,
                blocking_attacker: None,
                copy_settlement: None,
                object: LiminalEntrant::Token(TokenProjection::materialize(second.clone())),
                name: "Second liminal".to_string(),
                source_id: ObjectId(22),
                controller: PlayerId(1),
                enters_attacking: false,
                attack_destination: engine::types::ability::EntryAttackDestination::AnyDefender,
                attach_to: None,
                sacrifice_at: None,
                remaining_count: 2,
                created_ids: vec![ObjectId(202)],
                copy_resume: None,
                spec_resume: None,
                enter_tapped: EtbTapState::Tapped,
                enter_with_counters: Vec::new(),
                kind: Default::default(),
                replacement_applied: Default::default(),
            },
        ),
    ]);
    state.attribution = im::HashMap::from_iter([
        (ObjectId(1), ObjectAttribution::default()),
        (ObjectId(2), ObjectAttribution::default()),
    ]);
    state.tracked_object_sets = im::HashMap::from_iter([
        (TrackedSetId(1), vec![ObjectId(11)]),
        (TrackedSetId(2), vec![ObjectId(22), ObjectId(23)]),
    ]);
    state.tracked_set_member_causes = im::HashMap::from_iter([
        (
            TrackedSetId(1),
            im::HashMap::from_iter([
                (ObjectId(11), ThisWayCause::Exiled),
                (ObjectId(12), ThisWayCause::Sacrificed),
            ]),
        ),
        (
            TrackedSetId(2),
            im::HashMap::from_iter([
                (ObjectId(21), ThisWayCause::Destroyed),
                (ObjectId(22), ThisWayCause::Milled),
            ]),
        ),
    ]);
    state.tracked_set_member_origins = im::HashMap::from_iter([
        (
            TrackedSetId(1),
            im::HashMap::from_iter([
                (
                    ObjectId(11),
                    TrackedMemberOrigin {
                        departed_from: Some(Zone::Battlefield),
                        departure_incarnation: 7,
                    },
                ),
                (
                    ObjectId(12),
                    TrackedMemberOrigin {
                        departed_from: Some(Zone::Graveyard),
                        departure_incarnation: 9,
                    },
                ),
            ]),
        ),
        (
            TrackedSetId(2),
            im::HashMap::from_iter([
                (
                    ObjectId(21),
                    TrackedMemberOrigin {
                        departed_from: Some(Zone::Hand),
                        departure_incarnation: 3,
                    },
                ),
                (
                    ObjectId(22),
                    TrackedMemberOrigin {
                        departed_from: Some(Zone::Exile),
                        departure_incarnation: 5,
                    },
                ),
            ]),
        ),
    ]);
    state.tracked_set_participants = HashMap::from([
        (
            TrackedSetId(1),
            vec![
                (PlayerId(0), ThisWayCause::OwnerLibraryShuffleSubject),
                (PlayerId(1), ThisWayCause::OwnerLibraryShuffleSubject),
            ],
        ),
        (
            TrackedSetId(2),
            vec![(PlayerId(1), ThisWayCause::OwnerLibraryShuffleSubject)],
        ),
    ]);
    state.commander_cast_count = HashMap::from([(ObjectId(1), 1), (ObjectId(2), 2)]);
    state.commander_cast_owners =
        HashMap::from([(ObjectId(1), PlayerId(0)), (ObjectId(2), PlayerId(1))]);
    state.auto_pass = HashMap::from([
        (
            PlayerId(0),
            AutoPassMode::UntilStackEmpty {
                initial_stack_len: 1,
                policy: StackResolutionPolicy::Committed,
            },
        ),
        (
            PlayerId(1),
            AutoPassMode::UntilStackEmpty {
                initial_stack_len: 2,
                policy: StackResolutionPolicy::Committed,
            },
        ),
    ]);
    state.phase_stops = HashMap::from([
        (
            PlayerId(0),
            vec![PhaseStop {
                phase: Phase::Upkeep,
                scope: PhaseStopScope::OwnTurn,
            }],
        ),
        (
            PlayerId(1),
            vec![PhaseStop {
                phase: Phase::End,
                scope: PhaseStopScope::OpponentsTurns,
            }],
        ),
    ]);
    state.priority_passing_modes = HashMap::from([
        (PlayerId(0), PriorityPassingMode::Standard),
        (PlayerId(1), PriorityPassingMode::SkipLowUseWindows),
    ]);
    state.lands_tapped_for_mana = HashMap::from([
        (PlayerId(0), vec![ObjectId(11)]),
        (PlayerId(1), vec![ObjectId(21), ObjectId(22)]),
    ]);
    state.prepaid_mulligan_bottoms = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    state.loyalty_abilities_activated_this_turn =
        HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    state.extra_loyalty_activations_this_turn = HashMap::from([(PlayerId(0), 2), (PlayerId(1), 3)]);
    state.object_tap_count_this_turn = HashMap::from([
        (ObjectIncarnationRef::of(ObjectId(1), 1), 1),
        (ObjectIncarnationRef::of(ObjectId(2), 3), 2),
    ]);
    state.object_counter_placement_count_this_turn =
        HashMap::from([(ObjectId(1), 3), (ObjectId(2), 4)]);
    state.cards_exiled_with_source_this_turn = HashMap::from([
        (ObjectId(1), vec![ObjectId(11)]),
        (ObjectId(2), vec![ObjectId(21), ObjectId(22)]),
    ]);
    state.first_card_drawn_this_turn =
        HashMap::from([(PlayerId(0), ObjectId(11)), (PlayerId(1), ObjectId(22))]);
    state.cards_drawn_this_turn = HashMap::from([
        (PlayerId(0), vec![ObjectId(11)]),
        (PlayerId(1), vec![ObjectId(21), ObjectId(22)]),
    ]);
    state.spells_cast_this_game = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    let first_spell = SpellCastRecord {
        name: "First spell".to_string(),
        mana_value: 1,
        ..Default::default()
    };
    let second_spell = SpellCastRecord {
        name: "Second spell".to_string(),
        mana_value: 2,
        ..Default::default()
    };
    state.spells_cast_this_game_by_player = HashMap::from([
        (PlayerId(0), im::Vector::from(vec![first_spell.clone()])),
        (
            PlayerId(1),
            im::Vector::from(vec![first_spell.clone(), second_spell.clone()]),
        ),
    ]);
    state.spells_cast_this_turn_by_player = HashMap::from([
        (PlayerId(0), im::Vector::from(vec![first_spell])),
        (PlayerId(1), im::Vector::from(vec![second_spell])),
    ]);
    let first_cycle = CyclingRecord {
        name: "First cycled card".to_owned(),
        turn: 1,
    };
    let second_cycle = CyclingRecord {
        name: "Second cycled card".to_owned(),
        turn: 2,
    };
    state.cycles_completed_this_game_by_player = HashMap::from([
        (PlayerId(0), im::Vector::unit(first_cycle.clone())),
        (
            PlayerId(1),
            im::Vector::from(vec![first_cycle, second_cycle]),
        ),
    ]);
    state.lands_played_this_turn_by_player = HashMap::from([
        (
            PlayerId(0),
            im::Vector::from(vec![LandPlayRecord {
                from_zone: Zone::Hand,
            }]),
        ),
        (
            PlayerId(1),
            im::Vector::from(vec![LandPlayRecord {
                from_zone: Zone::Exile,
            }]),
        ),
    ]);
    state.attacking_creatures_this_turn = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    state.attacked_defenders_this_turn = HashMap::from([
        (
            PlayerId(0),
            [PlayerId(1), PlayerId(0)].into_iter().collect(),
        ),
        (
            PlayerId(1),
            [PlayerId(0), PlayerId(1)].into_iter().collect(),
        ),
    ]);
    state.attacked_players_directly_this_turn = HashMap::from([
        (
            PlayerId(0),
            [PlayerId(1), PlayerId(0)].into_iter().collect(),
        ),
        (
            PlayerId(1),
            [PlayerId(0), PlayerId(1)].into_iter().collect(),
        ),
    ]);
    state.attacked_defenders_last_turn = Box::new(HashMap::from([
        (
            PlayerId(0),
            [PlayerId(1), PlayerId(0)].into_iter().collect(),
        ),
        (
            PlayerId(1),
            [PlayerId(0), PlayerId(1)].into_iter().collect(),
        ),
    ]));
    state.creature_attacked_defenders_this_turn = HashMap::from([
        (
            ObjectId(1),
            [PlayerId(1), PlayerId(0)].into_iter().collect(),
        ),
        (
            ObjectId(2),
            [PlayerId(0), PlayerId(1)].into_iter().collect(),
        ),
    ]);
    state.cards_discarded_this_turn_by_player = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    state.mana_spent_on_spells_this_turn = HashMap::from([(PlayerId(0), 3), (PlayerId(1), 4)]);
    state.last_effect_counts_by_player = HashMap::from([(PlayerId(0), -1), (PlayerId(1), 2)]);
    state.stack_trigger_event_batches = HashMap::from([
        (
            ObjectId(1),
            vec![GameEvent::PriorityPassed {
                player_id: PlayerId(0),
            }],
        ),
        (
            ObjectId(2),
            vec![
                GameEvent::PriorityPassed {
                    player_id: PlayerId(1),
                },
                GameEvent::PriorityPassed {
                    player_id: PlayerId(0),
                },
            ],
        ),
    ]);
    let first_lki = first.snapshot_public_characteristics();
    let second_lki = second.snapshot_public_characteristics();
    state.lki_cache = im::HashMap::from_iter([
        (ObjectId(1), first_lki.clone()),
        (ObjectId(2), second_lki.clone()),
    ]);
    state.abilities_activated_this_turn_by_player = Box::new(HashMap::from([
        (
            PlayerId(0),
            im::Vector::from(vec![AbilityActivationRecord {
                activator: PlayerId(0),
                source: ObjectId(1),
                source_lki: first_lki.clone(),
                source_zone: engine::types::zones::Zone::Battlefield,
                ability_tag: None,
                is_loyalty_ability: false,
                activation_cost: BoundActivationCost::Cost(Box::new(AbilityCost::Tap)),
                targets: vec![ActivationTargetFact::Object {
                    id: ObjectId(2),
                    lki: Box::new(second_lki.clone()),
                    zone: engine::types::zones::Zone::Battlefield,
                }],
            }]),
        ),
        (
            PlayerId(1),
            im::Vector::from(vec![AbilityActivationRecord {
                activator: PlayerId(1),
                source: ObjectId(2),
                source_lki: second_lki.clone(),
                source_zone: engine::types::zones::Zone::Battlefield,
                ability_tag: None,
                is_loyalty_ability: true,
                activation_cost: BoundActivationCost::Cost(Box::new(AbilityCost::Loyalty {
                    amount: 1,
                })),
                targets: vec![ActivationTargetFact::Player(PlayerId(0))],
            }]),
        ),
    ]));
    state.lki_copiable_values = im::HashMap::from_iter([
        (ObjectId(1), intrinsic_copiable_values(&first)),
        (ObjectId(2), intrinsic_copiable_values(&second)),
    ]);
    state.lki_by_incarnation = im::HashMap::from_iter([
        (
            ObjectId(1),
            im::HashMap::from_iter([(1, first_lki.clone()), (2, second_lki.clone())]),
        ),
        (
            ObjectId(2),
            im::HashMap::from_iter([(1, second_lki.clone()), (2, first_lki.clone())]),
        ),
    ]);
    state.lki_copiable_values_by_incarnation = im::HashMap::from_iter([
        (
            ObjectId(1),
            im::HashMap::from_iter([
                (1, intrinsic_copiable_values(&first)),
                (2, intrinsic_copiable_values(&second)),
            ]),
        ),
        (
            ObjectId(2),
            im::HashMap::from_iter([
                (1, intrinsic_copiable_values(&second)),
                (2, intrinsic_copiable_values(&first)),
            ]),
        ),
    ]);
    let departed_spell =
        |entry_id: ObjectId, controller: PlayerId, object: &GameObject| DepartedStackSpell {
            entry: StackEntry {
                id: entry_id,
                source_id: entry_id,
                controller,
                kind: StackEntryKind::ActivatedAbility {
                    source_id: entry_id,
                    ability: Box::new(ResolvedAbility::new(
                        Effect::NoOp,
                        Vec::new(),
                        entry_id,
                        controller,
                    )),
                },
            },
            object: Box::new(object.clone()),
        };
    state.departed_stack_spells = im::HashMap::from_iter([
        (
            ObjectId(1),
            im::HashMap::from_iter([
                (1, departed_spell(ObjectId(1), PlayerId(0), &first)),
                (2, departed_spell(ObjectId(1), PlayerId(0), &second)),
            ]),
        ),
        (
            ObjectId(2),
            im::HashMap::from_iter([
                (1, departed_spell(ObjectId(2), PlayerId(1), &second)),
                (2, departed_spell(ObjectId(2), PlayerId(1), &first)),
            ]),
        ),
    ]);
    let departed_activation = |entry_id: ObjectId, controller: PlayerId| StackEntry {
        id: entry_id,
        source_id: entry_id,
        controller,
        kind: StackEntryKind::ActivatedAbility {
            source_id: entry_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                entry_id,
                controller,
            )),
        },
    };
    state.departed_activated_abilities = im::HashMap::from_iter([
        (ObjectId(1), departed_activation(ObjectId(1), PlayerId(0))),
        (ObjectId(2), departed_activation(ObjectId(2), PlayerId(1))),
    ]);
    let departed_trigger = |entry_id: ObjectId, controller: PlayerId| StackEntry {
        id: entry_id,
        source_id: entry_id,
        controller,
        kind: StackEntryKind::TriggeredAbility {
            source_id: entry_id,
            ability: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                entry_id,
                controller,
            )),
            condition: None,
            trigger_event: None,
            description: None,
            source_name: String::new(),
            subject_match_count: None,
            damage_total: None,
            die_result: None,
            provenance: None,
        },
    };
    state.departed_triggered_abilities = im::HashMap::from_iter([
        (ObjectId(1), departed_trigger(ObjectId(1), PlayerId(0))),
        (ObjectId(2), departed_trigger(ObjectId(2), PlayerId(1))),
    ]);
    state.linked_exile_lki = HashMap::from([
        (
            ObjectId(1),
            vec![LinkedExileLki {
                departed: 3,
                successor: 4,
                snapshot: vec![LinkedExileSnapshot {
                    exiled_id: ObjectId(11),
                    owner: PlayerId(0),
                    mana_value: 1,
                    incarnation: 2,
                    supplier: None,
                }],
            }],
        ),
        (
            ObjectId(2),
            vec![
                LinkedExileLki {
                    departed: 5,
                    successor: 6,
                    snapshot: vec![LinkedExileSnapshot {
                        exiled_id: ObjectId(22),
                        owner: PlayerId(1),
                        mana_value: 2,
                        incarnation: 5,
                        supplier: None,
                    }],
                },
                LinkedExileLki {
                    departed: 7,
                    successor: 8,
                    snapshot: vec![LinkedExileSnapshot {
                        exiled_id: ObjectId(23),
                        owner: PlayerId(0),
                        mana_value: 3,
                        incarnation: 9,
                        supplier: None,
                    }],
                },
            ],
        ),
    ]);
    state.ring_level = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    state.ring_tempt_count = HashMap::from([(PlayerId(0), 5), (PlayerId(1), 6)]);
    state.ring_bearer = HashMap::from([
        (PlayerId(0), Some(ObjectId(1))),
        (PlayerId(1), Some(ObjectId(2))),
    ]);
    state.dungeon_progress = HashMap::from([
        (
            PlayerId(0),
            DungeonProgress {
                current_room: 1,
                ..Default::default()
            },
        ),
        (
            PlayerId(1),
            DungeonProgress {
                current_room: 2,
                ..Default::default()
            },
        ),
    ]);
    state.planar_die_actions_this_turn = HashMap::from([(PlayerId(0), 1), (PlayerId(1), 2)]);
    // CR 805.10b: two populated staged shares, one carrying a band — an
    // empty staged map is not serialized at all, so only populated shares
    // prove the field round-trips.
    state.staged_attack_declarations = Box::new(HashMap::from([
        (
            PlayerId(0),
            StagedAttackDeclaration {
                attacks: vec![(ObjectId(1), AttackTarget::Player(PlayerId(2)))],
                bands: vec![vec![ObjectId(1), ObjectId(2)]],
            },
        ),
        (
            PlayerId(1),
            StagedAttackDeclaration {
                attacks: vec![(ObjectId(2), AttackTarget::Player(PlayerId(3)))],
                bands: vec![],
            },
        ),
    ]));

    state
}

#[test]
fn every_direct_numeric_key_game_state_map_round_trips_populated() {
    let state = build_all_direct_numeric_maps_state();
    assert_representative_membership(&state);
    let serialized = serde_json::to_string(&state).expect("populated state should serialize");
    let before: serde_json::Value = serde_json::from_str(&serialized).unwrap();
    let restored: GameState =
        serde_json::from_str(&serialized).expect("every direct numeric map should restore");
    assert_representative_membership(&restored);
    let reserialized = serde_json::to_string(&restored).expect("restored state should serialize");
    let after: serde_json::Value = serde_json::from_str(&reserialized).unwrap();

    let direct_fields = [
        "objects",
        "stack_paid_facts",
        "liminal_entries",
        "attribution",
        "tracked_object_sets",
        "tracked_set_member_causes",
        "tracked_set_member_origins",
        "tracked_set_participants",
        "commander_cast_count",
        "commander_cast_owners",
        "auto_pass",
        "phase_stops",
        "priority_passing_modes",
        "lands_tapped_for_mana",
        "prepaid_mulligan_bottoms",
        "loyalty_abilities_activated_this_turn",
        "extra_loyalty_activations_this_turn",
        "object_tap_count_this_turn",
        "object_counter_placement_count_this_turn",
        "cards_exiled_with_source_this_turn",
        "first_card_drawn_this_turn",
        "cards_drawn_this_turn",
        "spells_cast_this_game",
        "spells_cast_this_game_by_player",
        "cycles_completed_this_game_by_player",
        "spells_cast_this_turn_by_player",
        "abilities_activated_this_turn_by_player",
        "lands_played_this_turn_by_player",
        "attacking_creatures_this_turn",
        "attacked_defenders_this_turn",
        "attacked_players_directly_this_turn",
        "attacked_defenders_last_turn",
        "creature_attacked_defenders_this_turn",
        "cards_discarded_this_turn_by_player",
        "mana_spent_on_spells_this_turn",
        "last_effect_counts_by_player",
        "stack_trigger_event_batches",
        "lki_cache",
        "lki_copiable_values",
        "lki_by_incarnation",
        "lki_copiable_values_by_incarnation",
        "departed_stack_spells",
        "departed_activated_abilities",
        "departed_triggered_abilities",
        "linked_exile_lki",
        "ring_level",
        "ring_tempt_count",
        "ring_bearer",
        "dungeon_progress",
        "planar_die_actions_this_turn",
        "staged_attack_declarations",
    ];
    assert_eq!(
        direct_fields.len(),
        51,
        "private stack_trigger_firings and scoped_reveal_sets have their own unit tests"
    );
    for field in direct_fields {
        let value = &before[field];
        assert_eq!(
            value.as_object().map(serde_json::Map::len),
            Some(if field == "objects" { 6 } else { 2 }),
            "{field}: pre-serialization reach guard must contain its exact fixture population"
        );
        assert_eq!(
            after[field], *value,
            "{field}: exact key/value membership changed"
        );
    }
    for field in [
        "tracked_set_member_causes",
        "tracked_set_member_origins",
        "lki_by_incarnation",
        "lki_copiable_values_by_incarnation",
        "departed_stack_spells",
    ] {
        for (outer_key, inner) in before[field].as_object().unwrap() {
            assert_eq!(
                inner.as_object().map(serde_json::Map::len),
                Some(2),
                "{field}[{outer_key}]: nested reach guard must contain two keys"
            );
        }
    }
    assert_eq!(
        reserialized, serialized,
        "canonical bytes must survive restore"
    );
    assert_eq!(
        before["player_actions_this_turn"],
        serde_json::json!([[1, "Scry"], [0, "SearchedLibrary"]])
    );
}

#[test]
fn every_numeric_key_combat_map_round_trips_populated() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    // Structural transport coverage; checked attack admission is exercised by
    // the coherent canonical graph in build_populated_state instead.
    let combat = CombatState {
        attacked_permanents: HashMap::from([
            (
                ObjectId(3),
                ObjectIncarnationRef {
                    object_id: ObjectId(5),
                    incarnation: 7,
                },
            ),
            (
                ObjectId(4),
                ObjectIncarnationRef {
                    object_id: ObjectId(6),
                    incarnation: 9,
                },
            ),
        ]),
        attacked_permanent_kinds: HashMap::from([
            (ObjectId(3), AttackedPermanentKinds::Planeswalker),
            (ObjectId(4), AttackedPermanentKinds::PlaneswalkerBattle),
        ]),
        blocker_assignments: HashMap::from([
            (ObjectId(1), vec![ObjectId(11)]),
            (ObjectId(2), vec![ObjectId(21), ObjectId(22)]),
        ]),
        blocker_to_attacker: HashMap::from([
            (ObjectId(11), vec![ObjectId(1)]),
            (ObjectId(22), vec![ObjectId(2), ObjectId(3)]),
        ]),
        attacked_defenders_this_combat: HashMap::from([
            (
                PlayerId(0),
                [PlayerId(0), PlayerId(1)].into_iter().collect(),
            ),
            (
                PlayerId(1),
                [PlayerId(1), PlayerId(0)].into_iter().collect(),
            ),
        ]),
        creature_attacked_defenders_this_combat: HashMap::from([
            (
                ObjectId(1),
                [PlayerId(0), PlayerId(1)].into_iter().collect(),
            ),
            (
                ObjectId(2),
                [PlayerId(1), PlayerId(0)].into_iter().collect(),
            ),
        ]),
        damage_assignments: HashMap::from([
            (
                ObjectId(1),
                vec![DamageAssignment {
                    target: DamageTarget::Player(PlayerId(1)),
                    amount: 1,
                }],
            ),
            (
                ObjectId(2),
                vec![DamageAssignment {
                    target: DamageTarget::Player(PlayerId(0)),
                    amount: 2,
                }],
            ),
        ]),
        ..Default::default()
    };
    state.combat = Some(combat);

    let serialized = serde_json::to_string(&state).unwrap();
    let before: serde_json::Value = serde_json::from_str(&serialized).unwrap();
    let restored: GameState = serde_json::from_str(&serialized).unwrap();
    let reserialized = serde_json::to_string(&restored).unwrap();
    let after: serde_json::Value = serde_json::from_str(&reserialized).unwrap();
    for snapshot in [&state, &restored] {
        assert_eq!(
            snapshot.combat.as_ref().unwrap().attacked_permanents,
            HashMap::from([
                (
                    ObjectId(3),
                    ObjectIncarnationRef {
                        object_id: ObjectId(5),
                        incarnation: 7
                    }
                ),
                (
                    ObjectId(4),
                    ObjectIncarnationRef {
                        object_id: ObjectId(6),
                        incarnation: 9
                    }
                ),
            ])
        );
    }
    for snapshot in [&state, &restored] {
        assert_eq!(
            snapshot.combat.as_ref().unwrap().attacked_permanent_kinds,
            HashMap::from([
                (ObjectId(3), AttackedPermanentKinds::Planeswalker),
                (ObjectId(4), AttackedPermanentKinds::PlaneswalkerBattle),
            ])
        );
    }
    for field in [
        "attacked_permanents",
        "attacked_permanent_kinds",
        "blocker_assignments",
        "blocker_to_attacker",
        "attacked_defenders_this_combat",
        "creature_attacked_defenders_this_combat",
        "damage_assignments",
    ] {
        assert_eq!(
            before["combat"][field]
                .as_object()
                .map(serde_json::Map::len),
            Some(2),
            "CombatState.{field}: pre-serialization reach guard"
        );
        assert_eq!(
            after["combat"][field], before["combat"][field],
            "CombatState.{field}: exact membership changed"
        );
    }
    assert_eq!(reserialized, serialized);
}

fn waiting_value(waiting_for: &WaitingFor) -> serde_json::Value {
    serde_json::to_value(waiting_for).expect("waiting payload should serialize")
}

fn assert_waiting_round_trip_across_persistence_forms(state: GameState) {
    let expected = waiting_value(&state.waiting_for);
    let serialized = serde_json::to_string(&state).expect("state should serialize");
    let bare: GameState = serde_json::from_str(&serialized).expect("bare state should restore");
    assert_eq!(waiting_value(&bare.waiting_for), expected);

    for persisted in [
        PersistedGameState::Raw(Box::new(state.clone())),
        PersistedGameState::capture(state.clone()),
    ] {
        let serialized = serde_json::to_string(&persisted).expect("persistence should serialize");
        let restored: PersistedGameState =
            serde_json::from_str(&serialized).expect("persistence should restore");
        assert_eq!(
            waiting_value(
                &restored
                    .into_game_state()
                    .expect("persisted test snapshot satisfies the checked restore contract")
                    .waiting_for
            ),
            expected
        );
    }
}

#[test]
fn declare_attackers_numeric_maps_round_trip_through_value_bare_raw_and_trusted() {
    let waiting = WaitingFor::DeclareAttackers {
        player: PlayerId(0),
        valid_attacker_ids: vec![ObjectId(3), ObjectId(2), ObjectId(1)],
        declarer_valid_attacker_ids: vec![],
        valid_attacker_ids_by_owner: HashMap::from([(PlayerId(0), vec![ObjectId(1)])]),
        reopened_reason: None,
        valid_attack_targets: vec![
            AttackTarget::Player(PlayerId(1)),
            AttackTarget::Planeswalker(ObjectId(9)),
        ],
        valid_attack_targets_by_attacker: Some(HashMap::from([
            (ObjectId(1), vec![AttackTarget::Player(PlayerId(1))]),
            (
                ObjectId(2),
                vec![
                    AttackTarget::Player(PlayerId(1)),
                    AttackTarget::Planeswalker(ObjectId(9)),
                ],
            ),
        ])),
        attacker_constraints: HashMap::from([
            (
                ObjectId(1),
                CombatRequirement::CantAttack {
                    sources: vec![ObjectId(11)],
                },
            ),
            (
                ObjectId(2),
                CombatRequirement::MustAttack {
                    defenders: vec![AttackTarget::Player(PlayerId(1))],
                    sources: vec![ObjectId(22)],
                },
            ),
        ]),
    };
    let value = waiting_value(&waiting);
    assert_eq!(
        value["data"]["valid_attack_targets_by_attacker"]
            .as_object()
            .map(serde_json::Map::len),
        Some(2)
    );
    assert_eq!(
        value["data"]["attacker_constraints"]
            .as_object()
            .map(serde_json::Map::len),
        Some(2)
    );
    assert_eq!(
        value["data"]["valid_attacker_ids"],
        serde_json::json!([3, 2, 1])
    );
    assert_eq!(
        value["data"]["valid_attacker_ids_by_owner"],
        serde_json::json!({ "0": [1] })
    );
    let restored: WaitingFor = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(waiting_value(&restored), value);

    for optional in [Some(HashMap::new()), None] {
        let boundary = WaitingFor::DeclareAttackers {
            player: PlayerId(0),
            valid_attacker_ids: vec![ObjectId(2), ObjectId(1)],
            declarer_valid_attacker_ids: vec![],
            valid_attacker_ids_by_owner: Default::default(),
            reopened_reason: None,
            valid_attack_targets: Vec::new(),
            valid_attack_targets_by_attacker: optional,
            attacker_constraints: HashMap::new(),
        };
        let boundary_value = waiting_value(&boundary);
        assert_eq!(
            waiting_value(&serde_json::from_value::<WaitingFor>(boundary_value.clone()).unwrap()),
            boundary_value
        );
    }

    let mut malformed = value.clone();
    malformed["data"]["attacker_constraints"] = serde_json::json!({"01": {"kind": "CantAttack"}});
    assert!(serde_json::from_value::<WaitingFor>(malformed).is_err());

    let valid_attack_targets = value["data"]["valid_attack_targets"].clone();

    let mut malformed_optional = value.clone();
    malformed_optional["data"]["valid_attack_targets_by_attacker"] =
        serde_json::json!({"01": valid_attack_targets.clone()});
    let error = serde_json::from_value::<WaitingFor>(malformed_optional).unwrap_err();
    assert_eq!(
        error.to_string(),
        r#"invalid value: string "01", expected a canonical unsigned decimal map key"#,
        "the optional numeric-map deserializer must reject at the noncanonical key path"
    );

    let mut canonical_optional = value.clone();
    canonical_optional["data"]["valid_attack_targets_by_attacker"] =
        serde_json::json!({"1": valid_attack_targets});
    let restored = serde_json::from_value::<WaitingFor>(canonical_optional.clone())
        .expect("the same valid payload must deserialize with a canonical numeric key");
    assert_eq!(waiting_value(&restored), canonical_optional);

    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    state.waiting_for = waiting;
    assert_waiting_round_trip_across_persistence_forms(state);
}

#[test]
fn declare_blockers_numeric_maps_round_trip_through_value_bare_raw_and_trusted() {
    let waiting = WaitingFor::DeclareBlockers {
        player: PlayerId(1),
        valid_blocker_ids: vec![ObjectId(4), ObjectId(3)],
        valid_block_targets: HashMap::from([
            (ObjectId(3), vec![ObjectId(1)]),
            (ObjectId(4), vec![ObjectId(1), ObjectId(2)]),
        ]),
        block_requirements: HashMap::from([
            (
                ObjectId(1),
                BlockRequirement {
                    count: 2,
                    sources: vec![ObjectId(11)],
                },
            ),
            (
                ObjectId(2),
                BlockRequirement {
                    count: 3,
                    sources: vec![ObjectId(22)],
                },
            ),
        ]),
        blocker_constraints: HashMap::from([
            (
                ObjectId(3),
                CombatRequirement::CantBlock {
                    sources: vec![ObjectId(33)],
                },
            ),
            (
                ObjectId(4),
                CombatRequirement::MustBlock {
                    sources: vec![ObjectId(44)],
                    attackers: vec![ObjectId(2)],
                },
            ),
        ]),
        must_be_blocked_targets: HashMap::from([
            (ObjectId(3), vec![ObjectId(1)]),
            (ObjectId(4), vec![ObjectId(1)]),
        ]),
        block_capacities: HashMap::from([(ObjectId(3), Some(1)), (ObjectId(4), None)]),
        block_draft_rooms: HashMap::from([(ObjectId(3), vec![1]), (ObjectId(4), vec![2, 1])]),
    };
    let value = waiting_value(&waiting);
    for field in [
        "valid_block_targets",
        "block_requirements",
        "blocker_constraints",
        "must_be_blocked_targets",
        "block_capacities",
        "block_draft_rooms",
    ] {
        assert_eq!(
            value["data"][field].as_object().map(serde_json::Map::len),
            Some(2),
            "DeclareBlockers.{field}: pre-serialization reach guard"
        );
    }
    assert_eq!(
        value["data"]["valid_blocker_ids"],
        serde_json::json!([4, 3])
    );
    let restored: WaitingFor = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(waiting_value(&restored), value);

    let empty = WaitingFor::DeclareBlockers {
        player: PlayerId(1),
        valid_blocker_ids: vec![ObjectId(4), ObjectId(3)],
        valid_block_targets: HashMap::new(),
        block_requirements: HashMap::new(),
        blocker_constraints: HashMap::new(),
        must_be_blocked_targets: HashMap::new(),
        block_capacities: HashMap::new(),
        block_draft_rooms: HashMap::new(),
    };
    let empty_value = waiting_value(&empty);
    assert_eq!(
        waiting_value(&serde_json::from_value::<WaitingFor>(empty_value.clone()).unwrap()),
        empty_value
    );

    let mut malformed = value.clone();
    malformed["data"]["blocker_constraints"] = serde_json::json!({"-1": {"kind": "CantBlock"}});
    assert!(serde_json::from_value::<WaitingFor>(malformed).is_err());

    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    state.waiting_for = waiting;
    assert_waiting_round_trip_across_persistence_forms(state);
}

/// The `CopyTargetPurpose` wire surface.
///
/// **Discriminating half:** `CopyTokenSource` serializes under its
/// `#[serde(tag = "type")]` tag and survives every persistence form. Removing
/// the variant fails to compile, so this cannot pass on a tree without it.
///
/// **Not the discriminating half — a pre-existing-behaviour guard:** the
/// `purpose`-less blob still loading as `BecomeCopy` passes *identically*
/// before this change, because `#[serde(default)]` on the field and
/// `#[default]` on `BecomeCopy` both already existed. It pins that back-compat
/// against a future edit that moves `#[default]`; it demonstrates nothing this
/// change added.
#[test]
fn copy_target_choice_purpose_round_trips_and_still_defaults_to_become_copy() {
    let waiting = WaitingFor::CopyTargetChoice {
        player: PlayerId(1),
        source_id: ObjectId(7),
        valid_targets: vec![ObjectId(9), ObjectId(8)],
        max_mana_value: None,
        purpose: CopyTargetPurpose::CopyTokenSource,
    };
    let value = waiting_value(&waiting);
    assert_eq!(value["data"]["purpose"]["type"], "CopyTokenSource");

    let mut without_purpose = value.clone();
    without_purpose["data"]
        .as_object_mut()
        .expect("a CopyTargetChoice payload is a JSON object")
        .remove("purpose");
    let restored = serde_json::from_value::<WaitingFor>(without_purpose)
        .expect("a purpose-less wait must still restore");
    let WaitingFor::CopyTargetChoice { purpose, .. } = restored else {
        panic!("a CopyTargetChoice blob must restore as CopyTargetChoice");
    };
    assert_eq!(purpose, CopyTargetPurpose::BecomeCopy);

    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    state.waiting_for = waiting;
    assert_waiting_round_trip_across_persistence_forms(state);
}

/// The `FirstTokenCreationEachTurn` turn-scope slot on the wire.
///
/// Three distinct properties, each with its own measured revert-failing edit:
///
/// - `Some(You)` round-trips with the key **present**. Removing the field
///   fails to compile.
/// - `None` **omits** the key entirely. This is the only guard on
///   `skip_serializing_if = "Option::is_none"`: drop that attribute and this
///   assertion alone reds with `"active_player_req": null`, while the other
///   two stay green.
/// - A payload carrying the superseded required `player` key still loads, with
///   the unknown key ignored and the new field defaulting to `None`.
///   **Measured** revert-failing property for that last one: it reds if the
///   field is made non-`Option`, or if `deny_unknown_fields` is added to
///   `ReplacementCondition`. It does **not** red on dropping
///   `#[serde(default)]` — serde resolves a missing `Option<T>` to `None`
///   regardless, so that attribute is carried for consistency with the three
///   sibling `active_player_req` hosts rather than for back-compat.
#[test]
fn first_token_creation_each_turn_turn_scope_round_trips_and_reads_the_superseded_shape() {
    let scoped = ReplacementCondition::FirstTokenCreationEachTurn {
        active_player_req: Some(ControllerRef::You),
    };
    let scoped_value = serde_json::to_value(&scoped).expect("condition should serialize");
    assert_eq!(
        scoped_value,
        serde_json::json!({"type": "FirstTokenCreationEachTurn", "active_player_req": "You"})
    );
    assert_eq!(
        serde_json::from_value::<ReplacementCondition>(scoped_value)
            .expect("the turn-scoped form must restore"),
        scoped
    );

    let unscoped = ReplacementCondition::FirstTokenCreationEachTurn {
        active_player_req: None,
    };
    assert_eq!(
        serde_json::to_value(&unscoped).expect("condition should serialize"),
        serde_json::json!({"type": "FirstTokenCreationEachTurn"}),
        "an absent turn scope must omit the key, not emit a null"
    );

    assert_eq!(
        serde_json::from_value::<ReplacementCondition>(
            serde_json::json!({"type": "FirstTokenCreationEachTurn", "player": "You"})
        )
        .expect("a payload in the superseded shape must still load"),
        unscoped
    );
}

#[test]
fn real_game_state_hash_owners_are_canonical_and_round_trip_across_all_persistence_forms() {
    let forward = build_populated_state(false);
    let reverse = build_populated_state(true);
    assert_representative_membership(&forward);
    assert_representative_membership(&reverse);

    let canonical_token_creators = (0_u8..32).map(PlayerId).collect::<Vec<_>>();
    let native_token_creator_order = forward
        .players_who_created_token_this_turn
        .iter()
        .copied()
        .collect::<Vec<_>>();
    assert_ne!(
        native_token_creator_order, canonical_token_creators,
        "fixture must expose a noncanonical native HashSet iteration order"
    );

    let forward_json = serde_json::to_string(&forward).expect("forward state should serialize");
    let reverse_json = serde_json::to_string(&reverse).expect("reverse state should serialize");
    assert_eq!(
        forward_json, reverse_json,
        "logical insertion history must not affect bytes"
    );
    let forward_value: serde_json::Value =
        serde_json::from_str(&forward_json).expect("serialized state should be valid JSON");
    assert_eq!(
        forward_value["players_who_created_token_this_turn"],
        serde_json::to_value(&canonical_token_creators)
            .expect("canonical token-creator IDs should serialize")
    );
    assert!(forward_json.contains("\"ring_level\":{\"0\":1,\"1\":2}"));
    assert!(forward_json.contains("\"attacked_defenders_this_turn\":{\"0\":[0,1],\"1\":[0,1]}"));
    assert!(
        forward_json.contains("\"attacked_players_directly_this_turn\":{\"0\":[0,1],\"1\":[0,1]}")
    );
    assert!(forward_json.contains("\"attacked_defenders_last_turn\":{\"0\":[0,1],\"1\":[0,1]}"));
    assert!(forward_json
        .contains("\"steps_to_skip\":[{\"PreCombatMain\":1,\"PostCombatMain\":2},{\"End\":3}]"));
    assert!(forward_json.contains("\"objects\":{\"1\":"));
    let first_name = forward_json
        .find("First Deterministic Object")
        .expect("first object payload should serialize");
    let second_name = forward_json
        .find("Second Deterministic Object")
        .expect("second object payload should serialize");
    assert!(
        first_name < second_name,
        "objects must emit by typed numeric key order"
    );
    // Anchored on the next field that serializes unconditionally: `foretold` holds its
    // default here and no longer emits a key.
    let specialize = field_fragment(&forward_json, "specialize_faces", "base_power");
    assert!(
        specialize.find("\"White\"").expect("white face")
            < specialize.find("\"Blue\"").expect("blue face"),
        "specialize faces must follow ManaColor::Ord"
    );
    assert!(forward_json.contains("\"goaded_by\":[0,1]"));
    assert!(forward_json.contains(
        "\"damage_assignments\":{\"1\":[{\"target\":{\"Player\":1},\"amount\":1}],\"2\":[{\"target\":{\"Player\":0},\"amount\":2}]}"
    ));
    assert!(forward_json.contains(
        "\"attacker_constraints\":{\"1\":{\"kind\":\"CantAttack\"},\"2\":{\"kind\":\"CantAttack\"}}"
    ));
    assert!(forward_json.contains(
        "\"applied\":[{\"type\":\"Floating\",\"index\":1},{\"type\":\"Floating\",\"index\":2}]"
    ));
    assert!(forward_json.contains("\"valid_attacker_ids\":[2,1]",));
    assert!(forward_json
        .contains("\"player_actions_this_turn\":[[1,\"Scry\"],[0,\"SearchedLibrary\"]]"));

    let empty = GameState::new(FormatConfig::standard(), 2, 42);
    let empty_json = serde_json::to_value(&empty).expect("empty state should serialize");
    assert_eq!(
        empty_json["players_who_created_token_this_turn"],
        serde_json::json!([])
    );
    let mut singleton = empty;
    singleton
        .players_who_created_token_this_turn
        .insert(PlayerId(0));
    let singleton_json = serde_json::to_value(&singleton).expect("singleton should serialize");
    assert_eq!(
        singleton_json["players_who_created_token_this_turn"],
        serde_json::json!([0])
    );

    let bare: GameState = serde_json::from_str(&forward_json).expect("bare state should restore");
    assert_representative_membership(&bare);
    assert_eq!(
        serde_json::to_string(&bare).expect("bare state should reserialize"),
        forward_json
    );

    for persisted in [
        PersistedGameState::Raw(Box::new(forward.clone())),
        PersistedGameState::capture(forward.clone()),
    ] {
        let serialized =
            serde_json::to_string(&persisted).expect("persisted state should serialize");
        let restored: PersistedGameState =
            serde_json::from_str(&serialized).expect("persisted state should restore");
        let restored = restored
            .into_game_state()
            .expect("persisted test snapshot satisfies the checked restore contract");
        assert_representative_membership(&restored);
        assert_eq!(
            serde_json::to_string(&restored).expect("restored state should reserialize"),
            forward_json
        );
    }
}

fn stack_resolution_session_fixture(budget: StackResolutionBudget) -> GameState {
    let mut state = GameState::new(FormatConfig::standard(), 3, 42);
    let activated = StackEntry {
        id: ObjectId(9_001),
        source_id: ObjectId(9_002),
        controller: PlayerId(0),
        kind: StackEntryKind::ActivatedAbility {
            source_id: ObjectId(9_002),
            ability: Box::new(ResolvedAbility::new(
                Effect::NoOp,
                Vec::new(),
                ObjectId(9_002),
                PlayerId(0),
            )),
        },
    };
    let keyword = StackEntry {
        id: ObjectId(9_003),
        source_id: ObjectId(9_004),
        controller: PlayerId(2),
        kind: StackEntryKind::KeywordAction {
            action: KeywordAction::Equip {
                equipment: ObjectIncarnationRef::of(ObjectId(9_004), 0),
                target_creature: ObjectIncarnationRef::of(ObjectId(9_005), 0),
            },
        },
    };
    state.stack_resolution_session = Some(StackResolutionSession {
        entries: vec![
            StackResolutionEntryFence::capture(&activated),
            StackResolutionEntryFence::capture(&keyword),
        ],
        cursor: 1,
        representatives: BTreeSet::from([PlayerId(0), PlayerId(2)]),
        verified_pass_owners: BTreeSet::new(),
        budget,
        policy: StackResolutionPolicy::RecheckNoMeaningfulPriorityAction,
        auto_pass_overlay: StackResolutionAutoPassOverlay {
            baseline: BTreeMap::from([(
                PlayerId(1),
                AutoPassMode::UntilStackEmpty {
                    initial_stack_len: 4,
                    policy: StackResolutionPolicy::Committed,
                },
            )]),
        },
    });
    state
}

#[test]
fn populated_stack_resolution_session_round_trips_deterministically_through_raw_and_trusted() {
    for (budget_name, budget) in [
        (
            "limited",
            StackResolutionBudget::from_legacy_max_resolutions(7),
        ),
        ("unlimited", StackResolutionBudget::Unlimited),
    ] {
        let state = stack_resolution_session_fixture(budget);
        let session = state
            .stack_resolution_session
            .as_ref()
            .expect("fixture persists a shared stack-resolution session");
        assert_eq!(session.entries.len(), 2, "fixture contains nonempty fences");
        assert_eq!(session.cursor, 1, "fixture exercises a nonzero cursor");
        assert_eq!(
            session.representatives,
            BTreeSet::from([PlayerId(0), PlayerId(2)]),
            "fixture uses multiple canonical representatives"
        );
        assert_eq!(
            session.policy,
            StackResolutionPolicy::RecheckNoMeaningfulPriorityAction
        );
        assert_eq!(
            session.budget, budget,
            "fixture exercises the {budget_name} cap"
        );
        assert!(!session.auto_pass_overlay.baseline.is_empty());

        for (persistence_name, persisted) in [
            ("raw", PersistedGameState::Raw(Box::new(state.clone()))),
            ("trusted", PersistedGameState::capture(state.clone())),
        ] {
            let bytes = serde_json::to_string(&persisted).unwrap_or_else(|error| {
                panic!("{budget_name} {persistence_name} serializes: {error}")
            });
            let restored: PersistedGameState =
                serde_json::from_str(&bytes).unwrap_or_else(|error| {
                    panic!("{budget_name} {persistence_name} deserializes: {error}")
                });
            assert_eq!(
                serde_json::to_string(&restored).unwrap_or_else(|error| panic!(
                    "{budget_name} {persistence_name} reserializes: {error}"
                )),
                bytes,
                "{budget_name} {persistence_name} bytes stay deterministic after restore"
            );
            let restored = restored
                .into_game_state()
                .expect("persisted test snapshot satisfies the checked restore contract");
            assert_eq!(
                restored.stack_resolution_session, state.stack_resolution_session,
                "{budget_name} {persistence_name} restores the full private session"
            );
        }
    }
}

#[test]
fn protection_start_snapshot_map_round_trips_deterministically_through_all_persistence_forms() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let mut object = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "Protection Fixture".to_string(),
        Zone::Battlefield,
    );
    assert!(
        serde_json::to_value(&object)
            .expect("empty protection fixture serializes")
            .get("protection_start_snapshots")
            .is_none(),
        "the empty transient map remains omitted"
    );

    let host = engine::types::identifiers::ObjectIncarnationRef::of(ObjectId(1), 0);
    let lower_key = ProtectionStartKey {
        occurrence: engine::types::layers::ProtectionGrantOccurrence::Static {
            definition_index: 0,
        },
        mod_index: 2,
        host,
    };
    let lower_snapshot = ProtectionStartSnapshot {
        resolved_quality: ProtectionTarget::Color(ManaColor::White),
        attachment_ids: vec![ObjectId(3), ObjectId(4)],
    };
    let upper_key = ProtectionStartKey {
        occurrence: engine::types::layers::ProtectionGrantOccurrence::Granted {
            origin: engine::types::ability::TriggerProducerOrigin::Transient {
                continuous_effect_id: 7,
                modification_index: 0,
            },
        },
        mod_index: 0,
        host,
    };
    let upper_snapshot = ProtectionStartSnapshot {
        resolved_quality: ProtectionTarget::CardType("Artifact".to_string()),
        attachment_ids: vec![ObjectId(5)],
    };
    object
        .protection_start_snapshots
        .insert(upper_key.clone(), upper_snapshot.clone());
    object
        .protection_start_snapshots
        .insert(lower_key.clone(), lower_snapshot.clone());
    assert_eq!(object.protection_start_snapshots.len(), 2);
    state.objects.insert(ObjectId(1), object);

    let mut opposite_insertion = state.clone();
    let opposite_map = &mut opposite_insertion
        .objects
        .get_mut(&ObjectId(1))
        .expect("fixture object exists")
        .protection_start_snapshots;
    opposite_map.clear();
    opposite_map.insert(lower_key, lower_snapshot);
    opposite_map.insert(upper_key, upper_snapshot);

    let bare_bytes = serde_json::to_string(&state).expect("populated bare state serializes");
    assert_eq!(
        serde_json::to_string(&opposite_insertion)
            .expect("opposite-insertion bare state serializes"),
        bare_bytes,
        "hash insertion order must not affect canonical state bytes"
    );
    let bare_value: serde_json::Value =
        serde_json::from_str(&bare_bytes).expect("bare state bytes are JSON");
    assert_eq!(
        bare_value["objects"]["1"]["protection_start_snapshots"],
        serde_json::json!([
            [
                {
                    "occurrence": {"type": "Static", "data": {"definition_index": 0}},
                    "mod_index": 2,
                    "host": {"object_id": 1, "incarnation": 0}
                },
                {
                    "resolved_quality": {"Color": "White"},
                    "attachment_ids": [3, 4]
                }
            ],
            [
                {
                    "occurrence": {
                        "type": "Granted",
                        "data": {
                            "origin": {
                                "type": "Transient",
                                "data": {"continuous_effect_id": 7, "modification_index": 0}
                            }
                        }
                    },
                    "mod_index": 0,
                    "host": {"object_id": 1, "incarnation": 0}
                },
                {
                    "resolved_quality": {"CardType": "Artifact"},
                    "attachment_ids": [5]
                }
            ]
        ]),
        "the nonempty field is a typed-key-sorted sequence of exact key/value tuples"
    );

    let bare_restored: GameState =
        serde_json::from_str(&bare_bytes).expect("bare state round trips");
    assert_eq!(
        bare_restored
            .objects
            .get(&ObjectId(1))
            .expect("restored bare object exists")
            .protection_start_snapshots,
        state
            .objects
            .get(&ObjectId(1))
            .expect("source fixture object exists")
            .protection_start_snapshots
    );
    assert_eq!(
        serde_json::to_string(&bare_restored).expect("restored bare state reserializes"),
        bare_bytes,
        "bare-state bytes remain stable after restore"
    );

    for (persistence_name, persisted) in [
        ("raw", PersistedGameState::Raw(Box::new(state.clone()))),
        ("trusted", PersistedGameState::capture(state.clone())),
    ] {
        let bytes = serde_json::to_string(&persisted)
            .unwrap_or_else(|error| panic!("{persistence_name} state serializes: {error}"));
        let restored: PersistedGameState = serde_json::from_str(&bytes)
            .unwrap_or_else(|error| panic!("{persistence_name} state deserializes: {error}"));
        assert_eq!(
            serde_json::to_string(&restored)
                .unwrap_or_else(|error| panic!("{persistence_name} state reserializes: {error}")),
            bytes,
            "{persistence_name} persistence bytes remain stable after restore"
        );
        let restored = restored
            .into_game_state()
            .unwrap_or_else(|error| panic!("{persistence_name} state finalizes: {error}"));
        assert_eq!(
            restored
                .objects
                .get(&ObjectId(1))
                .expect("restored persisted object exists")
                .protection_start_snapshots,
            state
                .objects
                .get(&ObjectId(1))
                .expect("source fixture object exists")
                .protection_start_snapshots,
            "{persistence_name} persistence restores every protection snapshot"
        );
    }
}

/// CR 702.16p: an older save stores start snapshots under the slot key
/// `(definition index, modification index, host id)` in
/// `protection_start_exempt_attachments`. It still decodes, into the
/// migration-only map, and is never written back.
#[test]
fn legacy_protection_start_snapshots_decode_into_the_migration_map() {
    let mut state = GameState::new(FormatConfig::standard(), 2, 42);
    let object = GameObject::new(
        ObjectId(1),
        CardId(1),
        PlayerId(0),
        "Protection Fixture".to_string(),
        Zone::Battlefield,
    );
    state.objects.insert(ObjectId(1), object);
    let mut value = serde_json::to_value(&state).expect("state serializes");
    value["objects"]["1"]["protection_start_exempt_attachments"] = serde_json::json!([[
        [0, 2, 1],
        {"resolved_quality": {"Color": "White"}, "attachment_ids": [3, 4]}
    ]]);
    let decoded: GameState = serde_json::from_value(value).expect("legacy key decodes");
    let object = &decoded.objects[&ObjectId(1)];
    assert!(object.protection_start_snapshots.is_empty());
    assert_eq!(
        object.legacy_protection_start_exempt_attachments[&(0, 2, ObjectId(1))].attachment_ids,
        vec![ObjectId(3), ObjectId(4)]
    );
    assert!(
        serde_json::to_value(&decoded).expect("decoded state serializes")["objects"]["1"]
            .get("protection_start_exempt_attachments")
            .is_none(),
        "the legacy field is read, never written"
    );
}

/// S1: the block-history pair sets (`CombatState::creature_blocked_attackers_this_combat`,
/// `GameState::creature_blocked_attackers_this_turn`) round-trip through every
/// persistence form with insertion-order-independent, `Ord`-sorted bytes —
/// the model is `protection_start_snapshot_map_round_trips_deterministically_through_all_persistence_forms`.
#[test]
fn block_history_pair_sets_round_trip_through_all_persistence_forms() {
    let low = BlockHistoryPair {
        blocker: ObjectIncarnationRef::of(ObjectId(1), 0),
        attacker: ObjectIncarnationRef::of(ObjectId(10), 0),
    };
    let high = BlockHistoryPair {
        blocker: ObjectIncarnationRef::of(ObjectId(2), 0),
        attacker: ObjectIncarnationRef::of(ObjectId(20), 0),
    };

    let mut forward = GameState::new(FormatConfig::standard(), 2, 42);
    forward.combat = Some(CombatState {
        creature_blocked_attackers_this_combat: [low, high].into_iter().collect(),
        ..Default::default()
    });
    forward.creature_blocked_attackers_this_turn = [low, high].into_iter().collect();

    let mut reverse = GameState::new(FormatConfig::standard(), 2, 42);
    reverse.combat = Some(CombatState {
        creature_blocked_attackers_this_combat: [high, low].into_iter().collect(),
        ..Default::default()
    });
    reverse.creature_blocked_attackers_this_turn = [high, low].into_iter().collect();

    let forward_bytes = serde_json::to_string(&forward).expect("forward state serializes");
    let reverse_bytes = serde_json::to_string(&reverse).expect("reverse state serializes");
    assert_eq!(
        forward_bytes, reverse_bytes,
        "hash insertion order must not affect canonical state bytes"
    );

    let value: serde_json::Value =
        serde_json::from_str(&forward_bytes).expect("forward bytes are JSON");
    let expected_pairs = serde_json::json!([
        {
            "blocker": {"object_id": 1, "incarnation": 0},
            "attacker": {"object_id": 10, "incarnation": 0}
        },
        {
            "blocker": {"object_id": 2, "incarnation": 0},
            "attacker": {"object_id": 20, "incarnation": 0}
        }
    ]);
    assert_eq!(
        value["creature_blocked_attackers_this_turn"], expected_pairs,
        "the turn-scoped field is an Ord-sorted sequence of exact pairs"
    );
    assert_eq!(
        value["combat"]["creature_blocked_attackers_this_combat"], expected_pairs,
        "the combat-scoped field is an Ord-sorted sequence of exact pairs"
    );

    let bare: GameState = serde_json::from_str(&forward_bytes).expect("bare state restores");
    assert_eq!(
        bare.creature_blocked_attackers_this_turn,
        forward.creature_blocked_attackers_this_turn
    );
    assert_eq!(
        bare.combat
            .as_ref()
            .expect("combat restores")
            .creature_blocked_attackers_this_combat,
        forward
            .combat
            .as_ref()
            .expect("combat exists")
            .creature_blocked_attackers_this_combat
    );
    assert_eq!(
        serde_json::to_string(&bare).expect("bare state reserializes"),
        forward_bytes,
        "bare-state bytes remain stable after restore"
    );

    for (persistence_name, persisted) in [
        ("raw", PersistedGameState::Raw(Box::new(forward.clone()))),
        ("trusted", PersistedGameState::capture(forward.clone())),
    ] {
        let bytes = serde_json::to_string(&persisted)
            .unwrap_or_else(|error| panic!("{persistence_name} state serializes: {error}"));
        let restored: PersistedGameState = serde_json::from_str(&bytes)
            .unwrap_or_else(|error| panic!("{persistence_name} state deserializes: {error}"));
        assert_eq!(
            serde_json::to_string(&restored)
                .unwrap_or_else(|error| panic!("{persistence_name} state reserializes: {error}")),
            bytes,
            "{persistence_name} persistence bytes remain stable after restore"
        );
        let restored = restored
            .into_game_state()
            .unwrap_or_else(|error| panic!("{persistence_name} state finalizes: {error}"));
        assert_eq!(
            restored.creature_blocked_attackers_this_turn,
            forward.creature_blocked_attackers_this_turn,
            "{persistence_name} persistence restores the turn-scoped ledger"
        );
    }
}
